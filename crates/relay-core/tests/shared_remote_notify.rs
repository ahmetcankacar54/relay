//! Port of the `shared/remote-notify` case of tests/remote-notify.test.ts. The settings-schema
//! assertions in it belong to the store port; the sender and notifier cases to
//! electron/core/remote-notify's port.

use relay_core::shared::remote_notify::{remote_notify_settings, remote_notify_url};
use relay_core::shared::types::{RemoteNotifyEvents, RemoteNotifyKind, RemoteNotifySettings};

#[test]
fn only_https_or_http_to_this_computer_without_a_user_name_or_password_is_a_target() {
    for ok in [
        "https://ntfy.sh/relay-alto",
        "https://example.com/hooks/relay?x=1",
        "http://localhost:8080/relay",
        "http://127.0.0.1/relay",
        "http://[::1]:2586/relay",
        "  https://ntfy.sh/relay  ",
    ] {
        assert!(remote_notify_url(Some(ok)).is_some(), "{ok}");
    }
    let long = format!("https://example.com/{}", "a".repeat(2_000));
    for bad in [
        "",
        "ntfy.sh/relay",
        "http://example.com/relay",
        "http://192.168.1.10/relay",
        "ftp://example.com/relay",
        "javascript:alert(1)",
        "https://user:secret@example.com/hook",
        long.as_str(),
    ] {
        assert_eq!(remote_notify_url(Some(bad)), None, "{bad}");
    }
    assert_eq!(remote_notify_url(None), None);
    assert_eq!(
        remote_notify_settings(None),
        RemoteNotifySettings {
            url: None,
            kind: RemoteNotifyKind::Ntfy,
            events: RemoteNotifyEvents {
                limit: true,
                reset: true,
                auto_switch: true,
                sign_in: true,
                session_approval: None,
                session_answer: None,
                session_failure: None,
                session_finished: None,
            },
            session_title_projects: None,
            phone_link: None,
        }
    );
}

#[test]
fn the_sessions_events_are_off_in_an_old_registry_and_without_a_url_and_titles_follow_the_list() {
    use relay_core::shared::remote_notify::remote_session_choices;
    use relay_core::shared::session_settings::SessionNotifyChoices;

    let off = SessionNotifyChoices {
        approval: false,
        answer: false,
        failure: false,
        finished: false,
    };
    // No group, and a group saved before the sessions' events.
    assert_eq!(remote_session_choices(None).events, off);
    let old: RemoteNotifySettings = serde_json::from_value(serde_json::json!({
        "url": "https://ntfy.sh/relay",
        "kind": "ntfy",
        "events": { "limit": true, "reset": true, "autoSwitch": true, "signIn": true }
    }))
    .unwrap();
    let choices = remote_session_choices(Some(&old));
    assert_eq!(choices.events, off);
    assert!(choices.title_projects.is_empty());
    // The link to the phone page is off until turned on.
    assert!(!choices.phone_link);
    assert!(!remote_session_choices(None).phone_link);
    let linked = RemoteNotifySettings {
        phone_link: Some(true),
        ..old.clone()
    };
    assert!(remote_session_choices(Some(&linked)).phone_link);
    // It is written back as it was read: no session key appears by itself.
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        serde_json::json!({
            "url": "https://ntfy.sh/relay",
            "kind": "ntfy",
            "events": { "limit": true, "reset": true, "autoSwitch": true, "signIn": true }
        })
    );
    // Turned on: each event as saved, and the title for the projects listed only.
    let on: RemoteNotifySettings = serde_json::from_value(serde_json::json!({
        "url": "https://ntfy.sh/relay",
        "kind": "ntfy",
        "events": {
            "limit": false, "reset": false, "autoSwitch": false, "signIn": false,
            "sessionApproval": true, "sessionAnswer": false, "sessionFinished": true
        },
        "sessionTitleProjects": ["p1"]
    }))
    .unwrap();
    let choices = remote_session_choices(Some(&on));
    assert_eq!(
        choices.events,
        SessionNotifyChoices {
            approval: true,
            answer: false,
            failure: false,
            finished: true,
        }
    );
    assert!(choices.titles("p1"));
    assert!(!choices.titles("p2"));
    // The same switches without a URL Relay may post to: every event off.
    for url in [None, Some("http://example.com/relay".to_string())] {
        let without = RemoteNotifySettings { url, ..on.clone() };
        assert_eq!(remote_session_choices(Some(&without)).events, off);
    }
}
