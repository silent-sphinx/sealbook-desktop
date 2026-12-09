//! Dragging a row onto a container, for every list that allows it. The drag
//! itself is one global; each screen answers for what its own rows can do.

use std::rc::Rc;

use slint::{ComponentHandle, SharedString};

use super::Shared;
use crate::{AppWindow, DragBridge, DragSource};

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<DragBridge>();
    let shared = Rc::clone(controller);
    bridge.on_started(move |source, id, container| {
        let mut controller = shared.borrow_mut();
        let id = id.to_string();
        SharedString::from(match source {
            DragSource::Bookmarks => controller.start_bookmark_drag(id, container),
            DragSource::Chats => controller.start_chat_drag(id, container),
            DragSource::Drive => controller.start_drive_drag(id, container),
            DragSource::Notes if container => controller.start_notebook_drag(id),
            DragSource::Notes => controller.start_note_drag(id),
            DragSource::Tasks => controller.drag_started(&id, container),
        })
    });
    // Asked as the pointer moves, which can be while a write is being applied.
    let shared = Rc::clone(controller);
    bridge.on_can_drop(move |source, key| {
        shared.try_borrow().is_ok_and(|controller| match source {
            DragSource::Bookmarks => controller.can_drop_bookmarks(&key),
            DragSource::Chats => controller.can_drop_chat(&key),
            DragSource::Drive => controller.can_drop_drive(&key),
            DragSource::Notes => controller.can_drop_on_notebook(&key),
            DragSource::Tasks => controller.can_drop_task(&key),
        })
    });
    let shared = Rc::clone(controller);
    bridge.on_dropped(move |source, key| {
        let mut controller = shared.borrow_mut();
        let key = key.to_string();
        match source {
            DragSource::Bookmarks => controller.drop_bookmarks(key),
            DragSource::Chats => controller.drop_chat(key),
            DragSource::Drive => controller.drop_drive(key),
            DragSource::Notes => controller.drop_on_notebook(key),
            DragSource::Tasks => controller.drop_dragged(&key),
        }
    });
}
