//! The one way a link leaves the app: the person is shown where it goes, with
//! any warning about its address, and only their answer opens it.

use super::*;
use crate::external_links::{self, LinkKind};
use crate::{DialogBridge, NoticeTone};

impl Controller {
    /// Asks before opening a link from anywhere in the app. The link checked
    /// here is the one kept and opened, not anything the dialog hands back.
    pub(super) fn ask_to_open(&mut self, raw: &str) {
        let Some(link) = external_links::inspect(raw) else {
            toast(&self.ui, "This link cannot be opened.", NoticeTone::Error);
            return;
        };
        let warned = !link.warnings.is_empty();
        let (title, body, action) = match link.kind {
            LinkKind::Web => ("Open this link?", "It opens in your browser.", "Open"),
            LinkKind::Email => ("Write an email?", "It opens in your mail app.", "Open"),
            LinkKind::Phone => ("Call this number?", "It opens in your phone app.", "Open"),
        };
        let title = if warned {
            "This link may not be what it seems"
        } else {
            title
        };
        let action = if warned { "Open anyway" } else { action };
        let warnings: Vec<SharedString> = link
            .warnings
            .iter()
            .map(|warning| warning.as_str().into())
            .collect();
        let address = link.shown_target();
        // A suspect name leads with the form it is looked up by, so the bold
        // line is never the imitation.
        let (host, host_note) = match &link.ascii_host {
            Some(ascii) if warned => (ascii.clone(), format!("Written as {}", link.host)),
            Some(ascii) => (link.host.clone(), format!("Looked up as {ascii}")),
            None => (link.host.clone(), String::new()),
        };
        self.external_link = Some(link);
        self.with_link_dialog(|dialog| {
            dialog.set_link_title(title.into());
            dialog.set_link_body(body.into());
            dialog.set_link_host(host.into());
            dialog.set_link_host_note(host_note.into());
            dialog.set_link_address(address.into());
            dialog.set_link_warnings(ModelRc::new(VecModel::from(warnings)));
            dialog.set_link_action(action.into());
            dialog.set_link_open(true);
        });
    }

    fn open_asked_link(&mut self) {
        let Some(link) = self.external_link.take() else {
            return;
        };
        self.close_link_dialog();
        if let Err(error) = open::that_detached(&link.target) {
            toast(
                &self.ui,
                &format!("Could not open the link: {error}"),
                NoticeTone::Error,
            );
        }
    }

    /// Also for a lock, which drops the address the dialog was showing.
    pub(super) fn close_link_dialog(&mut self) {
        self.external_link = None;
        self.with_link_dialog(|dialog| {
            dialog.set_link_open(false);
            dialog.set_link_title("".into());
            dialog.set_link_host("".into());
            dialog.set_link_host_note("".into());
            dialog.set_link_address("".into());
            dialog.set_link_warnings(ModelRc::default());
        });
    }

    fn with_link_dialog(&self, apply: impl FnOnce(&DialogBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<DialogBridge>());
        }
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<DialogBridge>();
    let shared = Rc::clone(controller);
    bridge.on_open_link(move || shared.borrow_mut().open_asked_link());
    let shared = Rc::clone(controller);
    bridge.on_cancel_link(move || shared.borrow_mut().close_link_dialog());
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use slint::Model;

    use super::super::lock_tests::headless_window;
    use super::*;
    use crate::{BookmarksBridge, ChatsBridge, NotesBridge, OnboardingBridge};

    fn demo(ui: &AppWindow) -> Shared {
        let controller = Rc::new(RefCell::new(Controller::new(
            ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        )));
        crate::app::controller::wire(ui, &controller);
        controller.borrow_mut().refresh_all();
        controller
    }

    fn asked(controller: &Shared) -> Option<String> {
        let controller = controller.borrow();
        controller
            .external_link
            .as_ref()
            .map(|link| link.target.clone())
    }

    // Opening is never pressed here: it would start the browser.
    #[test]
    fn every_way_out_asks_first() {
        let (_screen, ui) = headless_window();
        let controller = demo(&ui);
        let dialog = ui.global::<DialogBridge>();

        let clicks: [(&str, &dyn Fn(), &str); 5] = [
            (
                "note",
                &|| {
                    ui.global::<NotesBridge>()
                        .invoke_link_clicked("https://example.com/a".into())
                },
                "https://example.com/a",
            ),
            (
                "bookmark",
                &|| {
                    ui.global::<BookmarksBridge>()
                        .invoke_open_link("handbook".into())
                },
                "https://example.com/handbook",
            ),
            (
                "chat",
                &|| {
                    ui.global::<ChatsBridge>()
                        .invoke_open_link("https://example.org/trains".into())
                },
                "https://example.org/trains",
            ),
            (
                "contact",
                &|| {
                    ui.global::<ContactsBridge>()
                        .invoke_open_href("mailto:ada@example.com".into())
                },
                "mailto:ada@example.com",
            ),
            (
                "onboarding",
                &|| {
                    ui.global::<OnboardingBridge>()
                        .invoke_open_link("https://example.net/".into())
                },
                "https://example.net/",
            ),
        ];
        for (from, click, target) in clicks {
            click();
            assert!(dialog.get_link_open(), "{from}");
            assert!(ui.get_dialog_showing(), "{from}");
            assert_eq!(asked(&controller).as_deref(), Some(target), "{from}");
            assert_eq!(dialog.get_link_address(), target, "{from}");

            dialog.invoke_cancel_link();
            assert!(!dialog.get_link_open(), "{from}");
            assert_eq!(asked(&controller), None, "{from}");
        }
    }

    #[test]
    fn a_lookalike_is_warned_about_and_named() {
        let (_screen, ui) = headless_window();
        let controller = demo(&ui);
        let dialog = ui.global::<DialogBridge>();

        controller
            .borrow_mut()
            .ask_to_open("https://\u{430}\u{440}\u{440}\u{4CF}\u{435}.com/login");

        assert_eq!(
            dialog.get_link_title(),
            "This link may not be what it seems"
        );
        assert_eq!(dialog.get_link_action(), "Open anyway");
        assert_eq!(dialog.get_link_host(), "xn--80ak6aa92e.com");
        assert_eq!(
            dialog.get_link_host_note(),
            "Written as \u{430}\u{440}\u{440}\u{4CF}\u{435}.com"
        );
        let warnings = dialog.get_link_warnings();
        assert_eq!(warnings.row_count(), 1);
        assert!(warnings.row_data(0).unwrap().contains("apple.com"));
    }

    #[test]
    fn a_link_that_cannot_leave_is_not_asked_about() {
        let (_screen, ui) = headless_window();
        let controller = demo(&ui);

        controller.borrow_mut().ask_to_open("javascript:alert(1)");

        assert!(!ui.global::<DialogBridge>().get_link_open());
        assert_eq!(asked(&controller), None);
    }

    #[test]
    fn a_lock_drops_the_question() {
        let (_screen, ui) = headless_window();
        let controller = demo(&ui);
        let dialog = ui.global::<DialogBridge>();

        controller
            .borrow_mut()
            .ask_to_open("https://example.com/private");
        controller.borrow_mut().on_vault_event(VaultEvent::Locked);

        assert!(!dialog.get_link_open());
        assert_eq!(dialog.get_link_address(), "");
        assert_eq!(dialog.get_link_host(), "");
        assert_eq!(asked(&controller), None);
    }
}
