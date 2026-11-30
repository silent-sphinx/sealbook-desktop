//! Locks the vault when the computer sleeps or its screen is locked, whatever
//! the idle timeout says. Only macOS so far.

#[cfg(target_os = "macos")]
pub use macos::install;

#[cfg(not(target_os = "macos"))]
pub fn install(_ui: &crate::AppWindow, _controller: &super::controller::Shared) {}

#[cfg(target_os = "macos")]
mod macos {
    use std::rc::Rc;
    use std::time::Duration;

    use objc2::rc::Retained;
    use objc2::runtime::NSObject;
    use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass};
    use objc2_app_kit::{
        NSWorkspace, NSWorkspaceSessionDidResignActiveNotification,
        NSWorkspaceWillSleepNotification,
    };
    use objc2_foundation::{
        NSDistributedNotificationCenter, NSNotification, NSNotificationSuspensionBehavior, NSString,
    };
    use slint::ComponentHandle;

    use super::super::controller::Shared;
    use crate::{AppWindow, ShellBridge};

    /// Apple does not document this name. It is the only notice of a locked
    /// screen that does not also fire when the display merely sleeps.
    const SCREEN_LOCKED: &str = "com.apple.screenIsLocked";
    const RETRY: Duration = Duration::from_millis(100);

    define_class!(
        // SAFETY: `NSObject` asks nothing of a subclass, and `Observer` has no `Drop`.
        #[unsafe(super(NSObject))]
        #[name = "SealbookSystemLockObserver"]
        #[ivars = Box<dyn Fn()>]
        struct Observer;

        impl Observer {
            #[unsafe(method(systemLocking:))]
            fn system_locking(&self, _notification: &NSNotification) {
                (self.ivars())();
            }
        }
    );

    impl Observer {
        fn new(on_lock: impl Fn() + 'static) -> Retained<Self> {
            let this = Self::alloc().set_ivars(Box::new(on_lock) as Box<dyn Fn()>);
            // SAFETY: `init` is `NSObject`'s initialiser.
            unsafe { msg_send![super(this), init] }
        }
    }

    pub fn install(ui: &AppWindow, controller: &Shared) {
        let controller = Rc::clone(controller);
        let observer = observe(move || lock(Rc::clone(&controller)));
        // The centres do not keep it alive, and it is wanted until the app ends.
        std::mem::forget(observer);
        ui.global::<ShellBridge>().set_locks_with_system(true);
    }

    fn lock(controller: Shared) {
        if let Ok(mut controller) = controller.try_borrow_mut() {
            controller.lock();
            return;
        }
        // Dropping the request would leave the vault open.
        slint::Timer::single_shot(RETRY, move || lock(controller));
    }

    /// `on_lock` runs on the thread that calls this, which has to be the main
    /// thread: that is where both centres deliver.
    fn observe(on_lock: impl Fn() + 'static) -> Retained<Observer> {
        let observer = Observer::new(on_lock);
        let selector = sel!(systemLocking:);
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        // SAFETY: AppKit's own notification names.
        let names = unsafe {
            [
                NSWorkspaceWillSleepNotification,
                // Another user is switching in, and this session stays running.
                NSWorkspaceSessionDidResignActiveNotification,
            ]
        };
        for name in names {
            // SAFETY: `selector` is a method of `observer` that takes the notification.
            unsafe {
                workspace.addObserver_selector_name_object(&observer, selector, Some(name), None);
            }
        }
        // The default holds notifications back while the app is not in front,
        // which would leave the vault open until someone came back to it.
        // SAFETY: as above.
        unsafe {
            NSDistributedNotificationCenter::defaultCenter()
                .addObserver_selector_name_object_suspensionBehavior(
                    &observer,
                    selector,
                    Some(&NSString::from_str(SCREEN_LOCKED)),
                    None,
                    NSNotificationSuspensionBehavior::DeliverImmediately,
                );
        }
        observer
    }

    #[cfg(test)]
    mod tests {
        use std::cell::Cell;

        use super::*;

        /// The screen lock is left to a manual check: posting its notification
        /// would tell every app on the machine that the screen had locked.
        #[test]
        fn sleep_and_switching_user_ask_for_a_lock() {
            let count = Rc::new(Cell::new(0));
            let counter = Rc::clone(&count);
            let observer = observe(move || counter.set(counter.get() + 1));
            let center = NSWorkspace::sharedWorkspace().notificationCenter();
            // SAFETY: AppKit's own names, posted with no object or user info.
            unsafe {
                center.postNotificationName_object(NSWorkspaceWillSleepNotification, None);
                assert_eq!(count.get(), 1);
                center.postNotificationName_object(
                    NSWorkspaceSessionDidResignActiveNotification,
                    None,
                );
                assert_eq!(count.get(), 2);
                center.removeObserver(&observer);
            }
        }
    }
}
