//! `Accounts` implementation backed by Relay's saved account store and profile locks,
//! shared by the desktop app and the CLI.

use std::path::PathBuf;
use std::sync::Arc;

use relay_core::profile_lock::{ProfileLockError, ProfileLockKind, acquire_profile_lock};
use relay_core::shared::quota_windows::model_only_usage;
use relay_core::shared::types::js::date_parse;
use relay_core::shared::types::{
    Account, AccountProvider, AccountUsage, ModelWindowPeriod, UsageStatus,
};
use relay_core::store::Store as AccountStore;

use crate::model::{AccountInfo, Agent, LimitSource, LimitWindow, Limits};
use crate::provider::{Accounts, OpenAccount};

/// What the host app keeps about its accounts' limits, as its own pages show them. Reading it
/// asks no server and reads no sign-in: it is what the app already read on its own schedule.
pub trait AccountUsageView: Send + Sync {
    /// The limits the app last read for `account_id`, if it keeps any.
    fn usage(&self, account_id: &str) -> Option<AccountUsage>;
    /// The Relay account `agent`'s own CLI is signed in with, when the app knows it.
    fn cli_account(&self, _agent: Agent) -> Option<String> {
        None
    }
}

/// Accounts exposed to the sessions engine from Relay's saved account store.
pub struct RelayAccounts {
    store: Arc<AccountStore>,
    locks: PathBuf,
    /// The app's figures; none for a host without the app (`relay __sessions-dev`).
    usage: Option<Arc<dyn AccountUsageView>>,
}

impl RelayAccounts {
    pub fn new(store: Arc<AccountStore>, locks: PathBuf) -> Self {
        Self {
            store,
            locks,
            usage: None,
        }
    }

    /// The same accounts, whose limits are what `usage` keeps ([`Accounts::limits`]).
    pub fn with_usage(mut self, usage: Arc<dyn AccountUsageView>) -> Self {
        self.usage = Some(usage);
        self
    }
}

fn is_claude_account(account: &Account) -> bool {
    account.provider.unwrap_or(AccountProvider::Claude) == AccountProvider::Claude
}

/// Whether `account` is one of `agent`'s accounts.
fn is_account_of(account: &Account, agent: Agent) -> bool {
    match agent {
        Agent::Claude => is_claude_account(account),
        Agent::Codex => account.provider == Some(AccountProvider::Codex),
        Agent::Antigravity => account.provider == Some(AccountProvider::Antigravity),
    }
}

/// Whether the account is signed in, as the app keeps it; `None` when it never checked.
fn signed_in(account: &Account) -> Option<bool> {
    account.auth.as_ref().map(|auth| auth.logged_in)
}

/// An ISO time as Unix ms, `None` when it is not one.
fn unix_ms(iso: Option<&str>) -> Option<i64> {
    let ms = date_parse(iso?);
    ms.is_finite().then_some(ms as i64)
}

/// The words a window of a known length adds to a model's or pool's name.
fn period_words(period: Option<ModelWindowPeriod>, key: &str) -> Option<&'static str> {
    match period {
        Some(ModelWindowPeriod::FiveHour) => Some("5h"),
        Some(ModelWindowPeriod::SevenDay) => Some("weekly"),
        None if key.starts_with("five_hour") => Some("5h"),
        None if key.starts_with("seven_day") => Some("weekly"),
        None => None,
    }
}

/// An app reading's windows as the Sessions page takes them, figures unchanged: the account's
/// five-hour and weekly windows (`five-hour`, `weekly`), then each model's or pool's own limit
/// under the app's key, named with the app's words. Usage made only of model limits (Antigravity)
/// lists its pools alone, as the Accounts page does: its own two windows are only the roomiest.
pub fn usage_windows(usage: &AccountUsage) -> Vec<LimitWindow> {
    let mut out = Vec::new();
    if !model_only_usage(Some(usage)) {
        for (id, label, window) in [
            ("five-hour", "five_hour", &usage.five_hour),
            ("weekly", "seven_day", &usage.seven_day),
        ] {
            if let Some(window) = window {
                out.push(LimitWindow {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    used_percent: window.used_percent,
                    resets_at: unix_ms(window.resets_at.as_deref()),
                    model: None,
                });
            }
        }
    }
    for window in usage.model_windows.iter().flatten() {
        let label = match period_words(window.period, &window.key) {
            Some(period) => format!("{} ({period})", window.label),
            None => window.label.clone(),
        };
        out.push(LimitWindow {
            id: window.key.clone(),
            label,
            used_percent: window.used_percent,
            resets_at: unix_ms(window.resets_at.as_deref()),
            model: window.model.clone(),
        });
    }
    out
}

/// `account`'s entry from what the app keeps; with no reading, no figures.
fn limits_of(
    agent: Agent,
    source: LimitSource,
    account: &Account,
    usage: Option<&AccountUsage>,
) -> Limits {
    let mut limits = Limits::empty(
        agent,
        source,
        (source == LimitSource::Account).then(|| account.id.clone()),
    );
    limits.name = Some(account.name.clone());
    limits.signed_in = signed_in(account);
    if let Some(usage) = usage {
        limits.windows = usage_windows(usage);
        limits.as_of = unix_ms(usage.checked_at.as_deref());
        limits.stale = usage.stale || usage.status == UsageStatus::Error;
    }
    limits
}

impl Accounts for RelayAccounts {
    fn list(&self, agent: Agent) -> Vec<AccountInfo> {
        if agent != Agent::Claude {
            return Vec::new();
        }
        self.store.with_state(|state| {
            state
                .accounts
                .iter()
                .filter(|account| is_claude_account(account))
                .map(|account| AccountInfo {
                    id: account.id.clone(),
                    name: account.name.clone(),
                    signed_in: signed_in(account),
                })
                .collect()
        })
    }

    fn limits(&self, agent: Agent, account_id: Option<&str>) -> Option<Limits> {
        let view = self.usage.as_ref()?;
        match account_id {
            Some(account_id) => {
                if agent != Agent::Claude {
                    return None;
                }
                let account = self
                    .store
                    .account(account_id)
                    .ok()
                    .filter(is_claude_account)?;
                let usage = view.usage(account_id);
                Some(limits_of(
                    agent,
                    LimitSource::Account,
                    &account,
                    usage.as_ref(),
                ))
            }
            None => {
                if agent == Agent::Claude {
                    return None;
                }
                // Only an account the app has read: otherwise the CLI's own figures are better
                // than none.
                let account_id = view.cli_account(agent)?;
                let account = self
                    .store
                    .account(&account_id)
                    .ok()
                    .filter(|account| is_account_of(account, agent))?;
                let usage = view
                    .usage(&account_id)
                    .filter(|usage| usage.checked_at.is_some())?;
                Some(limits_of(agent, LimitSource::Cli, &account, Some(&usage)))
            }
        }
    }

    fn open(&self, agent: Agent, account_id: &str) -> Result<OpenAccount, String> {
        if agent != Agent::Claude {
            return Err("This agent does not use Relay accounts.".to_owned());
        }
        let account = self
            .store
            .account(account_id)
            .map_err(|_| "Account not found.".to_owned())?;
        if !is_claude_account(&account) {
            return Err("This account is not a Claude account.".to_owned());
        }
        let profile = self
            .store
            .profile(account_id)
            .map_err(|error| error.to_string())?;
        let guard = acquire_profile_lock(&self.locks, account_id, ProfileLockKind::Shared)
            .map_err(|error| match error {
                ProfileLockError::Busy(_) => {
                    "This account's Claude Code profile is busy.".to_owned()
                }
                other => other.to_string(),
            })?;
        Ok(OpenAccount {
            name: account.name,
            profile,
            guard: Box::new(guard),
        })
    }
}

#[cfg(test)]
mod tests {
    use relay_core::shared::types::{AccountKind, CreateAccount};
    use relay_core::store::StoreOptions;

    use super::*;

    #[test]
    fn relay_accounts_lists_claude_accounts_and_locks_profile_on_open() {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(AccountStore::open(home.path(), StoreOptions::default()).unwrap());
        let claude = store
            .create(&CreateAccount {
                name: "Primary".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Claude),
            })
            .unwrap();
        let codex = store
            .create(&CreateAccount {
                name: "Codex".to_owned(),
                kind: AccountKind::Personal,
                group: None,
                provider: Some(AccountProvider::Codex),
            })
            .unwrap();

        let locks = home.path().join("profiles").join(".locks");
        let accounts = RelayAccounts::new(Arc::clone(&store), locks.clone());

        assert_eq!(
            accounts.list(Agent::Claude),
            vec![AccountInfo {
                id: claude.id.clone(),
                name: "Primary".to_owned(),
                signed_in: None,
            }]
        );
        assert!(accounts.list(Agent::Codex).is_empty());
        assert!(accounts.list(Agent::Antigravity).is_empty());

        assert!(accounts.open(Agent::Codex, &claude.id).is_err());
        assert!(accounts.open(Agent::Claude, &codex.id).is_err());

        let opened = accounts.open(Agent::Claude, &claude.id).unwrap();
        assert_eq!(opened.name, "Primary");
        assert_eq!(opened.profile, store.profile(&claude.id).unwrap());
        assert!(matches!(
            acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive),
            Err(ProfileLockError::Busy(_))
        ));
        drop(opened);

        let exclusive =
            acquire_profile_lock(&locks, &claude.id, ProfileLockKind::Exclusive).unwrap();
        assert_eq!(
            accounts.open(Agent::Claude, &claude.id).unwrap_err(),
            "This account's Claude Code profile is busy."
        );
        drop(exclusive);
    }
}
