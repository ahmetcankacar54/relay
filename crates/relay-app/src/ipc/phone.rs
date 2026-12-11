//! Settings → Phone access: the main window's calls (`relay:phone-*`), each the only way to change
//! what it changes. The settings patch cannot turn phone access on, open an account to phones or
//! show the CLIs' limits on them.

use super::{Call, Callers, IpcResult, Registry, reply};
use crate::services::phone;

pub fn register(registry: &mut Registry) {
    registry.handle_for("phone-status", Callers::Main, phone_status);
    registry.handle_for("phone-set-enabled", Callers::Main, phone_set_enabled);
    registry.handle_for("phone-pair", Callers::Main, phone_pair);
    registry.handle_for("phone-devices", Callers::Main, phone_devices);
    registry.handle_for("phone-remove-device", Callers::Main, phone_remove_device);
    registry.handle_for(
        "phone-set-device-full-access",
        Callers::Main,
        phone_set_device_full_access,
    );
    registry.handle_for("phone-set-account", Callers::Main, phone_set_account);
    registry.handle_for("phone-set-cli-limits", Callers::Main, phone_set_cli_limits);
}

const BAD_DEVICE: &str = "Not a device id.";

/// A paired device's id: 1 to 64 letters and digits.
fn device_id(call: &Call, index: usize) -> Result<String, String> {
    let id = call.string(index, 1, 64)?;
    if !phone::valid_device_id(&id) {
        return Err(BAD_DEVICE.into());
    }
    Ok(id)
}

/// `[accountId, open, confirmWork?]`: a work account opens only with `confirmWork: true`.
fn account_args(call: &Call) -> Result<(String, bool, bool), String> {
    let id = call.id(0)?;
    let open = call.bool(1)?;
    let confirm_work = if call.absent(2) { false } else { call.bool(2)? };
    Ok((id, open, confirm_work))
}

fn phone_status(_call: &Call) -> IpcResult {
    reply(phone::status())
}

fn phone_set_enabled(call: &Call) -> IpcResult {
    reply(phone::set_enabled(call.bool(0)?)?)
}

fn phone_pair(_call: &Call) -> IpcResult {
    reply(phone::pair()?)
}

fn phone_devices(_call: &Call) -> IpcResult {
    reply(phone::devices())
}

fn phone_remove_device(call: &Call) -> IpcResult {
    reply(phone::remove_device(&device_id(call, 0)?)?)
}

fn phone_set_device_full_access(call: &Call) -> IpcResult {
    let id = device_id(call, 0)?;
    reply(phone::set_device_full_access(&id, call.bool(1)?)?)
}

fn phone_set_account(call: &Call) -> IpcResult {
    let (id, open, confirm_work) = account_args(call)?;
    reply(phone::set_account(&id, open, confirm_work)?)
}

fn phone_set_cli_limits(call: &Call) -> IpcResult {
    reply(phone::set_cli_limits(call.bool(0)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Sender;
    use serde_json::{Value, json};

    const ACCOUNT: &str = "7b0f1c8e-1111-4c3a-9a55-000000000001";

    #[test]
    fn a_device_id_is_short_letters_and_digits() {
        let id = |value: Value| device_id(&Call::new(Sender::Main, vec![value]), 0);
        assert_eq!(id(json!("a1b2c3d4")), Ok("a1b2c3d4".to_owned()));
        for bad in [
            json!(""),
            json!("../devices"),
            json!("a b"),
            json!("a.b"),
            json!("x".repeat(65)),
            json!(7),
            Value::Null,
        ] {
            assert!(id(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn opening_an_account_takes_its_id_a_choice_and_an_explicit_confirmation() {
        let args = |values: Vec<Value>| account_args(&Call::new(Sender::Main, values));
        assert_eq!(
            args(vec![json!(ACCOUNT), json!(true)]),
            Ok((ACCOUNT.to_owned(), true, false))
        );
        assert_eq!(
            args(vec![json!(ACCOUNT), json!(true), Value::Null]),
            Ok((ACCOUNT.to_owned(), true, false))
        );
        assert_eq!(
            args(vec![json!(ACCOUNT), json!(true), json!(true)]),
            Ok((ACCOUNT.to_owned(), true, true))
        );
        assert!(args(vec![json!("not-an-id"), json!(true)]).is_err());
        assert!(args(vec![json!(ACCOUNT)]).is_err());
        assert!(args(vec![json!(ACCOUNT), json!("yes")]).is_err());
        // Only `true` itself confirms; anything else is refused, not read as a yes.
        assert!(args(vec![json!(ACCOUNT), json!(true), json!("true")]).is_err());
        assert!(args(vec![json!(ACCOUNT), json!(true), json!(1)]).is_err());
    }
}
