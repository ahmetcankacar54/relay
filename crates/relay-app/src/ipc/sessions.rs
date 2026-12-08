//! The sessions engine RPC bridge: main-window-only channels `relay:sessions-call` (forwarding
//! `[method, params]` to `relay_agents::engine::Engine::call`) and `relay:sessions-open-link`
//! (opening a validated `http` or `https` URL in the default browser).

use relay_agents::api::ApiError;
use relay_agents::model::Caller;
use relay_core::store::schema;
use serde_json::{Value, json};
use url::Url;

use super::{Call, Callers, IpcResult, Registry, done};
use crate::state::STATE;

const MAX_METHOD_LEN: usize = 64;
const MAX_LINK_LEN: usize = 2048;
const NO_ENGINE_MESSAGE: &str = "Sessions are not available in this Relay process.";

pub fn register(registry: &mut Registry) {
    registry.handle_for("sessions-call", Callers::Main, sessions_call);
    registry.handle_for("sessions-open-link", Callers::Main, sessions_open_link);
}

/// Formats an [`ApiError`] as the JSON error string `{"code":"…","message":"…"}` returned over IPC.
pub(crate) fn api_error_text(error: &ApiError) -> String {
    serde_json::to_string(error).unwrap_or_else(|_| {
        json!({
            "code": "internal",
            "message": error.message,
        })
        .to_string()
    })
}

fn no_engine_error() -> String {
    api_error_text(&ApiError::busy(NO_ENGINE_MESSAGE))
}

fn parse_args(call: &Call) -> Result<(String, Value), String> {
    let method = call.string(0, 1, MAX_METHOD_LEN)?;
    let params = call.value(1, &schema::record(schema::any_string(), schema::unknown()))?;
    Ok((method, params))
}

fn sessions_call(call: &Call) -> IpcResult {
    let (method, params) = parse_args(call)?;
    let Some(engine) = crate::services::sessions::engine() else {
        return Err(no_engine_error());
    };
    engine
        .call(&Caller::Desktop, &method, params)
        .map_err(|error| api_error_text(&error))
}

fn validate_link(call: &Call) -> Result<String, String> {
    if call.args.len() != 1 {
        return Err("Expected one link URL.".to_owned());
    }
    let Some(raw) = call.arg(0).as_str() else {
        return Err("Link must be a text URL.".to_owned());
    };
    if raw.is_empty() {
        return Err("Link must not be empty.".to_owned());
    }
    if raw.chars().count() > MAX_LINK_LEN {
        return Err("Link must be at most 2,048 characters long.".to_owned());
    }
    let parsed = Url::parse(raw).map_err(|_| "Link is not a valid URL.".to_owned())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http and https links can be opened.".to_owned());
    }
    if parsed.host_str().is_none() {
        return Err("Link must include a host.".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Links with a user name or password cannot be opened.".to_owned());
    }
    Ok(parsed.into())
}

fn sessions_open_link(call: &Call) -> IpcResult {
    let url = validate_link(call)?;
    STATE.shell().open_external(&url)?;
    done()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Sender;

    #[test]
    fn api_error_maps_to_expected_json_text() {
        let cases = [
            (
                ApiError::not_found("Not found."),
                r#"{"code":"not-found","message":"Not found."}"#,
            ),
            (
                ApiError::forbidden("Only the desktop app may add projects."),
                r#"{"code":"forbidden","message":"Only the desktop app may add projects."}"#,
            ),
            (
                ApiError::invalid("Unknown method: nope."),
                r#"{"code":"invalid","message":"Unknown method: nope."}"#,
            ),
            (
                ApiError::busy("The sessions store is busy."),
                r#"{"code":"busy","message":"The sessions store is busy."}"#,
            ),
            (
                ApiError::internal("Internal store error."),
                r#"{"code":"internal","message":"Internal store error."}"#,
            ),
        ];
        for (error, expected) in cases {
            let text = api_error_text(&error);
            assert_eq!(text, expected);
            let roundtrip: ApiError = serde_json::from_str(&text).unwrap();
            assert_eq!(roundtrip, error);
        }
    }

    #[test]
    fn no_engine_error_is_busy_json() {
        assert_eq!(
            no_engine_error(),
            r#"{"code":"busy","message":"Sessions are not available in this Relay process."}"#
        );
    }

    #[test]
    fn parse_args_checks_method_length_and_object_params() {
        let ok_call = Call::new(
            Sender::Main,
            vec![json!("state.get"), json!({ "archived": false })],
        );
        let (method, params) = parse_args(&ok_call).unwrap();
        assert_eq!(method, "state.get");
        assert_eq!(params, json!({ "archived": false }));

        let max_len = "a".repeat(MAX_METHOD_LEN);
        let ok_max = Call::new(Sender::Main, vec![json!(max_len), json!({})]);
        assert!(parse_args(&ok_max).is_ok());

        let too_long = "a".repeat(MAX_METHOD_LEN + 1);
        assert!(parse_args(&Call::new(Sender::Main, vec![json!(too_long), json!({})])).is_err());
        assert!(parse_args(&Call::new(Sender::Main, vec![json!(""), json!({})])).is_err());
        assert!(parse_args(&Call::new(Sender::Main, vec![json!(42), json!({})])).is_err());
        assert!(parse_args(&Call::new(Sender::Main, vec![json!("state.get")])).is_err());
        assert!(
            parse_args(&Call::new(
                Sender::Main,
                vec![json!("state.get"), Value::Null]
            ))
            .is_err()
        );
        assert!(
            parse_args(&Call::new(
                Sender::Main,
                vec![json!("state.get"), json!([1, 2])]
            ))
            .is_err()
        );
    }

    #[test]
    fn validate_link_allows_only_plain_http_and_https_within_limit() {
        assert_eq!(
            validate_link(&Call::new(
                Sender::Main,
                vec![json!("https://example.com/path?a=1#frag")]
            ))
            .unwrap(),
            "https://example.com/path?a=1#frag"
        );
        assert_eq!(
            validate_link(&Call::new(Sender::Main, vec![json!("http://example.com")])).unwrap(),
            "http://example.com/"
        );

        let exact = format!("https://example.com/{}", "a".repeat(MAX_LINK_LEN - 20));
        assert_eq!(exact.chars().count(), MAX_LINK_LEN);
        assert!(validate_link(&Call::new(Sender::Main, vec![json!(exact)])).is_ok());

        let too_long = format!("https://example.com/{}", "a".repeat(MAX_LINK_LEN - 19));
        assert_eq!(too_long.chars().count(), MAX_LINK_LEN + 1);

        let bad_cases = [
            vec![],
            vec![json!("https://example.com"), json!("extra")],
            vec![json!(42)],
            vec![json!("")],
            vec![json!(too_long)],
            vec![json!("not a url")],
            vec![json!("/relative/path")],
            vec![json!("javascript:alert(1)")],
            vec![json!("data:text/html,<script>alert(1)</script>")],
            vec![json!("file:///etc/passwd")],
            vec![json!("mailto:test@example.com")],
            vec![json!("https://user@example.com")],
            vec![json!("https://:pass@example.com")],
            vec![json!("https://user:pass@example.com/secret")],
        ];
        for args in bad_cases {
            let err = validate_link(&Call::new(Sender::Main, args)).unwrap_err();
            assert!(!err.is_empty());
            assert!(err.ends_with('.'), "expected plain sentence, got: {err}");
        }
    }
}
