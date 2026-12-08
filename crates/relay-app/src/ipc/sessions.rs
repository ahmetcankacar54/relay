//! The sessions engine RPC bridge: one main-window-only channel `relay:sessions-call` forwarding
//! `[method, params]` to `relay_agents::engine::Engine::call`.

use relay_agents::api::ApiError;
use relay_agents::model::Caller;
use relay_core::store::schema;
use serde_json::{Value, json};

use super::{Call, Callers, IpcResult, Registry};

const MAX_METHOD_LEN: usize = 64;
const NO_ENGINE_MESSAGE: &str = "Sessions are not available in this Relay process.";

pub fn register(registry: &mut Registry) {
    registry.handle_for("sessions-call", Callers::Main, sessions_call);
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
}
