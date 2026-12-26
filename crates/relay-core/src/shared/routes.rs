//! Port of `src/app/routes.ts`'s types: the pages, Settings tabs and intents another window may
//! name over IPC (`openPage`, `relay:navigate`).

use serde::{Deserialize, Serialize};

use super::types::literal_enum;

literal_enum!(
    /// Every page id another window may name (`PAGES`).
    PageId {
        Genel = "genel",
        Oturumlar = "oturumlar",
        Hesaplar = "hesaplar",
        Proxy = "proxy",
        Kullanim = "kullanim",
        Tokenlar = "tokenlar",
        Rozetler = "rozetler",
        Planlama = "planlama",
        Gecis = "gecis",
        Ayarlar = "ayarlar",
    }
);

literal_enum!(
    /// Settings' tabs, in order (`SETTINGS_TABS`).
    SettingsTab {
        Genel = "genel",
        Oturumlar = "oturumlar",
        Telefon = "telefon",
        Bildirimler = "bildirimler",
        Kisayollar = "kisayollar",
        Araclar = "araclar",
        Gelismis = "gelismis",
    }
);

literal_enum!(
    /// Intents another window may ask the main window for (`PAGE_INTENTS`).
    PageIntent { Ekle = "ekle" }
);

/// `PAGES`, in their order.
pub const PAGES: [PageId; 10] = [
    PageId::Genel,
    PageId::Oturumlar,
    PageId::Hesaplar,
    PageId::Proxy,
    PageId::Kullanim,
    PageId::Tokenlar,
    PageId::Rozetler,
    PageId::Planlama,
    PageId::Gecis,
    PageId::Ayarlar,
];

/// `SETTINGS_TABS`, in their order.
pub const SETTINGS_TABS: [SettingsTab; 7] = [
    SettingsTab::Genel,
    SettingsTab::Oturumlar,
    SettingsTab::Telefon,
    SettingsTab::Bildirimler,
    SettingsTab::Kisayollar,
    SettingsTab::Araclar,
    SettingsTab::Gelismis,
];

/// A sessions thread's id, as the engine makes it: 32 lowercase hexadecimal characters (the
/// `THREAD_ID` pattern of `routes.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThreadId([u8; 32]);

impl ThreadId {
    /// Reads exactly 32 characters of `0-9a-f`; `None` for anything else.
    pub fn parse(text: &str) -> Option<ThreadId> {
        let bytes: [u8; 32] = text.as_bytes().try_into().ok()?;
        bytes
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
            .then_some(ThreadId(bytes))
    }

    pub fn as_str(&self) -> &str {
        // Only ASCII hexadecimal digits get in (`parse`).
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

/// A page, one of Settings' tabs (`ayarlar/gelismis`), or the Sessions page with a thread open
/// (`oturumlar/<thread id>`, written the way a Settings tab is).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Destination {
    Page(PageId),
    Settings(SettingsTab),
    SessionsThread(ThreadId),
}

impl Destination {
    /// The destination as the UI spells it.
    pub fn as_string(self) -> String {
        match self {
            Destination::Page(page) => page.as_str().to_string(),
            Destination::Settings(tab) => format!("ayarlar/{}", tab.as_str()),
            Destination::SessionsThread(thread) => {
                format!("{}/{}", PageId::Oturumlar.as_str(), thread.as_str())
            }
        }
    }

    /// Reads `genel`, `ayarlar/gelismis` or `oturumlar/<thread id>`; `None` for anything else.
    pub fn parse(text: &str) -> Option<Destination> {
        if let Some(thread) = text.strip_prefix("oturumlar/") {
            return ThreadId::parse(thread).map(Destination::SessionsThread);
        }
        if let Some(tab) = text.strip_prefix("ayarlar/") {
            return SETTINGS_TABS
                .into_iter()
                .find(|t| t.as_str() == tab)
                .map(Destination::Settings);
        }
        PAGES
            .into_iter()
            .find(|p| p.as_str() == text)
            .map(Destination::Page)
    }
}

impl Serialize for Destination {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.as_string())
    }
}

impl<'de> Deserialize<'de> for Destination {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Destination::parse(&text)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown destination: {text}")))
    }
}

/// `routeHash(page)`: `#/<page>`.
pub fn route_hash(page: Destination) -> String {
    format!("#/{}", page.as_string())
}

/// `sessionsThread(hash)`: the thread a Sessions address (`#/oturumlar/<thread id>`) opens;
/// anything else after the slash opens none.
pub fn sessions_thread(hash: &str) -> Option<ThreadId> {
    let path = hash.strip_prefix('#').unwrap_or(hash);
    let path = path.strip_prefix('/').unwrap_or(path);
    let path = path.split('?').next().unwrap_or_default();
    let mut parts = path.split('/');
    match (parts.next(), parts.next()) {
        (Some("oturumlar"), Some(thread)) => ThreadId::parse(thread),
        _ => None,
    }
}

/// `sessionsThreadHash(threadId)`: `#/oturumlar/<thread id>`, the Sessions page with that thread
/// open (what a notification's click shows).
pub fn sessions_thread_hash(thread: ThreadId) -> String {
    route_hash(Destination::SessionsThread(thread))
}

/// `intentHash(page, intent)`: `#/hesaplar?ekle`.
pub fn intent_hash(page: Destination, intent: Option<PageIntent>) -> String {
    match intent {
        Some(intent) => format!("{}?{}", route_hash(page), intent.as_str()),
        None => route_hash(page),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_include_oturumlar_and_match_ts_order() {
        let names: Vec<&str> = PAGES.iter().map(|page| page.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "genel",
                "oturumlar",
                "hesaplar",
                "proxy",
                "kullanim",
                "tokenlar",
                "rozetler",
                "planlama",
                "gecis",
                "ayarlar",
            ]
        );
    }

    #[test]
    fn destination_parses_round_trips_and_formats_hashes() {
        assert_eq!(
            Destination::parse("oturumlar"),
            Some(Destination::Page(PageId::Oturumlar))
        );
        assert_eq!(
            route_hash(Destination::Page(PageId::Oturumlar)),
            "#/oturumlar"
        );
        assert_eq!(
            intent_hash(Destination::Page(PageId::Hesaplar), Some(PageIntent::Ekle)),
            "#/hesaplar?ekle"
        );
        assert_eq!(
            Destination::parse("ayarlar/gelismis"),
            Some(Destination::Settings(SettingsTab::Gelismis))
        );
        // Every Settings tab the page has (`SETTINGS_TABS` in routes.ts), and none it has not.
        let tabs: Vec<&str> = SETTINGS_TABS.iter().map(|tab| tab.as_str()).collect();
        assert_eq!(
            tabs,
            vec![
                "genel",
                "oturumlar",
                "telefon",
                "bildirimler",
                "kisayollar",
                "araclar",
                "gelismis",
            ]
        );
        for tab in SETTINGS_TABS {
            let address = format!("ayarlar/{}", tab.as_str());
            assert_eq!(
                Destination::parse(&address),
                Some(Destination::Settings(tab))
            );
        }
        assert_eq!(Destination::parse("ayarlar/yok"), None);
        assert_eq!(Destination::parse("yok"), None);

        let json = serde_json::to_string(&Destination::Page(PageId::Oturumlar)).unwrap();
        assert_eq!(json, "\"oturumlar\"");
        let parsed: Destination = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, Destination::Page(PageId::Oturumlar));
    }

    #[test]
    fn a_thread_address_is_the_sessions_page_with_the_thread_id_after_it() {
        let id = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
        let thread = ThreadId::parse(id).unwrap();
        assert_eq!(thread.as_str(), id);
        let destination = Destination::parse(&format!("oturumlar/{id}")).unwrap();
        assert_eq!(destination, Destination::SessionsThread(thread));
        assert_eq!(destination.as_string(), format!("oturumlar/{id}"));
        assert_eq!(sessions_thread_hash(thread), format!("#/oturumlar/{id}"));
        assert_eq!(route_hash(destination), format!("#/oturumlar/{id}"));
        assert_eq!(intent_hash(destination, None), format!("#/oturumlar/{id}"));
        // As `sessionsThread` in routes.ts reads it back.
        assert_eq!(sessions_thread(&sessions_thread_hash(thread)), Some(thread));
        assert_eq!(
            sessions_thread(&format!("#/oturumlar/{id}?x=1")),
            Some(thread)
        );
        assert_eq!(sessions_thread("#/oturumlar"), None);
        assert_eq!(sessions_thread("#/oturumlar/"), None);
        assert_eq!(sessions_thread(&format!("#/ayarlar/{id}")), None);
        // Only the engine's 32 lowercase hexadecimal characters.
        for bad in [
            "demo-thread-idle",
            "0F1E2D3C4B5A69788796A5B4C3D2E1F0",
            "0f1e2d3c4b5a69788796a5b4c3d2e1f00",
            "0f1e2d3c4b5a69788796a5b4c3d2e1f",
            "0f1e2d3c4b5a69788796a5b4c3d2e1fg",
            "",
        ] {
            assert_eq!(
                Destination::parse(&format!("oturumlar/{bad}")),
                None,
                "{bad}"
            );
            assert_eq!(
                sessions_thread(&format!("#/oturumlar/{bad}")),
                None,
                "{bad}"
            );
        }
        let json = serde_json::to_string(&destination).unwrap();
        assert_eq!(json, format!("\"oturumlar/{id}\""));
        assert_eq!(
            serde_json::from_str::<Destination>(&json).unwrap(),
            destination
        );
    }
}
