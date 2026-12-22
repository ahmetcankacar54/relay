//! A quit macOS asks for: Dock → Quit, Activity Monitor's Quit, another program's quit event.
//! AppKit asks the app's delegate (`applicationShouldTerminate:`) and, without an answer, ends the
//! app at once. tao's delegate has none, so Relay gives it one: the quit is refused there, and
//! Relay's own quit runs instead, with its safeguards (`lifecycle::before_quit`), as Electron's
//! `before-quit` had it. Only `terminate:` asks here; Relay's own quit ends tao's event loop with
//! `stop:`, which asks nobody.

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};

use crate::lifecycle::system_shutting_down;
use crate::state::{STATE, lock};

/// `kAEQuitApplication`, and `kAEQuitReason`: the attribute that says why macOS asks for the quit.
const QUIT_APPLICATION: u32 = u32::from_be_bytes(*b"quit");
const QUIT_REASON: u32 = u32::from_be_bytes(*b"why?");

/// The reasons of a log-out, restart or shutdown (AERegistry.h). `kAEQuitAll` is not one.
const SYSTEM_REASONS: [u32; 6] = [
    u32::from_be_bytes(*b"logo"),
    u32::from_be_bytes(*b"rlgo"),
    u32::from_be_bytes(*b"rest"),
    u32::from_be_bytes(*b"rrst"),
    u32::from_be_bytes(*b"shut"),
    u32::from_be_bytes(*b"rsdn"),
];

/// Whether a quit macOS asks for ends Relay at once: Relay is already quitting for good, or the
/// system is going down, which nothing may hold up. AppKit gives the signal behind `shutdown_at`
/// just before it asks, but promises no order, so the quit's own `reason` counts too.
fn ends_now(quitting: bool, shutdown_at: Option<i64>, now: i64, reason: Option<u32>) -> bool {
    quitting
        || system_shutting_down(shutdown_at, now)
        || reason.is_some_and(|reason| SYSTEM_REASONS.contains(&reason))
}

/// Why macOS asks for the quit it is asking for now: read from the current Apple event, so only
/// inside `applicationShouldTerminate:`. `None` for a quit without a reason, as the Dock's.
fn quit_reason() -> Option<u32> {
    let event = NSAppleEventManager::sharedAppleEventManager().currentAppleEvent()?;
    // Sent directly, as in `launched_as_login_item`.
    // SAFETY: NSAppleEventDescriptor's `eventID` and `attributeDescriptorForKeyword:` take and
    // return these exact types.
    let id: u32 = unsafe { objc2::msg_send![&*event, eventID] };
    if id != QUIT_APPLICATION {
        return None;
    }
    let reason: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { objc2::msg_send![&*event, attributeDescriptorForKeyword: QUIT_REASON] };
    let reason = reason?;
    // A type or an enumeration, whichever the sender chose; the other reads as 0.
    // SAFETY: `typeCodeValue` takes nothing and returns an OSType.
    let code: u32 = unsafe { objc2::msg_send![&*reason, typeCodeValue] };
    Some(if code == 0 {
        reason.enumCodeValue()
    } else {
        code
    })
}

/// `applicationShouldTerminate:`.
extern "C-unwind" fn should_terminate(
    _delegate: &AnyObject,
    _cmd: Sel,
    _sender: *mut NSApplication,
) -> NSApplicationTerminateReply {
    let shutdown_at = *lock(&STATE.system_shutdown_at);
    if ends_now(
        STATE.quitting(),
        shutdown_at,
        relay_core::clock::now_ms(),
        quit_reason(),
    ) {
        STATE.set_quitting(true);
        return NSApplicationTerminateReply::TerminateNow;
    }
    // Only posts the request: the event loop takes it up once AppKit has its answer.
    crate::lifecycle::quit();
    NSApplicationTerminateReply::TerminateCancel
}

type ShouldTerminate =
    extern "C-unwind" fn(&AnyObject, Sel, *mut NSApplication) -> NSApplicationTerminateReply;

/// Gives `class` the method; false when it has one already, which stays.
fn add_should_terminate(class: &AnyClass) -> bool {
    let selector = sel!(applicationShouldTerminate:);
    if class.responds_to(selector) {
        return false;
    }
    // SAFETY: the encoding is the function's own signature: an NSUInteger from self, the selector
    // and an object. The runtime locks the class while it adds the method.
    unsafe {
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            selector,
            std::mem::transmute::<ShouldTerminate, Imp>(should_terminate),
            c"Q@:@".as_ptr(),
        )
        .as_bool()
    }
}

/// Answers macOS's quits from now on; call once at startup, on the main thread, after tao set the
/// app's delegate (from Tauri's `setup`).
pub fn answer_system_quits() {
    let refused = |why: &str| crate::services::errors::record_main_error("system-quit", why);
    let Some(delegate) =
        MainThreadMarker::new().and_then(|mtm| NSApplication::sharedApplication(mtm).delegate())
    else {
        return refused("The app has no delegate to answer a quit macOS asks for.");
    };
    let delegate: &AnyObject = (*delegate).as_ref();
    if !add_should_terminate(delegate.class()) {
        refused("The app's delegate already answers applicationShouldTerminate:; left as it is.");
    }
}

/// Sends this process the quit event the Dock sends (with `reason`, the one macOS sends at a log-out
/// or shutdown) and tells whether AppKit replied that the quit was refused. It goes out on the main
/// thread, outside tao's callbacks, where AppKit takes such an event in; so call this elsewhere.
/// The target is this process itself, so no other app can get it and macOS asks for no permission.
#[cfg(feature = "smoke")]
pub fn quit_event_refused(reason: Option<[u8; 4]>) -> Result<bool, String> {
    let (answer, answered) = std::sync::mpsc::channel();
    let send = block2::RcBlock::new(move || {
        let _ = answer.send(send_quit_event(reason));
    });
    // SAFETY: the block owns what it uses, all of which may move to the main thread.
    unsafe { objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&send) };
    answered.recv().map_err(|error| error.to_string())?
}

#[cfg(feature = "smoke")]
fn send_quit_event(reason: Option<[u8; 4]>) -> Result<bool, String> {
    use objc2::msg_send;
    use objc2_foundation::NSAppleEventSendOptions;

    /// `kCoreEventClass`, `keyErrorNumber`, and `userCanceledErr`, AppKit's reply to a refused quit.
    const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
    const ERROR_NUMBER: u32 = u32::from_be_bytes(*b"errn");
    const USER_CANCELED: i32 = -128;

    let class = objc2::class!(NSAppleEventDescriptor);
    let pid = std::process::id() as i32;
    // SAFETY: NSAppleEventDescriptor methods with their exact argument and return types; -1 is
    // `kAutoGenerateReturnID`, 0 `kAnyTransactionID`.
    let event: Retained<NSAppleEventDescriptor> = unsafe {
        let target: Retained<NSAppleEventDescriptor> =
            msg_send![class, descriptorWithProcessIdentifier: pid];
        msg_send![
            class,
            appleEventWithEventClass: CORE_EVENT,
            eventID: QUIT_APPLICATION,
            targetDescriptor: &*target,
            returnID: -1i16,
            transactionID: 0i32,
        ]
    };
    if let Some(reason) = reason {
        // SAFETY: as above.
        unsafe {
            let reason: Retained<NSAppleEventDescriptor> =
                msg_send![class, descriptorWithTypeCode: u32::from_be_bytes(reason)];
            let () = msg_send![&*event, setAttributeDescriptor: &*reason, forKeyword: QUIT_REASON];
        }
    }
    let reply = event
        .sendEventWithOptions_timeout_error(NSAppleEventSendOptions::WaitForReply, 30.0)
        .map_err(|error| error.to_string())?;
    // SAFETY: as above.
    let number: Option<Retained<NSAppleEventDescriptor>> =
        unsafe { msg_send![&*reply, paramDescriptorForKeyword: ERROR_NUMBER] };
    Ok(number.is_some_and(|number| number.int32Value() == USER_CANCELED))
}

#[cfg(test)]
mod tests {
    use objc2::runtime::{ClassBuilder, NSObject};
    use objc2::{ClassType, msg_send};

    use super::*;
    use crate::lifecycle::SHUTDOWN_GRACE_MS;

    /// The Dock's quit, Activity Monitor's and a script's carry no reason or "quit all".
    #[test]
    fn a_quit_macos_asks_for_goes_through_relays_own_quit() {
        assert!(!ends_now(false, None, 1_000, None));
        let quit_all = u32::from_be_bytes(*b"quia");
        assert!(!ends_now(false, None, 1_000, Some(quit_all)));
        // A shutdown the user cancelled a while ago lifts nothing.
        assert!(!ends_now(false, Some(0), SHUTDOWN_GRACE_MS, None));
    }

    #[test]
    fn a_relay_that_is_already_quitting_ends_at_once() {
        assert!(ends_now(true, None, 1_000, None));
    }

    /// Either sign is enough: the shutdown signal seen before, or the reason on the quit itself.
    #[test]
    fn a_log_out_restart_or_shutdown_is_never_held_up() {
        assert!(ends_now(false, Some(1_000), 1_001, None));
        for reason in SYSTEM_REASONS {
            assert!(ends_now(false, None, 1_000, Some(reason)));
        }
    }

    /// A delegate as tao's, without the method, gets it, and AppKit's question is answered
    /// "not now"; asking to install it again changes nothing.
    #[test]
    fn a_delegate_without_an_answer_to_a_quit_gets_relays() {
        let class = ClassBuilder::new(c"RelayTestDelegateWithout", NSObject::class())
            .unwrap()
            .register();
        assert!(add_should_terminate(class));
        // SAFETY: a plain NSObject subclass, and the method with its own signature.
        let answer: NSApplicationTerminateReply = unsafe {
            let delegate: Retained<NSObject> = msg_send![class, new];
            let sender: Option<&AnyObject> = None;
            msg_send![&*delegate, applicationShouldTerminate: sender]
        };
        assert_eq!(answer, NSApplicationTerminateReply::TerminateCancel);
        assert!(!add_should_terminate(class));
    }

    #[test]
    fn a_delegate_that_answers_a_quit_itself_keeps_its_answer() {
        extern "C-unwind" fn later(
            _delegate: &NSObject,
            _cmd: Sel,
            _sender: *mut AnyObject,
        ) -> NSApplicationTerminateReply {
            NSApplicationTerminateReply::TerminateLater
        }
        let mut builder = ClassBuilder::new(c"RelayTestDelegateWith", NSObject::class()).unwrap();
        // SAFETY: the function has the method's signature.
        unsafe {
            builder.add_method(
                sel!(applicationShouldTerminate:),
                later as extern "C-unwind" fn(_, _, _) -> _,
            );
        }
        let class = builder.register();
        assert!(!add_should_terminate(class));
        // SAFETY: as above.
        let answer: NSApplicationTerminateReply = unsafe {
            let delegate: Retained<NSObject> = msg_send![class, new];
            let sender: Option<&AnyObject> = None;
            msg_send![&*delegate, applicationShouldTerminate: sender]
        };
        assert_eq!(answer, NSApplicationTerminateReply::TerminateLater);
    }
}
