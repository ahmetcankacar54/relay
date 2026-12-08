//! `Accounts` implementation backed by Relay's saved account store and profile locks,
//! shared by the desktop app and the CLI.

use std::path::PathBuf;
use std::sync::Arc;

use relay_core::profile_lock::{ProfileLockError, ProfileLockKind, acquire_profile_lock};
use relay_core::shared::types::{Account, AccountProvider};
use relay_core::store::Store as AccountStore;

use crate::model::{AccountInfo, Agent};
use crate::provider::{Accounts, OpenAccount};

/// Accounts exposed to the sessions engine from Relay's saved account store.
pub struct RelayAccounts {
    store: Arc<AccountStore>,
    locks: PathBuf,
}

impl RelayAccounts {
    pub fn new(store: Arc<AccountStore>, locks: PathBuf) -> Self {
        Self { store, locks }
    }
}

fn is_claude_account(account: &Account) -> bool {
    account.provider.unwrap_or(AccountProvider::Claude) == AccountProvider::Claude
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
                })
                .collect()
        })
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
