//! The Store cases of `tests/core.test.ts`. The transcript, environment and Desktop-version cases
//! belong to the sessions and environment ports; the fixture's session file is not needed here.

use std::fs;

use relay_core::shared::types::{AccountKind, CreateAccount};
use relay_core::store::{Store, StoreOptions};

fn create(name: &str, kind: AccountKind, group: Option<&str>) -> CreateAccount {
    CreateAccount {
        name: name.into(),
        kind,
        group: group.map(str::to_string),
        provider: None,
    }
}

fn fixture() -> (tempfile::TempDir, Store) {
    let root = tempfile::Builder::new()
        .prefix("relay-test-")
        .tempdir()
        .unwrap();
    let store = Store::open(root.path(), StoreOptions::default()).unwrap();
    (root, store)
}

#[test]
fn accounts_persist_separate_profiles_and_selected_company_sharing_groups() {
    let (root, store) = fixture();
    let a = store
        .create(&create("Personal A", AccountKind::Personal, None))
        .unwrap();
    let b = store
        .create(&create("Personal B", AccountKind::Personal, None))
        .unwrap();
    let company_a = store
        .create(&create("Company A", AccountKind::Work, None))
        .unwrap();
    let company_b = store
        .create(&create("Company B", AccountKind::Work, None))
        .unwrap();
    assert_ne!(company_a.group, company_b.group);
    let shared_a = store
        .create(&create("Shared A", AccountKind::Work, Some("client")))
        .unwrap();
    let shared_b = store
        .create(&create("Shared B", AccountKind::Work, Some("client")))
        .unwrap();
    assert_eq!(shared_a.group, shared_b.group);
    assert_eq!(a.group, b.group);
    assert_ne!(store.profile(&a.id).unwrap(), store.profile(&b.id).unwrap());
    let reopened = Store::open(root.path(), StoreOptions::default()).unwrap();
    assert_eq!(reopened.state().accounts.len(), 6);
    assert_eq!(reopened.account(&a.id).unwrap().name, "Personal A");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&store.file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert!(
        store
            .create(&create("", AccountKind::Personal, None))
            .is_err()
    );
    assert!(store.profile("../../elsewhere").is_err());
}

#[test]
fn corrupt_state_fails_closed_instead_of_erasing_profiles() {
    let (root, store) = fixture();
    store
        .create(&create("Personal A", AccountKind::Personal, None))
        .unwrap();
    fs::write(&store.file, "{broken").unwrap();
    assert!(Store::open(root.path(), StoreOptions::default()).is_err());
    assert_eq!(fs::read_to_string(&store.file).unwrap(), "{broken");
}

// 0.28 cut a suggested name at 60 UTF-16 units, and `JSON.stringify` writes half an emoji so.
#[test]
fn a_registry_with_an_account_name_cut_inside_an_emoji_opens_and_can_be_changed() {
    let (root, store) = fixture();
    let account = store
        .create(&create("Team XX", AccountKind::Work, Some("Group XX")))
        .unwrap();
    let text = fs::read_to_string(&store.file).unwrap();
    assert_eq!(text.matches("XX").count(), 2);
    fs::write(&store.file, text.replace("XX", "\\ud83d")).unwrap();

    let reopened = Store::open(root.path(), StoreOptions::default()).unwrap();
    let read = reopened.account(&account.id).unwrap();
    assert_eq!(read.name, "Team \u{fffd}");
    assert_eq!(read.group.as_str(), "work:Group \u{fffd}");
    reopened
        .create(&create("Personal", AccountKind::Personal, None))
        .unwrap();
    let again = Store::open(root.path(), StoreOptions::default()).unwrap();
    assert_eq!(again.state().accounts.len(), 2);
}

/// From `tests/desktop.test.ts`: the registry's limits.
#[test]
fn _50_profiles_and_64_character_company_groups_persist_without_overflow_or_merging_unrelated_accounts()
 {
    let (root, store) = fixture();
    let long = "x".repeat(64);
    for i in 0..50 {
        store
            .create(&create(
                &format!("Account {i}"),
                AccountKind::Work,
                (i % 2 == 1).then_some(long.as_str()),
            ))
            .unwrap();
    }
    let restored = Store::open(root.path(), StoreOptions::default()).unwrap();
    let accounts = restored.state().accounts;
    assert_eq!(accounts.len(), 50);
    let groups: std::collections::HashSet<_> = accounts.iter().map(|a| a.group.clone()).collect();
    assert_eq!(groups.len(), 26);
    let error = store
        .create(&create("51", AccountKind::Personal, None))
        .unwrap_err();
    assert!(error.to_string().contains("50"), "{error}");
}
