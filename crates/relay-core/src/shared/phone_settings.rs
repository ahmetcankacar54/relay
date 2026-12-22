//! Port of `shared/phone-settings.ts`.

use serde::{Deserialize, Serialize};

use super::types::{PhoneSettings, RelaySettings};

/// The loopback port phone access listens on unless the owner chose another.
pub const DEFAULT_PHONE_PORT: u16 = 8318;
/// The lowest port the owner may choose: below it a port is the system's.
pub const MIN_PHONE_PORT: u16 = 1024;

/// Every phone setting with its choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoneChoices {
    pub enabled: bool,
    pub port: u16,
    pub accounts: Vec<String>,
    pub cli_limits: bool,
}

/// What a registry from before phone access reads as: off, on port 8318, no Claude account open
/// to phones and no CLI limits shown on them.
pub fn default_phone_settings() -> PhoneChoices {
    PhoneChoices {
        enabled: false,
        port: DEFAULT_PHONE_PORT,
        accounts: Vec::new(),
        cli_limits: false,
    }
}

/// The saved choices over the defaults: a registry from before phone access, or a missing key,
/// reads as the default.
pub fn phone_settings(phone: Option<&PhoneSettings>) -> PhoneChoices {
    let d = default_phone_settings();
    let Some(p) = phone else { return d };
    PhoneChoices {
        enabled: p.enabled.unwrap_or(d.enabled),
        port: p.port.unwrap_or(d.port),
        accounts: p.accounts.clone().unwrap_or(d.accounts),
        cli_limits: p.cli_limits.unwrap_or(d.cli_limits),
    }
}

/// `next` (the settings after a patch) with what opens something to phones kept as `before` had
/// it: whether phone access is on, the accounts open to phones and the CLI limits. A settings
/// patch cannot carry them, and patching the group (its port) must not drop them; only phone
/// access's own calls set them.
pub fn keep_phone_choices(before: &RelaySettings, next: &mut RelaySettings) {
    let kept = before.phone.clone().unwrap_or_default();
    let port = next.phone.as_ref().and_then(|phone| phone.port);
    let phone = PhoneSettings {
        enabled: kept.enabled,
        port,
        accounts: kept.accounts,
        cli_limits: kept.cli_limits,
    };
    next.phone = (phone != PhoneSettings::default()).then_some(phone);
}

/// The file in Relay's `remote` folder where the app keeps the address a phone opens
/// (`https://<tailnet name>`) while its phone server answers that name, and none otherwise;
/// `relay remote pair` builds its link from it. (Rust only: the page never reads it.)
pub const PHONE_ADDRESS_FILE: &str = "phone-address";

/// The address [`PHONE_ADDRESS_FILE`] holds, when its text is one: `https://` and a host name
/// (letters, digits, dots and dashes), nothing else.
pub fn phone_address(text: &str) -> Option<&str> {
    let address = text.trim();
    let host = address.strip_prefix("https://")?;
    let plain = host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    (!host.is_empty() && plain && !host.starts_with(['.', '-'])).then_some(address)
}

#[cfg(test)]
mod tests {
    use super::phone_address;

    #[test]
    fn only_an_https_host_name_is_a_phone_address() {
        assert_eq!(
            phone_address("https://mac.tail-1234.ts.net\n"),
            Some("https://mac.tail-1234.ts.net")
        );
        for not in [
            "",
            "https://",
            "http://mac.tail-1234.ts.net",
            "https://mac.tail-1234.ts.net/pair",
            "https://mac.tail-1234.ts.net:8443",
            "https://.example",
            "https://user@mac.example",
        ] {
            assert_eq!(phone_address(not), None, "{not}");
        }
    }
}
