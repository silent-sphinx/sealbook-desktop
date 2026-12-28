//! Merging threads: the dialog that settles which one is kept and who is who,
//! and taking a conversation back out.

use std::rc::Rc;

use sealbook_core::CoreChatConversation;
use sealbook_vault::chats::{self, SamePerson};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::super::{report, toast, Controller, Shared};
use crate::chats::model::{self, MergePerson};
use crate::display::counted;
use crate::{AppWindow, ChatMergePerson, ChatSourceRow, ChatsBridge, Choice, NoticeTone};

pub(super) struct Merging {
    /// The threads being merged, as they were picked.
    ids: Vec<String>,
    kept: String,
    people: Vec<MergePerson>,
}

/// What Details lists under a merged thread, the kept conversation first.
pub(super) fn source_rows(sources: &[CoreChatConversation]) -> Vec<ChatSourceRow> {
    sources
        .iter()
        .enumerate()
        .map(|(at, source)| ChatSourceRow {
            id: source.id.as_str().into(),
            title: model::visible(&source.title).into(),
            detail: format!(
                "{} \u{b7} {}",
                model::app_of(source),
                counted(source.message_count as usize, "message")
            )
            .into(),
            kept: at == 0,
        })
        .collect()
}

fn choice(chat: &CoreChatConversation) -> Choice {
    Choice {
        key: chat.id.as_str().into(),
        label: model::visible(&chat.title).into(),
        detail: model::app_of(chat).into(),
        ..Default::default()
    }
}

/// The threads the open one can be merged with, by title.
pub(super) fn other_choices(
    threads: &[&CoreChatConversation],
    open: &CoreChatConversation,
) -> Vec<Choice> {
    let mut others: Vec<&&CoreChatConversation> =
        threads.iter().filter(|chat| chat.id != open.id).collect();
    others.sort_by_cached_key(|chat| (chat.title.to_lowercase(), chat.id.clone()));
    others.into_iter().map(|chat| choice(chat)).collect()
}

impl Controller {
    pub(super) fn merge_picked_chats(&mut self) {
        let ids = self.picked_chats();
        self.open_chat_merge(ids);
    }

    fn open_chat_merge(&mut self, ids: Vec<String>) {
        let threads: Vec<&CoreChatConversation> =
            ids.iter().filter_map(|id| self.chat(id)).collect();
        // The one still in use is the likeliest to keep.
        let Some(kept) = threads.iter().max_by(|a, b| a.last_at.cmp(&b.last_at)) else {
            return;
        };
        if threads.len() < 2 {
            return;
        }
        let merging = Merging {
            kept: kept.id.clone(),
            people: model::merge_people(kept, &threads),
            ids,
        };
        self.chats_state.merging = Some(merging);
        self.show_chat_merge();
    }

    fn set_merge_kept(&mut self, kept: String) {
        let Some(merging) = &self.chats_state.merging else {
            return;
        };
        let threads: Vec<&CoreChatConversation> =
            merging.ids.iter().filter_map(|id| self.chat(id)).collect();
        let Some(chat) = threads.iter().find(|chat| chat.id == kept) else {
            return;
        };
        let people = model::merge_people(chat, &threads);
        if let Some(merging) = &mut self.chats_state.merging {
            merging.kept = kept;
            merging.people = people;
        }
        self.show_chat_merge();
    }

    /// `same_as` is one of the kept thread's people, or empty for someone else.
    fn set_merge_person(&mut self, index: i32, same_as: String) {
        let person = self
            .chats_state
            .merging
            .as_mut()
            .zip(usize::try_from(index).ok())
            .and_then(|(merging, at)| merging.people.get_mut(at));
        if let Some(person) = person {
            person.same_as = (!same_as.is_empty()).then_some(same_as);
        }
        self.show_chat_merge();
    }

    fn close_chat_merge(&mut self) {
        self.chats_state.merging = None;
        self.show_chat_merge();
    }

    fn run_chat_merge(&mut self) {
        let Some(merging) = self.chats_state.merging.take() else {
            return;
        };
        self.show_chat_merge();
        let kept = merging.kept;
        let others: Vec<String> = merging.ids.into_iter().filter(|id| *id != kept).collect();
        let same: Vec<SamePerson> = merging
            .people
            .into_iter()
            .filter_map(|person| {
                Some(SamePerson {
                    thread: person.thread,
                    person: person.id,
                    kept: person.same_as?,
                })
            })
            .collect();
        self.chats_state.selection.clear();
        self.show_chat_selection();
        let into = kept.clone();
        let ui = self.ui.clone();
        self.write(
            "merge conversations",
            move |ctx| chats::merge(&ctx.editor, ctx.model, &into, &others, &same),
            move |error| match error {
                None => toast(&ui, "Merged", NoticeTone::Success),
                Some(error) => report(&ui, "merge them")(Some(error)),
            },
        );
        self.open_chat(&kept);
    }

    fn unmerge_chat(&mut self, id: String) {
        self.write(
            "unmerge a conversation",
            move |ctx| {
                Ok(chats::unmerge(&ctx.editor, ctx.model, &id)?
                    .into_iter()
                    .collect())
            },
            report(&self.ui, "unmerge it"),
        );
    }

    fn show_chat_merge(&self) {
        let Some(merging) = &self.chats_state.merging else {
            self.with_chats(|bridge| bridge.set_merge_open(false));
            return;
        };
        let threads: Vec<Choice> = merging
            .ids
            .iter()
            .filter_map(|id| self.chat(id))
            .map(|chat| Choice {
                current: chat.id == merging.kept,
                ..choice(chat)
            })
            .collect();
        let known = self
            .chat(&merging.kept)
            .map_or(&[][..], |chat| chat.participants.as_slice());
        let people: Vec<ChatMergePerson> = merging
            .people
            .iter()
            .map(|person| {
                let mut same_as = SharedString::from("Someone else");
                let choices: Vec<Choice> = std::iter::once((String::new(), same_as.to_string()))
                    .chain(
                        known
                            .iter()
                            .map(|each| (each.id.clone(), model::visible(each.shown_name()))),
                    )
                    .map(|(key, label)| {
                        let current = person.same_as.as_deref().unwrap_or_default() == key;
                        if current {
                            same_as = label.as_str().into();
                        }
                        Choice {
                            key: key.into(),
                            label: label.into(),
                            current,
                            ..Default::default()
                        }
                    })
                    .collect();
                ChatMergePerson {
                    name: person.name.as_str().into(),
                    from: person.from.as_str().into(),
                    same_as,
                    choices: ModelRc::new(VecModel::from(choices)),
                }
            })
            .collect();
        self.with_chats(|bridge| {
            bridge.set_merge_threads(ModelRc::new(VecModel::from(threads)));
            bridge.set_merge_people(ModelRc::new(VecModel::from(people)));
            bridge.set_merge_open(true);
        });
    }

    /// Takes the names a merge shows off the screen, for a lock.
    pub(super) fn clear_merge_bridge(&self) {
        self.with_chats(|bridge| {
            bridge.set_merge_open(false);
            bridge.set_merge_threads(ModelRc::default());
            bridge.set_merge_people(ModelRc::default());
            bridge.set_merge_choices(ModelRc::default());
            bridge.set_merged(ModelRc::default());
        });
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<ChatsBridge>();

    macro_rules! on {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }

    on!(on_bulk_merge, |c| c.merge_picked_chats());
    on!(on_merge_with, |c, id| {
        let ids: Vec<String> = c.open_chat_id().into_iter().chain([id.into()]).collect();
        c.open_chat_merge(ids);
    });
    on!(on_set_merge_kept, |c, id| c.set_merge_kept(id.into()));
    on!(on_set_merge_person, |c, index, id| c
        .set_merge_person(index, id.into()));
    on!(on_close_merge, |c| c.close_chat_merge());
    on!(on_run_merge, |c| c.run_chat_merge());
    on!(on_unmerge, |c, id| c.unmerge_chat(id.into()));
}

#[cfg(test)]
mod tests {
    use slint::{ComponentHandle, Model};

    use super::super::super::lock_tests::headless_window;
    use super::super::super::*;
    use crate::ChatsBridge;

    fn kept(ui: &AppWindow) -> Vec<SharedString> {
        ui.global::<ChatsBridge>()
            .get_merge_threads()
            .iter()
            .filter(|each| each.current)
            .map(|each| each.key)
            .collect()
    }

    #[test]
    fn a_merge_asks_which_thread_to_keep_and_can_be_cancelled() {
        let (_screen, ui) = headless_window();
        let mut controller = Controller::new(
            &ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.show_chat_list();
        controller.select_all_chats();
        controller.merge_picked_chats();

        let bridge = ui.global::<ChatsBridge>();
        assert!(bridge.get_merge_open());
        assert_eq!(bridge.get_merge_threads().row_count(), 2);
        assert!(bridge.get_merge_people().row_count() > 0);

        let first = kept(&ui);
        let other = bridge
            .get_merge_threads()
            .iter()
            .find(|each| !each.current)
            .expect("the other thread")
            .key;
        controller.set_merge_kept(other.to_string());
        assert_eq!((first.len(), kept(&ui)), (1, vec![other]));

        controller.close_chat_merge();
        assert!(!bridge.get_merge_open());
    }
}
