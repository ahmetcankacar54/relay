//! The words of the page `relay remote` serves, in the language asked for.

/// Every string of the page as one JSON object, in `locale` (an IETF tag such as "tr" or
/// "pt-BR"; anything unknown reads as English). Empty until the page's strings move here.
pub fn strings(_locale: &str) -> String {
    "{}".to_string()
}
