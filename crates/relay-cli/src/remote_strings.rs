//! The words of the page `relay remote` serves, in the language asked for.

use relay_i18n::{Locale, catalog, match_locale};
use serde_json::{Map, Value};

/// The catalog ids of the page's strings start with this; the page knows them without it.
const PREFIX: &str = "remotePage.";

/// Every string of the page as one JSON object, in `locale` (an IETF tag such as "tr" or
/// "pt-BR"; a regional tag reads as its language, anything unknown as English). Messages are
/// as the catalog has them: the page fills `{placeholders}` itself. `lang` is the language
/// that answered.
pub fn strings(locale: &str) -> String {
    let locale = match_locale(locale).unwrap_or(Locale::En);
    let english = catalog(Locale::En);
    let own = catalog(locale);
    let mut ids: Vec<&String> = english.keys().filter(|id| id.starts_with(PREFIX)).collect();
    ids.sort();
    let mut out = Map::new();
    out.insert("lang".to_string(), Value::from(locale.as_str()));
    for id in ids {
        let message = own.get(id).unwrap_or(&english[id]);
        out.insert(
            id[PREFIX.len()..].to_string(),
            Value::from(message.as_str()),
        );
    }
    Value::Object(out).to_string()
}
