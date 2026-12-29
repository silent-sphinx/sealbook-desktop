//! Ticking messages of the open thread, copying them and deleting them for good.

use std::collections::HashSet;

use super::*;

#[derive(Clone, Copy)]
enum MessageAction {
    Copy,
    Select,
    Unselect,
    Delete,
}

/// Whether `now` ends in the same parts as `held`, whatever was deleted from
/// them since they were read.
pub(super) fn same_parts(now: &[String], held: &[String]) -> bool {
    fn ids(readings: &[String]) -> Vec<&str> {
        readings
            .iter()
            .filter_map(|reading| reading.split('/').next())
            .collect()
    }
    ids(now).ends_with(&ids(held))
}

impl Controller {
    /// Reads the parts on screen again, leaving the view where it is.
    pub(super) fn reread_parts(&mut self, view: ChatThread) {
        let Some(thread) = &mut self.chats_state.thread else {
            return;
        };
        let held = view.parts.len().saturating_sub(thread.parts.len());
        let wanted = view.parts[held..].to_vec();
        let readings: Vec<String> = wanted.iter().map(reading).collect();
        thread.view = Some(view.clone());
        if thread.rereading.as_ref() == Some(&readings) {
            return;
        }
        let Some(vault) = self.vault.clone() else {
            return;
        };
        thread.rereading = Some(readings);
        let request = next(&THREAD);
        let _ = slint::spawn_local(async move {
            let (parts, messages, error) = read_parts(&vault, &view, wanted).await;
            with_controller(|controller| {
                if !latest(&THREAD, request) {
                    return;
                }
                let Some(thread) = &mut controller.chats_state.thread else {
                    return;
                };
                thread.rereading = None;
                match error {
                    Some(error) => {
                        thread.error = error;
                        controller.show_chat_thread();
                    }
                    None => {
                        let messages = view.order(messages);
                        controller.replace_messages(parts, messages);
                    }
                }
            });
        });
    }

    /// Puts what is left of the thread's messages on screen around what was.
    fn replace_messages(&mut self, parts: Vec<String>, messages: Vec<CoreChatMessage>) {
        let Some(thread) = &mut self.chats_state.thread else {
            return;
        };
        let left: HashSet<u64> = messages.iter().map(|message| message.seq).collect();
        let len = thread.messages.len();
        let before = |end: usize| {
            thread.messages[..end.min(len)]
                .iter()
                .filter(|message| left.contains(&message.seq))
                .count()
        };
        thread.window = model::window_left(
            messages.len(),
            before(thread.window.start)..before(thread.window.end),
        );
        thread.messages = messages;
        thread.parts = parts;
        thread.error.clear();
        let seqs = thread.seqs();
        thread.selection.keep(&seqs);
        self.show_chat_thread();
    }

    fn pick_message(&mut self, seq: String, shift: bool) {
        if let Some(thread) = &mut self.chats_state.thread {
            let seqs = thread.seqs();
            thread.selection.press(&seqs, None, &seq, shift);
        }
        self.show_message_selection();
    }

    fn select_all_messages(&mut self) {
        if let Some(thread) = &mut self.chats_state.thread {
            let seqs = thread.seqs();
            thread.selection.toggle_all(&seqs);
        }
        self.show_message_selection();
    }

    fn clear_message_selection(&mut self) {
        if let Some(thread) = &mut self.chats_state.thread {
            thread.selection.clear();
        }
        self.show_message_selection();
    }

    fn show_message_selection(&self) {
        let Some(thread) = &self.chats_state.thread else {
            return;
        };
        let picked = &thread.selection.picked;
        self.chats.show_picked_messages(picked);
        self.with_chats(|bridge| bridge.set_picked_messages(picked.len() as i32));
    }

    fn message_is_picked(&self, seq: &str) -> bool {
        self.chats_state
            .thread
            .as_ref()
            .is_some_and(|thread| thread.selection.picked.contains(seq))
    }

    fn message_actions(&self, seq: &str) -> Vec<(MessageAction, &'static str)> {
        let Some(thread) = &self.chats_state.thread else {
            return Vec::new();
        };
        let picked = self.message_is_picked(seq);
        let several = picked && thread.selection.picked.len() > 1;
        // A file alone has no text to copy.
        let has_text = thread
            .messages
            .iter()
            .any(|message| message.seq.to_string() == seq && !message.text.is_empty());
        let (copy, delete) = if several {
            ("Copy selected", "Delete selected\u{2026}")
        } else {
            ("Copy", "Delete\u{2026}")
        };
        let select = if picked {
            (MessageAction::Unselect, "Unselect")
        } else {
            (MessageAction::Select, "Select")
        };
        (several || has_text)
            .then_some((MessageAction::Copy, copy))
            .into_iter()
            .chain([select, (MessageAction::Delete, delete)])
            .collect()
    }

    fn copy_picked_messages(&self) {
        if let Some(thread) = &self.chats_state.thread {
            self.copy_messages(&thread.selection.picked);
        }
    }

    /// One message is copied as its text alone, and several with when each was
    /// sent and who by.
    fn copy_messages(&self, seqs: &HashSet<String>) {
        let Some(thread) = &self.chats_state.thread else {
            return;
        };
        let Some(chat) = self.chat(&thread.id) else {
            return;
        };
        let going: Vec<&CoreChatMessage> = thread
            .messages
            .iter()
            .filter(|message| seqs.contains(&message.seq.to_string()))
            .collect();
        let text = match going.as_slice() {
            [only] => model::visible(&only.text),
            several => {
                let files = self.virtual_drive.files_of(&thread.id);
                model::copied(several, chat, files.unwrap_or(&Default::default()))
            }
        };
        if text.is_empty() {
            return;
        }
        self.with_chats(|bridge| {
            bridge.set_copy_text(text.into());
            bridge.set_copy_request(bridge.get_copy_request() + 1);
        });
        let done = match going.len() {
            1 => "Message copied".to_string(),
            count => format!("{} copied", counted(count, "message")),
        };
        toast(&self.ui, &done, NoticeTone::Success);
    }

    fn message_menu_chosen(&mut self, seq: String, index: i32) {
        let actions = self.message_actions(&seq);
        match usize::try_from(index).ok().and_then(|at| actions.get(at)) {
            Some((MessageAction::Copy, _)) if self.message_is_picked(&seq) => {
                self.copy_picked_messages()
            }
            Some((MessageAction::Copy, _)) => self.copy_messages(&HashSet::from([seq])),
            Some((MessageAction::Select | MessageAction::Unselect, _)) => {
                self.pick_message(seq, false)
            }
            Some((MessageAction::Delete, _)) if self.message_is_picked(&seq) => {
                self.ask_delete_picked_messages()
            }
            Some((MessageAction::Delete, _)) => self.ask_delete_messages(vec![seq]),
            None => {}
        }
    }

    fn ask_delete_picked_messages(&mut self) {
        if let Some(thread) = &self.chats_state.thread {
            let picked = thread.selection.ordered(&thread.seqs());
            self.ask_delete_messages(picked);
        }
    }

    fn ask_delete_messages(&mut self, seqs: Vec<String>) {
        let Some(thread) = &self.chats_state.thread else {
            return;
        };
        if self.chats_state.deleting {
            toast(
                &self.ui,
                "Messages are still being deleted.",
                NoticeTone::Info,
            );
            return;
        }
        let going: Vec<&CoreChatMessage> = thread
            .messages
            .iter()
            .filter(|message| seqs.contains(&message.seq.to_string()))
            .collect();
        if going.is_empty() {
            return;
        }
        let files: usize = going.iter().map(|message| message.media.len()).sum();
        let title = match going.len() {
            1 => "Delete this message?".to_string(),
            count => format!("Delete {}?", counted(count, "message")),
        };
        let what = match (going.len(), files) {
            (1, 0) => "It is".to_string(),
            (_, 0) => "They are".to_string(),
            (1, files) => format!("It and its {} are", counted(files, "attachment")),
            (_, files) => format!("They and their {} are", counted(files, "attachment")),
        };
        let body = format!("{what} deleted from all your devices at once, not moved to the trash. This cannot be undone.");
        let pending = Pending::Messages(
            thread.id.clone(),
            going.iter().map(|message| message.seq).collect(),
        );
        self.chats_state.pending = Some(pending);
        self.ask_chats(&title, &body, "Delete", true);
    }

    pub(super) fn delete_messages(&mut self, id: String, seqs: Vec<u64>) {
        let Some(vault) = self.vault.clone() else {
            report(&self.ui, "delete them")(Some(
                "This is demo data, so it can't be changed.".into(),
            ));
            return;
        };
        // One of the files being deleted may be playing.
        self.stop_media();
        self.chats_state.deleting = true;
        self.show_chat_thread();
        let count = seqs.len();
        let going: HashSet<u64> = seqs.into_iter().collect();
        let _ = slint::spawn_local(async move {
            let result = vault.chat_delete_messages(id.clone(), going.clone()).await;
            with_controller(|controller| {
                // A lock forgets it, and cuts it short.
                if !std::mem::take(&mut controller.chats_state.deleting) {
                    return;
                }
                let result = match result {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(_) => Err("The vault is not running.".into()),
                };
                match result {
                    Ok(cleared) => {
                        controller.forget_messages(&id, &going);
                        let done = format!("Deleted {}.", counted(count, "message"));
                        let message = if cleared {
                            done
                        } else {
                            format!(
                                "{done} Their stored files will be removed from the server later."
                            )
                        };
                        toast(&controller.ui, &message, NoticeTone::Success);
                    }
                    Err(error) => report(&controller.ui, "delete them")(Some(error)),
                }
                controller.show_chat_list();
                controller.show_chat_thread();
            });
        });
    }

    /// Takes deleted messages out of what searches found and out of the
    /// selection.
    fn forget_messages(&mut self, id: &str, gone: &HashSet<u64>) {
        let state = &mut self.chats_state;
        state
            .found
            .retain(|hit| hit.conversation_id != id || !gone.contains(&hit.seq));
        let Some(thread) = state.thread.as_mut().filter(|thread| thread.id == id) else {
            return;
        };
        thread
            .selection
            .picked
            .retain(|seq| !seq.parse().is_ok_and(|seq| gone.contains(&seq)));
        let find = &mut state.find;
        let (matches, parts) = std::mem::take(&mut find.matches)
            .into_iter()
            .zip(std::mem::take(&mut find.parts))
            .filter(|(seq, _)| !gone.contains(seq))
            .unzip();
        (find.matches, find.parts) = (matches, parts);
        find.at = find.at.min(find.matches.len().saturating_sub(1));
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<ChatsBridge>();

    define_on!(bridge, controller);

    on!(on_pick_message, |c, seq, shift| c
        .pick_message(seq.into(), shift));
    on!(on_select_all_messages, |c| c.select_all_messages());
    on!(on_clear_message_selection, |c| c.clear_message_selection());
    on!(on_ask_delete_messages, |c| c.ask_delete_picked_messages());
    on!(on_copy_messages, |c| c.copy_picked_messages());
    on!(on_message_menu, |c, seq| {
        let items: Vec<MenuItem> = c
            .message_actions(&seq)
            .into_iter()
            .map(|(action, label)| MenuItem {
                label: label.into(),
                danger: matches!(action, MessageAction::Delete),
                ..Default::default()
            })
            .collect();
        ModelRc::new(VecModel::from(items))
    });
    on!(on_message_menu_chosen, |c, seq, index| c
        .message_menu_chosen(seq.into(), index));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::Model;

    use super::super::super::lock_tests::{draw, headless_window};
    use super::super::super::*;
    use super::super::{reading, Pending};
    use super::*;

    fn reading_demo_chat(ui: &AppWindow, count: u64) -> Controller {
        let mut controller = Controller::new(
            ui,
            Source::Demo(Box::new(crate::demo::data())),
            None,
            None,
            ViewState::default(),
            false,
        );
        controller.show_chat_list();
        controller.open_chat("demo-chat");
        controller.show_long_demo_chat(count);
        controller
    }

    fn picked(controller: &Controller) -> Vec<String> {
        let thread = controller.chats_state.thread.as_ref().unwrap();
        thread.selection.ordered(&thread.seqs())
    }

    #[test]
    fn messages_are_ticked_one_by_one_in_runs_and_all_at_once() {
        let (_screen, ui) = headless_window();
        let mut controller = reading_demo_chat(&ui, 300);
        let bridge = ui.global::<ChatsBridge>();
        let shown = || -> Vec<String> {
            let rows = bridge.get_messages();
            let ticked = rows.iter().filter(|row| row.picked);
            ticked.map(|row| row.key.to_string()).collect()
        };

        controller.pick_message("250".into(), false);
        controller.pick_message("252".into(), true);
        assert_eq!(picked(&controller), ["250", "251", "252"]);
        assert_eq!(shown(), ["250", "251", "252"]);
        assert_eq!(bridge.get_picked_messages(), 3);
        controller.pick_message("251".into(), false);
        controller.show_chat_thread();
        assert_eq!(shown(), ["250", "252"]);

        controller.select_all_messages();
        assert_eq!(bridge.get_picked_messages(), bridge.get_read_messages());
        controller.clear_message_selection();
        assert_eq!((shown().len(), bridge.get_picked_messages()), (0, 0));

        controller.pick_message("250".into(), false);
        controller.open_chat("demo-chat");
        assert!(picked(&controller).is_empty());
    }

    fn choose(controller: &mut Controller, seq: &str, label: &str) {
        let actions = controller.message_actions(seq);
        let at = actions.iter().position(|(_, each)| *each == label);
        let at = at.unwrap_or_else(|| panic!("no {label:?} for {seq}"));
        controller.message_menu_chosen(seq.into(), at as i32);
    }

    #[test]
    fn the_menu_copies_its_message_or_the_selection_it_is_in() {
        let (_screen, ui) = headless_window();
        let mut controller = reading_demo_chat(&ui, 10);
        let bridge = ui.global::<ChatsBridge>();
        let copied = || (bridge.get_copy_request(), bridge.get_copy_text());

        choose(&mut controller, "1", "Copy");
        assert_eq!(copied(), (1, "Yes. I can bring the maps.".into()));
        controller.pick_message("1".into(), false);
        controller.pick_message("0".into(), false);
        choose(&mut controller, "1", "Copy selected");
        let (count, text) = copied();
        assert_eq!((count, text.lines().count()), (2, 2));
        assert!(text.ends_with(": Yes. I can bring the maps."), "{text}");

        let thread = controller.chats_state.thread.as_mut().unwrap();
        thread.messages[5].text.clear();
        let labels: Vec<_> = controller.message_actions("5");
        assert_eq!(labels.len(), 2, "there is no text to copy");
        controller.chats_locked();
        assert_eq!(bridge.get_copy_text(), "");
    }

    #[test]
    fn copied_messages_reach_the_clipboard_a_line_each() {
        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.global::<crate::AuthBridge>()
            .set_step(crate::AuthStep::Main);
        ui.global::<crate::ShellBridge>().set_route(Route::Chats);
        let mut controller = reading_demo_chat(&ui, 10);
        draw(&screen);

        controller.pick_message("0".into(), false);
        controller.pick_message("1".into(), false);
        controller.copy_picked_messages();
        lock_tests::advance_time(std::time::Duration::from_millis(50));
        draw(&screen);
        let copied = lock_tests::CLIPBOARD.with_borrow(Clone::clone);
        let copied = copied.expect("something on the clipboard");
        assert_eq!(copied.lines().count(), 2, "{copied}");
        assert_eq!(copied, ui.global::<ChatsBridge>().get_copy_text().as_str());
    }

    #[test]
    fn the_menu_deletes_its_message_or_the_selection_it_is_in() {
        let (_screen, ui) = headless_window();
        let mut controller = reading_demo_chat(&ui, 10);
        let asked = |controller: &mut Controller, seq: &str| {
            let several = controller.message_is_picked(seq);
            let label = if several {
                "Delete selected\u{2026}"
            } else {
                "Delete\u{2026}"
            };
            choose(controller, seq, label);
            match controller.chats_state.pending.take() {
                Some(Pending::Messages(id, seqs)) if id == "demo-chat" => seqs,
                other => panic!("expected messages to delete, got {other:?}"),
            }
        };
        controller.pick_message("5".into(), false);
        controller.pick_message("3".into(), false);
        assert_eq!(asked(&mut controller, "8"), [8]);
        assert_eq!(asked(&mut controller, "5"), [3, 5]);

        choose(&mut controller, "5", "Unselect");
        assert_eq!(picked(&controller), ["3"]);
    }

    #[test]
    fn what_is_left_after_a_deletion_stays_where_it_was() {
        let (_screen, ui) = headless_window();
        let mut controller = reading_demo_chat(&ui, 400);
        controller.earlier_messages();
        controller.pick_message("160".into(), false);
        controller.pick_message("170".into(), false);
        let left = |controller: &Controller, gone: &[u64]| {
            let thread = controller.chats_state.thread.as_ref().unwrap();
            assert_eq!(thread.window.len(), crate::chats::model::WINDOW);
            let mut messages = thread.messages.clone();
            messages.retain(|message| !gone.contains(&message.seq));
            messages
        };

        let messages = left(&controller, &[10, 160]);
        controller.replace_messages(vec!["p/new".into()], messages);
        let thread = controller.chats_state.thread.as_ref().unwrap();
        assert_eq!(thread.messages[thread.window.start].seq, 150);
        assert_eq!(thread.messages[thread.window.end - 1].seq, 349);
        assert_eq!(thread.parts, ["p/new"]);
        assert_eq!(picked(&controller), ["170"]);
    }

    #[test]
    fn a_part_is_the_same_one_after_messages_are_deleted_from_it() {
        let part = |transcript: &str| {
            let raw = serde_json::json!({
                "@type": "ChatPart",
                "conversationId": "c",
                "transcript": {"id": transcript, "adk": "k", "contentHash": "h",
                    "byteSize": 1, "chunkSize": 1, "chunkCount": 1, "filename": "t",
                    "mimeType": "application/json"},
            });
            reading(&sealbook_core::chat_part_parse("p", &raw.to_string()))
        };
        assert_ne!(part("old"), part("new"));
        assert!(same_parts(&["o/1".into(), part("new")], &[part("old")]));
        assert!(!same_parts(
            &[part("new"), "later/1".into()],
            &[part("old")]
        ));
    }

    #[test]
    fn deleted_messages_leave_the_search_results() {
        let (_screen, ui) = headless_window();
        let mut controller = reading_demo_chat(&ui, 10);
        controller.chats_state.find.matches = vec![7, 5, 2];
        controller.chats_state.find.parts = vec!["b".into(), "b".into(), "a".into()];
        controller.chats_state.find.at = 2;
        controller.forget_messages("demo-chat", &HashSet::from([7, 2]));
        let find = &controller.chats_state.find;
        assert_eq!((find.matches.as_slice(), find.at), (&[5][..], 0));
        assert_eq!(find.parts, ["b"]);
    }

    /// The text, quote and link of a message take presses of their own.
    #[test]
    fn a_right_click_anywhere_on_a_message_opens_its_menu() {
        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.global::<crate::AuthBridge>()
            .set_step(crate::AuthStep::Main);
        ui.global::<crate::ShellBridge>().set_route(Route::Chats);
        let _controller = reading_demo_chat(&ui, 40);
        let bridge = ui.global::<ChatsBridge>();
        let asked = Rc::new(RefCell::new(Vec::new()));
        bridge.on_message_menu({
            let asked = asked.clone();
            move |seq| {
                asked.borrow_mut().push(seq.to_string());
                ModelRc::default()
            }
        });
        let ticked = Rc::new(RefCell::new(0));
        bridge.on_pick_message({
            let ticked = ticked.clone();
            move |_, _| *ticked.borrow_mut() += 1
        });
        draw(&screen);
        lock_tests::advance_time(std::time::Duration::from_millis(100));
        draw(&screen);

        let press = |x: f32, y: f32, button: PointerEventButton| {
            let position = slint::LogicalPosition::new(x, y);
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                ui.window().dispatch_event(event);
            }
        };
        let opened = |x: f32| -> Vec<(u16, Vec<String>)> {
            (330..775)
                .step_by(5)
                .map(|y| {
                    asked.borrow_mut().clear();
                    press(x, f32::from(y), PointerEventButton::Right);
                    // A press outside closes the menu.
                    press(5.0, 5.0, PointerEventButton::Left);
                    (y, asked.borrow().clone())
                })
                .collect()
        };
        // Beside the bubbles nothing is in the way, so through them is the same.
        let beside = opened(660.0);
        assert_eq!(opened(900.0), beside);
        let on_a_message = beside.iter().find(|(_, asked)| asked.len() == 1);
        let y = f32::from(on_a_message.expect("a message on screen").0);

        press(900.0, y, PointerEventButton::Left);
        assert_eq!(*ticked.borrow(), 0, "nothing is being selected yet");

        // With one ticked, a press on any message ticks instead of selecting text.
        bridge.set_picked_messages(1);
        draw(&screen);
        for (count, x) in [(1, 660.0), (2, 900.0)] {
            press(x, y, PointerEventButton::Left);
            assert_eq!(*ticked.borrow(), count, "at {x}");
        }
    }
}
