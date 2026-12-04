//! Find and replace in the open note, and the jumps its outline makes.

use slint::ComponentHandle;

use super::{Controller, Shared};
use crate::notes::editor::ops::find::{hits, Match};
use crate::{AppWindow, NotesBridge};

/// The find bar while it is open.
#[derive(Default)]
pub(in crate::app::controller::notes) struct Find {
    query: String,
    /// Which match is the one on show.
    current: usize,
}

impl Controller {
    /// Opens the bar, or goes back to it. Only a note that can be changed has one.
    pub(crate) fn open_find(&mut self) {
        if self.note_state.open.is_none() || self.note_state.draft.is_none() {
            return;
        }
        self.note_state.find.get_or_insert_with(Find::default);
        self.with_notes(|bridge| {
            bridge.set_finding(true);
            bridge.set_find_request(bridge.get_find_request() + 1);
        });
        self.draw_open_note();
    }

    /// Forgets the search, as when the note is left.
    pub(in crate::app::controller::notes) fn end_find(&mut self) {
        self.note_state.find = None;
        self.with_notes(|bridge| {
            bridge.set_finding(false);
            bridge.set_find_holds_focus(false);
            bridge.set_find_status("".into());
        });
    }

    /// Closes the bar and puts the keyboard back in the note, on the match.
    fn close_find(&mut self) {
        self.end_find();
        if let Some(draft) = &mut self.note_state.draft {
            draft.editor.refocus();
        }
        self.draw_open_note();
    }

    /// The pointer or a key reached the note, so its inputs take the keyboard again.
    pub(super) fn release_find_focus(&mut self) {
        if self.note_state.find.is_some() {
            self.with_notes(|bridge| bridge.set_find_holds_focus(false));
        }
    }

    fn matches(&self) -> Vec<Match> {
        match (&self.note_state.find, &self.note_state.draft) {
            (Some(find), Some(draft)) => draft.editor.find(&find.query),
            _ => Vec::new(),
        }
    }

    /// The blocks to tint, for the next draw.
    pub(super) fn found_blocks(&self) -> std::collections::HashSet<u64> {
        self.matches().iter().map(|found| found.block).collect()
    }

    /// Selects the current match and scrolls to it, leaving the keyboard in the bar.
    fn show_match(&mut self) {
        let found = self.matches();
        let Some(find) = &mut self.note_state.find else {
            return;
        };
        let empty = find.query.is_empty();
        find.current = find.current.min(found.len().saturating_sub(1));
        let current = find.current;
        let status = match found.get(current) {
            Some(_) => format!("{} of {}", current + 1, found.len()),
            None if empty => String::new(),
            None => "No matches".to_string(),
        };
        self.with_notes(|bridge| bridge.set_find_status(status.into()));
        if let Some(&found) = found.get(current) {
            self.with_notes(|bridge| {
                bridge.set_find_holds_focus(true);
                bridge.set_reveal_at_top(false);
                bridge.set_reveal_wanted(true);
            });
            if let Some(draft) = &mut self.note_state.draft {
                draft.editor.select_match(found);
            }
        }
        self.edited();
    }

    fn find_query(&mut self, query: String) {
        let Some(find) = &mut self.note_state.find else {
            return;
        };
        find.query = query;
        find.current = 0;
        self.show_match();
    }

    fn find_step(&mut self, forward: bool) {
        let count = self.matches().len();
        let Some(find) = &mut self.note_state.find else {
            return;
        };
        if count > 0 {
            let step = if forward { 1 } else { count - 1 };
            find.current = (find.current + step) % count;
        }
        self.show_match();
    }

    fn find_replace(&mut self, with: String) {
        let found = self.matches();
        let (Some(find), Some(draft)) = (&mut self.note_state.find, &mut self.note_state.draft)
        else {
            return;
        };
        let Some(&each) = found.get(find.current) else {
            return;
        };
        let replaced = draft.editor.replace(each, &with);
        // On past what was just put in, which may itself hold the query.
        find.current += if replaced {
            hits(&with, &find.query).len()
        } else {
            1
        };
        let left = draft.editor.find(&find.query).len();
        if find.current >= left {
            find.current = 0;
        }
        self.show_match();
        if !replaced {
            self.with_notes(|bridge| bridge.set_find_status("Formatted, skipped".into()));
        }
    }

    fn find_replace_all(&mut self, with: String) {
        let (Some(find), Some(draft)) = (&self.note_state.find, &mut self.note_state.draft) else {
            return;
        };
        let matches = draft.editor.find(&find.query);
        let skipped = matches.iter().filter(|found| !found.whole).count();
        let count = draft.editor.replace_all(&find.query, &with);
        let status = match (count, skipped) {
            (0, 0) => "No matches".to_string(),
            (count, 0) => format!("Replaced {count}"),
            (count, skipped) => format!("Replaced {count}, skipped {skipped}"),
        };
        self.edited();
        self.with_notes(|bridge| bridge.set_find_status(status.into()));
    }

    /// Goes to a heading the outline listed.
    fn open_heading(&mut self, id: i32) {
        self.release_find_focus();
        self.with_notes(|bridge| {
            bridge.set_reveal_at_top(true);
            bridge.set_reveal_wanted(true);
        });
        self.change_note(|editor| editor.focus_block(id as u64, Some(0)));
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<NotesBridge>();
    macro_rules! on {
        ($register:ident, |$c:ident $(, $arg:ident)*| $body:expr) => {{
            let shared = std::rc::Rc::clone(controller);
            bridge.$register(move |$($arg),*| {
                let mut $c = shared.borrow_mut();
                $body
            });
        }};
    }
    on!(on_open_find, |c| c.open_find());
    on!(on_find_query, |c, query| c.find_query(query.into()));
    on!(on_find_step, |c, forward| c.find_step(forward));
    on!(on_find_replace, |c, with| c.find_replace(with.into()));
    on!(on_find_replace_all, |c, with| c
        .find_replace_all(with.into()));
    on!(on_find_close, |c| c.close_find());
    on!(on_open_heading, |c, id| c.open_heading(id));
}
