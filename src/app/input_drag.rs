//! Carries a drag that began in the input being typed in. The input keeps the
//! pointer to itself, so the window's events say where it is: the input starts a
//! drag of blocks or cells when the pointer leaves it, and this moves and ends it.

use slint::ComponentHandle;

use crate::{AppWindow, NotesBridge};

/// The left button went down at this point in the window.
pub fn pressed(ui: &AppWindow, x: f32, y: f32) {
    let notes = ui.global::<NotesBridge>();
    notes.set_pointer_x(x);
    notes.set_pointer_y(y);
    notes.set_pointer_down(true);
    // Last, as this is the one watched.
    notes.set_press_count(notes.get_press_count().wrapping_add(1));
}

pub fn moved(ui: &AppWindow, x: f32, y: f32) {
    let notes = ui.global::<NotesBridge>();
    if !notes.get_pointer_down() {
        return;
    }
    notes.set_pointer_x(x);
    notes.set_pointer_y(y);
    if !notes.get_input_drag() {
        return;
    }
    if notes.get_block_drag() != 0 {
        notes.set_block_drag_x(x);
        notes.set_block_drag_y(y);
    }
    if notes.get_cell_drag() != 0 {
        notes.set_cell_drag_x(x);
        notes.set_cell_drag_y(y);
    }
}

pub fn released(ui: &AppWindow) {
    let notes = ui.global::<NotesBridge>();
    notes.set_pointer_down(false);
    if notes.get_input_drag() {
        notes.set_input_drag(false);
        notes.set_block_drag(0);
        notes.set_cell_drag(0);
    }
}
