//! Keeping open forms across a lock or a quit, and offering them back.

use sealbook_vault::VaultHandle;

use super::{toast, with_controller, Controller, Source};
use crate::app::drafts::{ContactDraft, Drafts};
use crate::contacts::edit::Editing as ContactForm;
use crate::{NoticeTone, Route};

impl Controller {
    /// The forms that hold something typed and not saved.
    pub(super) fn unsaved_drafts(&self) -> Drafts {
        let contact = self.editing.as_ref().filter(|editing| {
            if editing.is_new {
                let blank = ContactForm::create(&editing.id, &editing.draft.address_book_id);
                editing.draft != blank.draft
            } else {
                self.card(&editing.id)
                    .is_some_and(|card| card.draft() != editing.draft)
            }
        });
        Drafts {
            contact: contact.map(ContactDraft::of),
            task: self.unsaved_task_form(),
            event: self.unsaved_event_form(),
            bookmark: self.unsaved_bookmark_form(),
        }
    }

    /// Hands the vault the open forms to seal, ahead of a lock or a quit. It
    /// must be sent before them: the vault takes its commands in order.
    pub(crate) fn keep_drafts(&self) {
        let Some(vault) = &self.vault else { return };
        let drafts = self.unsaved_drafts();
        if !drafts.is_empty() {
            drop(vault.save_drafts(drafts.to_bytes()));
        }
    }

    /// Asks for what the last session kept, once per unlock.
    pub(super) fn recover_drafts(&mut self) {
        if self.drafts_checked || !matches!(self.source, Source::Live(_)) {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return;
        };
        self.drafts_checked = true;
        recover(vault);
    }

    pub(super) fn restore_drafts(&mut self, drafts: Drafts) {
        let mut route = None;
        let mut restored = 0;
        if let Some(kept) = drafts.contact {
            let exists = kept.is_new || self.card(&kept.id).is_some_and(|c| c.trashed_at.is_none());
            if exists && self.editing.is_none() {
                self.state.selected = (!kept.is_new).then(|| kept.id.clone());
                self.editing = Some(ContactForm::restore(&kept.id, kept.is_new, kept.draft));
                self.show_form_error("");
                self.refresh();
                route = Some(Route::Contacts);
                restored += 1;
            }
        }
        if let Some(kept) = drafts.task {
            if self.restore_task_form(kept) {
                route.get_or_insert(Route::Tasks);
                restored += 1;
            }
        }
        if let Some(kept) = drafts.event {
            if self.restore_event_form(kept) {
                route.get_or_insert(Route::Calendar);
                restored += 1;
            }
        }
        if let Some(kept) = drafts.bookmark {
            if self.restore_bookmark_form(kept) {
                route.get_or_insert(Route::Bookmarks);
                restored += 1;
            }
        }
        let Some(route) = route else { return };
        self.with_shell(|shell| shell.set_route(route));
        let what = if restored == 1 {
            "Restored a form you had not saved."
        } else {
            "Restored the forms you had not saved."
        };
        toast(&self.ui, what, NoticeTone::Info);
    }
}

fn recover(vault: VaultHandle) {
    let reply = vault.take_drafts();
    let _ = slint::spawn_local(async move {
        let Ok(Ok(Some(bytes))) = reply.await else {
            return;
        };
        let drafts = Drafts::from_bytes(&bytes);
        if !drafts.is_empty() {
            with_controller(|controller| controller.restore_drafts(drafts));
        }
    });
}
