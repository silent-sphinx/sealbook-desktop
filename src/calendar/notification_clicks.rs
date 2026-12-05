//! Opens the event of a reminder that is clicked, including one clicked after
//! Sealbook has quit, which macOS answers by launching it.
//!
//! macOS hands a click to the notification centre's delegate, but only to one
//! set before the app finishes launching. The notification library sets its own
//! the first time it is used, and that one drops a click it has no waiting
//! thread for, which after a relaunch is every click. So ours replaces it at
//! startup, and the event id travels in the request identifier rather than in
//! a thread that the quit ended.

#[cfg(any(target_os = "macos", test))]
const PREFIX: &str = "sealbook-reminder:";

/// The identifier a reminder is posted under. `lead` keeps two alerts for one
/// occurrence apart, since a second one under the same identifier replaces the first.
#[cfg(any(target_os = "macos", test))]
pub fn request_id(event_id: &str, lead: i32) -> String {
    format!("{PREFIX}{lead}:{event_id}")
}

/// The event a reminder's identifier names, or `None` for one that is not a
/// reminder of ours.
#[cfg(any(target_os = "macos", test))]
pub fn event_of(request_id: &str) -> Option<&str> {
    let (lead, event_id) = request_id.strip_prefix(PREFIX)?.split_once(':')?;
    lead.parse::<i32>().ok()?;
    (!event_id.is_empty()).then_some(event_id)
}

#[cfg(target_os = "macos")]
pub use macos::{install, post};

#[cfg(target_os = "macos")]
mod macos {
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{define_class, msg_send, AnyThread};
    use objc2_foundation::{NSObject, NSObjectProtocol};
    use objc2_user_notifications::{
        UNNotification, UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
        UNNotificationResponse, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };

    use super::{event_of, request_id};

    define_class!(
        // SAFETY: `NSObject` asks nothing of a subclass, and `Delegate` has no `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "SealbookNotificationDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// Without it, macOS shows nothing while Sealbook is in front.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                done.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                done: &block2::DynBlock<dyn Fn()>,
            ) {
                // SAFETY: a constant UserNotifications exports.
                let opened = response
                    .actionIdentifier()
                    .isEqualToString(unsafe { UNNotificationDefaultActionIdentifier });
                let id = response.notification().request().identifier().to_string();
                if let (true, Some(event_id)) = (opened, event_of(&id)) {
                    let event_id = event_id.to_string();
                    // Queued until the event loop runs, which after a relaunch
                    // is once the window is up.
                    let _ = slint::invoke_from_event_loop(move || {
                        crate::app::controller::reminder_clicked(event_id);
                    });
                }
                done.call(());
            }
        }
    );

    impl Delegate {
        fn new() -> Retained<Self> {
            let this = Self::alloc().set_ivars(());
            // SAFETY: `init` is `NSObject`'s initialiser.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// Sets the delegate. Call on the main thread once the window exists and
    /// before the event loop runs.
    pub fn install() {
        // Without a bundle, as under `cargo run`, the notification centre crashes.
        if mac_usernotifications::check_bundle().is_err() {
            return;
        }
        // Starts the library's worker, which sets the library's delegate before
        // it runs this, so the one set next is not replaced later.
        mac_usernotifications::block_on(mac_usernotifications::cancel_pending(""));
        let delegate = Delegate::new();
        UNUserNotificationCenter::currentNotificationCenter()
            .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // The centre holds it weakly, and it is wanted until the app ends.
        std::mem::forget(delegate);
    }

    /// Posts a reminder whose click the delegate can trace to `event_id`.
    pub fn post(title: &str, body: &str, event_id: &str, lead: i32) {
        let sent = mac_usernotifications::block_on(
            mac_usernotifications::Notification::new()
                .title(title)
                .message(body)
                .id(&request_id(event_id, lead))
                .send(),
        );
        // Dropping the handle stops the library waiting for a click it would
        // never be given.
        if let Err(error) = sent {
            eprintln!("could not show a reminder: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reminder_identifier_names_its_event() {
        let id = request_id("event:2026-12-05", 15);
        assert_eq!(event_of(&id), Some("event:2026-12-05"));
        assert_eq!(event_of(&request_id("e", -30)), Some("e"));
    }

    #[test]
    fn identifiers_that_are_not_ours_name_nothing() {
        assert_eq!(event_of("8A1F-UUID"), None);
        assert_eq!(event_of("sealbook-reminder:soon:e"), None);
        assert_eq!(event_of("sealbook-reminder:15:"), None);
        assert_eq!(event_of("sealbook-reminder:15"), None);
    }

    #[test]
    fn two_alerts_for_one_occurrence_are_posted_apart() {
        assert_ne!(request_id("e", 0), request_id("e", 15));
    }
}
