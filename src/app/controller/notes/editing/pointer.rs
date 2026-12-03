//! Clicks, drops and the menus they open.

use super::*;

/// Clicks the window at a point.
pub(super) fn click_window(ui: &AppWindow, x: f32, y: f32) {
    let position = LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        ui.window().dispatch_event(event);
    }
}

/// A click on the editor's text: follows the link under it, or else does
/// `otherwise`. Only the drawn text knows where its links are, so the click is
/// replayed to it with the layer over it stood aside.
pub(super) fn unless_link(
    controller: &Shared,
    (x, y): (f32, f32),
    otherwise: impl FnOnce(&mut Controller) + 'static,
) {
    let controller = std::rc::Rc::downgrade(controller);
    // Deferred, as the click being replayed is still being delivered.
    slint::Timer::single_shot(Duration::ZERO, move || {
        let Some(controller) = controller.upgrade() else {
            return;
        };
        let ui = {
            let mut controller = controller.borrow_mut();
            controller.note_state.link_followed = false;
            controller.ui.upgrade()
        };
        let Some(ui) = ui else { return };
        let notes = ui.global::<NotesBridge>();
        notes.set_probing(true);
        // Not borrowed here: a link calls straight back into the controller.
        click_window(&ui, x, y);
        notes.set_probing(false);
        let mut controller = controller.borrow_mut();
        if !controller.note_state.link_followed {
            otherwise(&mut controller);
        }
    });
}

impl Controller {
    /// A click on a block's drawn text.
    pub(super) fn click_block(&mut self, id: i32, x: f32, y: f32) {
        self.release_find_focus();
        self.change_note(|editor| editor.focus_block(id as u64, None));
        self.click_again(x, y);
    }

    /// The menu for the selected cells, which a right click or a grip has just set.
    pub(super) fn selection_menu(&self) -> ModelRc<MenuItem> {
        let state = self
            .note_state
            .draft
            .as_ref()
            .and_then(|draft| draft.editor.table_state());
        menu(
            state
                .map(table_menu)
                .unwrap_or_default()
                .into_iter()
                .map(|(label, action)| {
                    let danger = matches!(
                        action,
                        MenuAction::Act(
                            TableAction::DeleteRow
                                | TableAction::DeleteColumn
                                | TableAction::Delete
                        )
                    );
                    (label.to_string(), danger)
                }),
        )
    }

    /// A right click keeps a selection it lands in, and otherwise moves to the cell.
    pub(super) fn cell_menu(
        &mut self,
        id: i32,
        (row, column): (usize, usize),
    ) -> ModelRc<MenuItem> {
        self.change_note(|editor| editor.context_cell(id as u64, (row, column)));
        self.selection_menu()
    }

    pub(super) fn grip_menu(&mut self, id: i32, rows: bool, index: usize) -> ModelRc<MenuItem> {
        self.change_note(|editor| {
            if rows {
                editor.select_row(id as u64, index);
            } else {
                editor.select_column(id as u64, index);
            }
        });
        self.selection_menu()
    }

    pub(super) fn selection_menu_chosen(&mut self, index: usize) {
        self.change_note(|editor| {
            let Some(state) = editor.table_state() else {
                return;
            };
            match table_menu(state).get(index) {
                Some((_, MenuAction::Act(action))) => editor.table_action(*action),
                Some((_, MenuAction::SelectRows)) => editor.select_lines(true),
                Some((_, MenuAction::SelectColumns)) => editor.select_lines(false),
                None => {}
            }
        });
    }

    pub(super) fn click_cell(
        &mut self,
        id: i32,
        (row, column): (usize, usize),
        extend: bool,
        at: (f32, f32),
    ) {
        self.release_find_focus();
        let before = self.draft_mut().map(|draft| draft.editor.generation());
        self.change_note(|editor| editor.focus_cell(id as u64, (row, column), extend));
        // Only a cell that has just become the input needs the caret placed.
        if self.draft_mut().map(|draft| draft.editor.generation()) != before {
            self.click_again(at.0, at.1);
        }
    }

    /// Clicks the input that has just replaced the clicked text, in the same
    /// place, which puts the caret about where it was aimed.
    pub(super) fn click_again(&mut self, x: f32, y: f32) {
        let ui = self.ui.clone();
        slint::Timer::single_shot(Duration::from_millis(20), move || {
            let Some(ui) = ui.upgrade() else { return };
            click_window(&ui, x, y);
        });
    }

    pub(super) fn block_links(&self, id: i32) -> Vec<String> {
        self.note_state
            .draft
            .iter()
            .flat_map(|draft| draft.editor.blocks())
            .find(|block| block.id as i32 == id)
            .map(|block| block.links())
            .unwrap_or_default()
    }

    pub(super) fn block_menu(&self, id: i32) -> ModelRc<MenuItem> {
        let links = self.block_links(id).into_iter().map(|href| {
            let short = match note_link_id(&href) {
                Some(id) => self
                    .linked_note(id)
                    .map_or("a missing note", |note| &note.title),
                None => href.trim_start_matches("https://").trim_end_matches('/'),
            };
            (format!("Open {short}"), false)
        });
        menu(
            [
                ("Move up".to_string(), false),
                ("Move down".to_string(), false),
                ("Delete block".to_string(), true),
            ]
            .into_iter()
            .chain(links),
        )
    }

    pub(super) fn block_menu_chosen(&mut self, id: i32, index: usize) {
        if let Some(link) = index.checked_sub(3) {
            if let Some(href) = self.block_links(id).get(link) {
                self.open_note_link(href);
            }
            return;
        }
        self.change_note(|editor| match index {
            0 => editor.move_up(id as u64),
            1 => editor.move_down(id as u64),
            _ => editor.remove_block(id as u64),
        });
    }

    pub(super) fn drop_block(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let bridge = ui.global::<NotesBridge>();
        let (dragged, target) = (bridge.get_dragging(), bridge.get_drag_target());
        bridge.set_dragging(0);
        bridge.set_drag_target(0);
        if dragged > 0 && target > 0 && dragged != target {
            self.change_note(|editor| editor.drag_to(dragged as u64, target as u64));
        }
    }
}
