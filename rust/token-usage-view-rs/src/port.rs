//! The Rust port of `shared/token-usage-view.ts`, delegating to
//! `relay_core::shared::token_usage_view`.
//!
//! Only argument and result conversion lives here: the JSON the bindings carry becomes the
//! relay-core types, and their results become what the TS returns.

#![forbid(unsafe_code)]

mod args;

use relay_core::shared::token_usage_view::{
    self, LedgerSnapshot, TokenAccounts, TokenAgent, TokenUsageInput,
};
use relay_core::shared::types::Account;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use args::arg;

/// A JS `Map`, as the bindings carry it.
#[derive(Deserialize)]
struct JsMapEntries<V> {
    #[serde(rename = "$map")]
    entries: Vec<(String, V)>,
}

/// The TS `TokenUsageInput`, owned; `buildTokenToday` reads a subset of it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Input {
    ledger: LedgerSnapshot,
    accounts: Vec<Account>,
    #[serde(default)]
    range: u32,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    agent: Option<TokenAgent>,
    zone: String,
    now: f64,
    #[serde(default)]
    exact_since: Option<f64>,
}

impl Input {
    fn read(&self) -> TokenUsageInput<'_> {
        TokenUsageInput {
            ledger: &self.ledger,
            accounts: &self.accounts,
            range: self.range,
            account_id: self.account_id.as_deref(),
            agent: self.agent,
            zone: &self.zone,
            now: self.now,
            exact_since: self.exact_since,
        }
    }
}

/// Port of `classify` (`shared/token-usage-view.ts:226`): `Who` in the TS key order, optional
/// fields left out when absent.
pub fn classify(who: String, accounts: serde_json::Value) -> Result<serde_json::Value, String> {
    let accounts: JsMapEntries<Account> = arg(accounts)?;
    // The TS map holds each account by its id and the agents' ids: `tokenAccounts` of the accounts.
    let accounts: Vec<Account> = accounts.entries.into_iter().map(|(_, a)| a).collect();
    let who = token_usage_view::classify(&who, &TokenAccounts::new(&accounts));
    let mut out = Map::new();
    out.insert("key".into(), json!(who.key));
    out.insert("kind".into(), json!(who.kind));
    if let Some(agent) = who.agent {
        out.insert("agent".into(), json!(agent));
    }
    if let Some(id) = who.account_id {
        out.insert("accountId".into(), json!(id));
    }
    if let Some(name) = who.name {
        out.insert("name".into(), json!(name));
    }
    out.insert("estimated".into(), json!(who.estimated));
    Ok(Value::Object(out))
}

/// Port of `buildTokenUsageView` (`shared/token-usage-view.ts:265`).
pub fn build_token_usage_view(input: serde_json::Value) -> Result<serde_json::Value, String> {
    let input: Input = arg(input)?;
    let view = token_usage_view::build_token_usage_view(&input.read());
    serde_json::to_value(view).map_err(|e| e.to_string())
}

/// Port of `buildTokenToday` (`shared/token-usage-view.ts:364`).
pub fn build_token_today(input: serde_json::Value) -> Result<serde_json::Value, String> {
    let input: Input = arg(input)?;
    let today = token_usage_view::build_token_today(&input.read());
    serde_json::to_value(today).map_err(|e| e.to_string())
}
