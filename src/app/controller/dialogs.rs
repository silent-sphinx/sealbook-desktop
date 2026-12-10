//! The one confirm dialog and the one colour dialog that the screens share. Each
//! screen keeps what it is waiting on, and the dialog's owner says which hears
//! the answer.

use super::*;
use crate::{DialogBridge, DialogOwner};

impl Controller {
    fn with_dialogs(&self, apply: impl FnOnce(&DialogBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<DialogBridge>());
        }
    }

    pub(super) fn ask(
        &self,
        owner: DialogOwner,
        title: &str,
        body: &str,
        action: &str,
        danger: bool,
    ) {
        self.with_dialogs(|dialog| {
            dialog.set_confirm_title(title.into());
            dialog.set_confirm_body(body.into());
            dialog.set_confirm_text(action.into());
            dialog.set_confirm_danger(danger);
            dialog.set_confirm_owner(owner);
        });
    }

    /// Takes the question down, unless another screen is the one asking.
    pub(super) fn close_confirm(&self, owner: DialogOwner) {
        self.with_dialogs(|dialog| {
            if dialog.get_confirm_owner() == owner {
                clear_confirm(dialog);
            }
        });
    }

    pub(super) fn show_colours(&self, owner: DialogOwner, current: &str) {
        self.with_dialogs(|dialog| {
            dialog.set_palette(bookmarks::colour_palette());
            dialog.set_colour_current(current.into());
            dialog.set_colour_owner(owner);
        });
    }

    pub(super) fn close_colours(&self, owner: DialogOwner) {
        self.with_dialogs(|dialog| {
            if dialog.get_colour_owner() == owner {
                dialog.set_colour_owner(DialogOwner::None);
            }
        });
    }

    /// The swatch the colour dialog shows as chosen.
    pub(super) fn shown_colour(&self) -> Option<String> {
        self.ui
            .upgrade()
            .map(|ui| ui.global::<DialogBridge>().get_colour_current().into())
    }

    /// For a lock, which also drops the text a question was showing.
    pub(super) fn close_dialogs(&self) {
        self.with_dialogs(|dialog| {
            clear_confirm(dialog);
            dialog.set_colour_owner(DialogOwner::None);
        });
    }

    fn asking(&self) -> DialogOwner {
        self.ui.upgrade().map_or(DialogOwner::None, |ui| {
            ui.global::<DialogBridge>().get_confirm_owner()
        })
    }

    fn colouring(&self) -> DialogOwner {
        self.ui.upgrade().map_or(DialogOwner::None, |ui| {
            ui.global::<DialogBridge>().get_colour_owner()
        })
    }

    fn confirm_asked(&mut self) {
        match self.asking() {
            DialogOwner::Bookmarks => self.confirm_bookmark_dialog(),
            DialogOwner::Calendar => self.confirm_calendar_action(),
            DialogOwner::Chats => self.confirm_chats(),
            DialogOwner::Drive => self.confirm_drive_dialog(),
            DialogOwner::Notes => self.confirm_note_dialog(),
            DialogOwner::Tasks => self.confirm_task_dialog(),
            DialogOwner::None => {}
        }
    }

    fn cancel_asked(&mut self) {
        match self.asking() {
            DialogOwner::Bookmarks => self.cancel_bookmark_confirm(),
            DialogOwner::Calendar => self.cancel_calendar_confirm(),
            DialogOwner::Chats => self.close_chats_confirm(),
            DialogOwner::Drive => self.close_drive_confirm(),
            DialogOwner::Notes => self.close_note_dialog(),
            DialogOwner::Tasks => self.cancel_task_confirm(),
            DialogOwner::None => {}
        }
    }

    fn pick_colour(&mut self, picked: String) {
        match self.colouring() {
            DialogOwner::Bookmarks => self.pick_collection_colour(picked),
            DialogOwner::Chats => self.pick_chat_colour(picked),
            DialogOwner::Drive => self.pick_drive_colour(picked),
            DialogOwner::Tasks => self.pick_list_colour(picked),
            DialogOwner::Calendar | DialogOwner::Notes | DialogOwner::None => {}
        }
    }

    fn dismiss_colours(&mut self) {
        match self.colouring() {
            DialogOwner::Bookmarks => self.close_collection_colour(),
            DialogOwner::Chats => self.close_colours(DialogOwner::Chats),
            DialogOwner::Drive => self.close_drive_colour(),
            DialogOwner::Tasks => self.close_list_colour(),
            DialogOwner::Calendar | DialogOwner::Notes | DialogOwner::None => {}
        }
    }
}

fn clear_confirm(dialog: &DialogBridge<'_>) {
    dialog.set_confirm_owner(DialogOwner::None);
    dialog.set_confirm_title("".into());
    dialog.set_confirm_body("".into());
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<DialogBridge>();
    let shared = Rc::clone(controller);
    bridge.on_confirm(move || shared.borrow_mut().confirm_asked());
    let shared = Rc::clone(controller);
    bridge.on_cancel_confirm(move || shared.borrow_mut().cancel_asked());
    let shared = Rc::clone(controller);
    bridge.on_pick_colour(move |key| shared.borrow_mut().pick_colour(key.into()));
    let shared = Rc::clone(controller);
    bridge.on_close_colour(move || shared.borrow_mut().dismiss_colours());
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use slint::{Model, SharedString};

    use super::super::lock_tests::headless_window;
    use super::*;
    use crate::{BookmarksBridge, ChatsBridge, DriveBridge, NotesBridge, TasksBridge};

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

    #[test]
    fn the_answer_goes_to_the_screen_that_asked() {
        let (_screen, ui) = headless_window();
        let _controller = demo(&ui);
        let dialog = ui.global::<DialogBridge>();
        let gone = || SharedString::from("gone");
        let questions: [(DialogOwner, &dyn Fn()); 6] = [
            (DialogOwner::Bookmarks, &|| {
                ui.global::<BookmarksBridge>().invoke_ask_purge(gone())
            }),
            (DialogOwner::Calendar, &|| {
                ui.global::<CalendarBridge>().invoke_ask_purge(gone())
            }),
            (DialogOwner::Chats, &|| {
                ui.global::<ChatsBridge>().invoke_ask_purge(gone())
            }),
            (DialogOwner::Drive, &|| {
                ui.global::<DriveBridge>().invoke_ask_purge(gone())
            }),
            (DialogOwner::Notes, &|| {
                ui.global::<NotesBridge>().invoke_purge(gone())
            }),
            (DialogOwner::Tasks, &|| {
                ui.global::<TasksBridge>().invoke_ask_purge(gone())
            }),
        ];

        // A screen only takes down its own question, so one left standing means
        // the answer went somewhere else.
        for (owner, ask) in questions {
            ask();
            assert_eq!(dialog.get_confirm_owner(), owner);
            dialog.invoke_cancel_confirm();
            assert_eq!(dialog.get_confirm_owner(), DialogOwner::None, "{owner:?}");

            ask();
            dialog.invoke_confirm();
            assert_eq!(dialog.get_confirm_owner(), DialogOwner::None, "{owner:?}");
        }
    }

    #[test]
    fn a_screen_does_not_take_down_another_screens_question() {
        let (_screen, ui) = headless_window();
        let controller = demo(&ui);
        let dialog = ui.global::<DialogBridge>();

        ui.global::<NotesBridge>().invoke_purge("gone".into());
        controller.borrow().close_confirm(DialogOwner::Tasks);

        assert_eq!(dialog.get_confirm_owner(), DialogOwner::Notes);
    }

    #[test]
    fn the_colour_goes_to_the_screen_that_opened_the_swatches() {
        let (_screen, ui) = headless_window();
        let _controller = demo(&ui);
        let dialog = ui.global::<DialogBridge>();
        let bookmarks = ui.global::<BookmarksBridge>();
        let chats = ui.global::<ChatsBridge>();
        let drive = ui.global::<DriveBridge>();
        let tasks = ui.global::<TasksBridge>();

        // Chooses "Change colour" from the menu of the first row that offers it.
        let open = |owner: DialogOwner| {
            let ids: Vec<SharedString> = match owner {
                DialogOwner::Bookmarks => {
                    bookmarks.get_collections().iter().map(|r| r.id).collect()
                }
                DialogOwner::Chats => chats.get_collections().iter().map(|r| r.id).collect(),
                DialogOwner::Drive => drive.get_folders().iter().map(|r| r.id).collect(),
                _ => tasks.get_lists().iter().map(|r| r.id).collect(),
            };
            let (id, row) = ids
                .into_iter()
                .find_map(|id| {
                    let menu = match owner {
                        DialogOwner::Bookmarks => bookmarks.invoke_collection_menu(id.clone()),
                        DialogOwner::Chats => chats.invoke_collection_menu(id.clone()),
                        DialogOwner::Drive => drive.invoke_folder_menu(id.clone()),
                        _ => tasks.invoke_list_menu(id.clone()),
                    };
                    let row = menu.iter().position(|item| item.label == "Change colour")?;
                    Some((id, row as i32))
                })
                .unwrap_or_else(|| panic!("nothing to colour in {owner:?}"));
            match owner {
                DialogOwner::Bookmarks => bookmarks.invoke_collection_menu_chosen(id, row),
                DialogOwner::Chats => chats.invoke_collection_menu_chosen(id, row),
                DialogOwner::Drive => drive.invoke_folder_menu_chosen(id, row),
                _ => tasks.invoke_list_menu_chosen(id, row),
            }
        };

        for owner in [
            DialogOwner::Bookmarks,
            DialogOwner::Chats,
            DialogOwner::Drive,
            DialogOwner::Tasks,
        ] {
            open(owner);
            assert_eq!(dialog.get_colour_owner(), owner);
            assert!(dialog.get_palette().row_count() > 0);
            dialog.invoke_close_colour();
            assert_eq!(dialog.get_colour_owner(), DialogOwner::None, "{owner:?}");

            open(owner);
            dialog.invoke_pick_colour("#f7768e".into());
            assert_eq!(dialog.get_colour_owner(), DialogOwner::None, "{owner:?}");
        }
    }
}
