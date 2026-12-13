use sealbook_core::{
    merge_payload, note_parse, note_write, CoreNoteDraft, LocalObject, MergeOutcome,
};

use super::*;
use crate::app::controller::Shared;

fn note(title: &str, body: &str, raw: &str) -> CoreNote {
    let draft = CoreNoteDraft {
        title: title.into(),
        body: body.into(),
        ..Default::default()
    };
    let stored = note_write(&draft, "2026-11-27T10:00:00Z").unwrap();
    CoreNote {
        // Standing in for the stored payload, which differs per revision.
        raw: raw.into(),
        ..note_parse("n", &stored)
    }
}

fn type_into(draft: &mut Draft, text: &str) {
    let id = draft.editor.blocks()[0].id;
    draft.editor.focus_block(id, None);
    draft.editor.typed(id, text, text.len(), Instant::now());
}

/// What a write would record, without a vault.
fn written(draft: &mut Draft) {
    let title = draft.title.trim().to_string();
    let body = draft.editor.markdown();
    draft.begin_write(&title, &body);
}

fn refuse(draft: &mut Draft) {
    draft.write_refused(Vec::new(), HashMap::new());
}

#[test]
fn opening_a_note_leaves_nothing_to_write() {
    // Not as core would spell it.
    let draft = Draft::new(&note("T", "* a\n\n\n\n__b__", "r1"));
    assert!(!draft.dirty());
}

#[test]
fn typing_and_retitling_each_leave_something_to_write() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "ab");
    assert!(draft.dirty());
    let mut draft = Draft::new(&note("T", "a", "r1"));
    draft.title = "T ".into();
    assert!(!draft.dirty(), "only the edge spaces differ");
    draft.title = "U".into();
    assert!(draft.dirty());
}

#[test]
fn its_own_writes_coming_back_do_not_reload_the_editor() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "ab");
    written(&mut draft);
    type_into(&mut draft, "abc");
    written(&mut draft);
    let generation = draft.editor.generation();
    // The first write shows up after the second was made.
    assert!(!draft.follow(&note("T", "ab", "r2")));
    assert!(!draft.follow(&note("T", "abc", "r3")));
    assert_eq!(draft.editor.generation(), generation);
    assert_eq!(draft.editor.markdown(), "abc");
    assert_eq!(draft.held_raw, "r3");
}

#[test]
fn a_change_from_elsewhere_replaces_untouched_text() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    assert!(draft.follow(&note("Renamed", "theirs", "r2")));
    assert_eq!(draft.editor.markdown(), "theirs");
    assert_eq!(draft.title, "Renamed");
    assert!(!draft.dirty());
}

#[test]
fn unwritten_text_is_kept_with_what_it_started_from() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "mine");
    draft.follow(&note("T", "theirs", "r2"));
    assert_eq!(draft.editor.markdown(), "mine");
    // The write that follows merges from here.
    assert_eq!(
        (draft.held_body.as_str(), draft.held_raw.as_str()),
        ("a", "r1")
    );
}

#[test]
fn a_change_from_elsewhere_keeps_text_whose_write_failed() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "mine");
    draft.title = "Mine".into();
    written(&mut draft);
    refuse(&mut draft);
    assert!(!draft.follow(&note("Theirs", "theirs", "r2")));
    assert_eq!(draft.editor.markdown(), "mine");
    assert_eq!(draft.title, "Mine");
    assert_eq!(
        (draft.held_body.as_str(), draft.held_raw.as_str()),
        ("a", "r1")
    );
    assert!(draft.dirty());
}

#[test]
fn a_rename_elsewhere_is_followed_after_a_failed_write_of_the_text() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "mine");
    written(&mut draft);
    refuse(&mut draft);
    assert!(draft.follow(&note("Theirs", "a", "r2")));
    assert_eq!(draft.title, "Theirs");
    assert_eq!(draft.editor.markdown(), "mine");
}

#[test]
fn a_change_seen_while_a_write_is_queued_does_not_replace_it() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "mine");
    written(&mut draft);
    // Reported before the vault applied the write.
    assert!(!draft.follow(&note("Theirs", "theirs", "r2")));
    assert_eq!(draft.editor.markdown(), "mine");
    assert_eq!(draft.held_body, "a");
    draft.follow(&note("T", "mine", "r3"));
    draft.write_saved();
    assert!(!draft.unsettled());
    // The two merged: with nothing queued it is taken in.
    draft.follow(&note("T", "mine and theirs", "r4"));
    assert_eq!(draft.editor.markdown(), "mine and theirs");
}

#[test]
fn a_refused_write_is_reported_once_until_one_succeeds() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    type_into(&mut draft, "mine");
    written(&mut draft);
    assert!(!draft.write_refused(Vec::new(), HashMap::new()));
    assert!(draft.unsettled() && draft.dirty());
    written(&mut draft);
    assert!(draft.write_refused(Vec::new(), HashMap::new()));
    written(&mut draft);
    draft.write_saved();
    assert!(!draft.unsettled() && !draft.dirty());
}

#[test]
fn a_rename_elsewhere_does_not_undo_one_being_typed() {
    let mut draft = Draft::new(&note("T", "a", "r1"));
    draft.title = "Mine".into();
    assert!(!draft.follow(&note("Theirs", "a", "r2")));
    assert_eq!(draft.title, "Mine");
}

#[test]
fn a_photo_name_cannot_break_out_of_its_markdown() {
    assert_eq!(alt_for("a](javascript:x)\n.png"), "ajavascript:x.png");
}

#[test]
fn a_write_over_a_change_not_yet_seen_keeps_both() {
    let stored = |body: &str| {
        let draft = CoreNoteDraft {
            title: "T".into(),
            body: body.into(),
            ..Default::default()
        };
        note_write(&draft, "2026-11-27T10:00:00Z").unwrap()
    };
    let held = stored("first\n\nsecond");
    let theirs = stored("first\n\nsecond, theirs");
    let mine = stored("first, mine\n\nsecond");
    let content_type = "application/sealbook.note+json";
    // As the vault builds it: against the server's copy, which is already theirs.
    let mut write = PendingWrite {
        id: "n".into(),
        content_type: content_type.into(),
        tombstone: false,
        payload: mine,
        base: Some(LocalObject {
            id: "n".into(),
            content_type: content_type.into(),
            revision: 7,
            tombstone: false,
            payload: theirs.clone(),
        }),
        queued_at: String::new(),
    };
    merge_from(&mut write, held);
    let base = write.base.as_ref().unwrap();
    // Not the server's revision, so the vault merges instead of sending as is.
    assert_ne!(base.revision, 7);
    let merged = merge_payload(
        content_type,
        Some(&base.payload),
        &write.payload,
        &theirs,
        "2026-11-27",
    );
    let MergeOutcome::Merged { payload, .. } = merged else {
        panic!("{merged:?}");
    };
    assert_eq!(
        note_parse("n", &payload).body,
        "first, mine\n\nsecond, theirs"
    );
}

#[test]
fn each_toolbar_menu_row_names_one_action() {
    let action = |kind, row| table_action_for(kind, row);
    assert_eq!(
        action(NoteTableAction::Fill, 0),
        Some(TableAction::Fill(None))
    );
    assert_eq!(
        action(NoteTableAction::Fill, 6),
        Some(TableAction::Fill(Some(TableFill::Purple)))
    );
    assert_eq!(action(NoteTableAction::Fill, 7), None);
    assert_eq!(
        action(NoteTableAction::Height, 4),
        Some(TableAction::Height(Some(104)))
    );
    assert_eq!(action(NoteTableAction::Height, 5), None);
    assert_eq!(
        action(NoteTableAction::Align, 2),
        Some(TableAction::Align(Some(Align::Center)))
    );
    assert_eq!(action(NoteTableAction::Merge, 0), Some(TableAction::Merge));
}

#[test]
fn the_exact_height_box_takes_whole_pixels_or_nothing() {
    assert_eq!(exact_height(" 60 "), Some(Some(60)));
    assert_eq!(exact_height(""), Some(None));
    for refused in ["0", "-4", "4.5", "tall"] {
        assert_eq!(exact_height(refused), None, "{refused}");
    }
}

fn menu_labels(editor: &NoteEditor) -> Vec<&'static str> {
    table_menu(editor.table_state().unwrap())
        .into_iter()
        .map(|(_, label)| label)
        .collect()
}

#[test]
fn the_cell_menu_lists_only_what_the_selection_allows() {
    let mut editor = NoteEditor::load("| a | b |\n| --- | --- |\n| 1 | 2 |");
    let id = editor.blocks()[0].id;
    editor.focus_cell(id, (1, 0), false);
    assert_eq!(
        menu_labels(&editor),
        [
            "Insert row above",
            "Insert row below",
            "Insert column left",
            "Insert column right",
            "Move row up",
            "Move column right",
            "Select row",
            "Select column",
            "Delete row",
            "Delete column",
            "Delete table",
        ]
    );
    editor.select_column(id, 0);
    assert_eq!(
        menu_labels(&editor),
        [
            "Insert row above",
            "Insert row below",
            "Insert column left",
            "Insert column right",
            "Move column right",
            "Merge cells",
            "Select rows",
            "Select column",
            "Delete column",
            "Delete table",
        ]
    );
}

#[test]
fn a_dragged_column_line_is_saved_as_shares() {
    const TABLE: &str = "| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |";
    let mut editor = NoteEditor::load(TABLE);
    let id = editor.blocks()[0].id;
    resize_columns(&mut editor, id, 1, 0.0, 600.0);
    assert_eq!(editor.markdown(), TABLE);
    resize_columns(&mut editor, id, 1, 100.0, 600.0);
    assert_eq!(
        editor.markdown(),
        format!("{TABLE}\n<!-- sealbook:table w=0:500,1:167,2:333 -->")
    );
    editor.focus_cell(id, (1, 0), false);
    assert!(menu_labels(&editor).contains(&"Even column widths"));
    editor.table_action(TableAction::EvenColumns);
    assert_eq!(editor.markdown(), TABLE);
    assert!(!menu_labels(&editor).contains(&"Even column widths"));
}

#[test]
fn a_typed_title_is_what_the_field_reloads_with() {
    let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
    let mut controller = Controller::new(
        &ui,
        crate::app::controller::Source::Live(Default::default()),
        None,
        None,
        crate::contacts::model::ViewState::default(),
        false,
    );
    controller.note_state.draft = Some(Draft::new(&note("Old", "a", "r1")));
    ui.global::<NotesBridge>().set_note_title("Old".into());

    controller.type_title("n", "New".into());

    assert_eq!(ui.global::<NotesBridge>().get_note_title(), "New");
}

#[test]
fn select_all_then_copy_and_cut_work_on_whole_blocks() {
    let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
    let mut controller = Controller::new(
        &ui,
        crate::app::controller::Source::Live(Default::default()),
        None,
        None,
        crate::contacts::model::ViewState::default(),
        false,
    );
    controller.note_state.draft = Some(Draft::new(&note("T", "one\n\ntwo\n\nthree", "r1")));
    let bridge = ui.global::<NotesBridge>();
    let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
    let two = editor.blocks()[1].id;
    editor.focus_block(two, None);
    let generation = editor.generation() as i32;

    // The block's own text is all selected, so the next select-all is the note's.
    assert!(controller.block_key(
        two as i32,
        generation,
        NoteKey::SelectAll,
        (false, true),
        (3, 0)
    ));
    let editor = &controller.note_state.draft.as_ref().unwrap().editor;
    assert!(editor.blocks_selected());

    assert!(controller.selection_key(NoteKey::Copy, false, true));
    assert_eq!(bridge.get_copy_text(), "one\n\ntwo\n\nthree");
    assert_eq!(bridge.get_copy_request(), 1);
    assert!(controller
        .note_state
        .draft
        .as_ref()
        .unwrap()
        .editor
        .blocks_selected());

    assert!(controller.selection_key(NoteKey::Cut, false, true));
    assert_eq!(bridge.get_copy_request(), 2);
    let editor = &controller.note_state.draft.as_ref().unwrap().editor;
    assert!(!editor.blocks_selected());
    assert_eq!(editor.markdown().trim(), "");

    assert!(
        !controller.selection_key(NoteKey::Copy, false, true),
        "nothing selected, nothing to copy"
    );
}

#[test]
fn dragging_the_pointer_across_blocks_selects_them() {
    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::LogicalPosition;
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::{AuthStep, Route, ShellBridge};

    let (screen, ui) = crate::app::controller::lock_tests::headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(1200, 800));
    ui.global::<crate::AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Notes);
    let data = crate::demo::data();
    let id = data
        .notes
        .iter()
        .find(|note| note.body.matches("\n\n").count() >= 3)
        .map(|note| note.id.clone())
        .expect("a demo note with several blocks");
    let controller = Rc::new(RefCell::new(Controller::new(
        &ui,
        crate::app::controller::Source::Demo(Box::new(data)),
        None,
        None,
        crate::contacts::model::ViewState::default(),
        false,
    )));
    crate::app::controller::wire(&ui, &controller);
    {
        let mut controller = controller.borrow_mut();
        controller.open_note(id);
    }
    let mut pixels = vec![slint::Rgb8Pixel::default(); 1200 * 800];
    let mut draw = || {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 1200);
            });
        }
    };
    draw();
    let window = ui.window();
    let mut found = None;
    for y in (100..500).step_by(8) {
        let at = |y: f32| LogicalPosition::new(760.0, y);
        window.dispatch_event(WindowEvent::PointerMoved {
            position: at(y as f32),
        });
        window.dispatch_event(WindowEvent::PointerPressed {
            position: at(y as f32),
            button: PointerEventButton::Left,
        });
        for step in 1..=12 {
            window.dispatch_event(WindowEvent::PointerMoved {
                position: at(y as f32 + step as f32 * 12.0),
            });
            draw();
        }
        window.dispatch_event(WindowEvent::PointerReleased {
            position: at(y as f32 + 144.0),
            button: PointerEventButton::Left,
        });
        draw();
        if ui.global::<NotesBridge>().get_blocks_selected() {
            found = Some(y);
            break;
        }
    }
    assert!(found.is_some(), "a drag across blocks should select them");
}

#[test]
fn typing_redraws_the_blocks_that_changed_and_no_others() {
    let (_screen, ui) = crate::app::controller::lock_tests::headless_window();
    let mut controller = Controller::new(
        &ui,
        crate::app::controller::Source::Demo(Box::new(crate::demo::data())),
        None,
        None,
        crate::contacts::model::ViewState::default(),
        false,
    );
    let id = crate::demo::data().notes[0].id.clone();
    controller.open_note(id.clone());
    controller.note_state.draft = Some(Draft::new(&CoreNote {
        id,
        ..note("T", "1. one\n2. two\n\nlast", "r1")
    }));
    controller.show_open_note();
    let rows = || {
        use slint::Model;
        let rows = ui.global::<NotesBridge>().get_note_blocks();
        rows.iter()
            .map(|row| (row.marker.to_string(), row.text.clone()))
            .collect::<Vec<_>>()
    };
    let before = rows();

    // A new first item renumbers the ones below it, which did not change.
    let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
    let first = editor.blocks()[0].id;
    editor.focus_block(first, Some(0));
    editor.press(
        Press::Enter {
            shift: false,
            command: false,
        },
        0,
        0,
    );
    controller.edited();

    let after = rows();
    let markers: Vec<&str> = after.iter().map(|row| row.0.as_str()).collect();
    assert_eq!(markers, ["1.", "2.", "3.", ""]);
    assert!(after[2].1 == before[1].1, "the text moves with its block");
    assert!(after[3] == before[2]);
}

/// The window on the notes screen with `body` open for typing, drawn.
struct Page {
    screen: std::rc::Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
    ui: AppWindow,
    controller: Shared,
}

impl Page {
    fn open(body: &str) -> Self {
        use crate::{AuthStep, Route, ShellBridge};

        let (screen, ui) = crate::app::controller::lock_tests::headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.global::<crate::AuthBridge>().set_step(AuthStep::Main);
        ui.global::<ShellBridge>().set_route(Route::Notes);
        let mut data = crate::demo::data();
        data.notes[0].body = body.into();
        data.notes[0].attachments = Vec::new();
        let id = data.notes[0].id.clone();
        let controller = std::rc::Rc::new(std::cell::RefCell::new(Controller::new(
            &ui,
            crate::app::controller::Source::Demo(Box::new(data)),
            None,
            None,
            crate::contacts::model::ViewState::default(),
            false,
        )));
        crate::app::controller::wire(&ui, &controller);
        {
            let mut controller = controller.borrow_mut();
            controller.open_note(id.clone());
            controller.note_state.draft = Some(Draft::new(&note("T", body, "r1")));
            controller.note_state.draft.as_mut().unwrap().id = id;
        }
        Self {
            screen,
            ui,
            controller,
        }
    }

    fn type_in(&self, block: usize) {
        {
            let mut controller = self.controller.borrow_mut();
            let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
            let id = editor.blocks()[block].id;
            editor.focus_block(id, Some(0));
            controller.show_open_note();
        }
        self.draw();
    }

    fn draw(&self) {
        let mut pixels = vec![slint::Rgb8Pixel::default(); 1200 * 800];
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            self.screen.request_redraw();
            self.screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 1200);
            });
        }
    }

    fn key(&self, key: slint::platform::Key, command: bool) {
        use slint::platform::{Key, WindowEvent};

        let send = |text: slint::SharedString, down: bool| {
            self.ui.window().dispatch_event(if down {
                WindowEvent::KeyPressed { text }
            } else {
                WindowEvent::KeyReleased { text }
            });
        };
        // Slint's name for Command on a Mac.
        if command {
            send(Key::Control.into(), true);
        }
        send(key.into(), true);
        send(key.into(), false);
        if command {
            send(Key::Control.into(), false);
        }
        self.draw();
    }

    /// The block holding the caret, by its place in the note.
    fn typing_in(&self) -> Option<usize> {
        let controller = self.controller.borrow();
        let editor = &controller.note_state.draft.as_ref()?.editor;
        let focus = editor.focus()?;
        editor.blocks().iter().position(|b| b.id == focus.block)
    }
}

#[cfg(target_os = "macos")]
#[test]
fn command_up_and_down_reach_the_ends_of_the_note() {
    let page = Page::open("first\n\nmiddle\n\nlast");
    page.type_in(1);
    page.key(slint::platform::Key::DownArrow, true);
    assert_eq!(page.typing_in(), Some(2));
    page.key(slint::platform::Key::UpArrow, true);
    assert_eq!(page.typing_in(), Some(0));
}

#[cfg(target_os = "macos")]
#[test]
fn home_and_end_scroll_the_page_and_leave_the_caret() {
    let page = Page::open(&"line\n\n".repeat(80));
    page.type_in(1);
    let jumps = page.ui.global::<NotesBridge>().get_jump_request();
    page.key(slint::platform::Key::End, false);
    let bridge = page.ui.global::<NotesBridge>();
    assert_eq!(bridge.get_jump_request(), jumps + 1);
    assert!(bridge.get_jump_bottom());
    page.key(slint::platform::Key::Home, false);
    assert!(!bridge.get_jump_bottom());
    assert_eq!(page.typing_in(), Some(1));
}

/// Presses in the middle of the input, drags to `to` and lets go, reporting the
/// pointer both to Slint and as the window's hook would.
fn drag_from_input(page: &Page, from: (f32, f32), to: (f32, f32)) {
    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::LogicalPosition;

    use crate::app::input_drag;

    let window = page.ui.window();
    let at = |(x, y): (f32, f32)| LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position: at(from) });
    input_drag::pressed(&page.ui, from.0, from.1);
    window.dispatch_event(WindowEvent::PointerPressed {
        position: at(from),
        button: PointerEventButton::Left,
    });
    page.draw();
    for step in 1..=10 {
        let part = step as f32 / 10.0;
        let here = (
            from.0 + (to.0 - from.0) * part,
            from.1 + (to.1 - from.1) * part,
        );
        input_drag::moved(&page.ui, here.0, here.1);
        window.dispatch_event(WindowEvent::PointerMoved { position: at(here) });
        page.draw();
    }
    input_drag::released(&page.ui);
    window.dispatch_event(WindowEvent::PointerReleased {
        position: at(to),
        button: PointerEventButton::Left,
    });
    page.draw();
}

/// Where the input on screen is, from what it reports when typed in.
fn input_middle(page: &Page) -> (f32, f32) {
    page.key(slint::platform::Key::Space, false);
    let bridge = page.ui.global::<NotesBridge>();
    (
        bridge.get_input_left() + 20.0,
        (bridge.get_input_top() + bridge.get_input_bottom()) / 2.0,
    )
}

#[test]
fn dragging_out_of_the_block_being_typed_in_goes_on_selecting() {
    let page = Page::open("first\n\nsecond\n\nthird\n\nfourth");
    page.type_in(1);
    let from = input_middle(&page);
    drag_from_input(&page, from, (from.0, from.1 + 70.0));
    let selected = page.selected().expect("text selected");
    assert!(
        selected.starts_with("cond\n\nthird"),
        "from where the drag began: {selected}"
    );
    assert_eq!(page.ui.global::<NotesBridge>().get_block_drag(), 0);
}

#[test]
fn dragging_out_of_the_cell_being_typed_in_selects_cells() {
    let page = Page::open("| a | b |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |");
    {
        let mut controller = page.controller.borrow_mut();
        let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
        let id = editor.blocks()[0].id;
        editor.focus_cell(id, (1, 0), false);
        controller.show_open_note();
    }
    page.draw();
    let from = input_middle(&page);
    drag_from_input(&page, from, (from.0, from.1 + 40.0));
    let controller = page.controller.borrow();
    let editor = &controller.note_state.draft.as_ref().unwrap().editor;
    let area = editor.cell_area().expect("a cell");
    assert_eq!((area.top, area.bottom), (1, 3), "two rows of one column");
}

impl Page {
    fn text(&self, text: &str) {
        use slint::platform::WindowEvent;

        for c in text.chars() {
            let text: slint::SharedString = c.to_string().into();
            self.ui
                .window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            self.ui
                .window()
                .dispatch_event(WindowEvent::KeyReleased { text });
            self.settle();
        }
    }

    /// Draws, lets the bar's and the reveal's short timers run, and draws again.
    fn settle(&self) {
        self.draw();
        std::thread::sleep(Duration::from_millis(50));
        self.draw();
    }

    /// The selected text of the block being typed in.
    fn selection(&self) -> String {
        let controller = self.controller.borrow();
        let editor = &controller.note_state.draft.as_ref().unwrap().editor;
        let Some(focus) = editor.focus() else {
            return String::new();
        };
        let block = editor
            .blocks()
            .iter()
            .find(|b| b.id == focus.block)
            .unwrap();
        block.text[focus.anchor.min(focus.caret)..focus.anchor.max(focus.caret)].to_string()
    }

    fn markdown(&self) -> String {
        let controller = self.controller.borrow();
        controller
            .note_state
            .draft
            .as_ref()
            .unwrap()
            .editor
            .markdown()
    }

    fn status(&self) -> String {
        self.ui.global::<NotesBridge>().get_find_status().into()
    }
}

#[test]
fn the_find_bar_keeps_the_keyboard_while_it_shows_matches() {
    let page = Page::open("apple pie\n\nan Apple\n\nplum");
    page.type_in(2);
    page.controller.borrow_mut().open_find();
    page.settle();

    page.text("appl");
    assert_eq!(page.status(), "1 of 2");
    assert_eq!(
        (page.typing_in(), page.selection()),
        (Some(0), "appl".into())
    );
    page.text("\n");
    assert_eq!(page.status(), "2 of 2");
    assert_eq!(
        (page.typing_in(), page.selection()),
        (Some(1), "Appl".into())
    );
    assert_eq!(page.markdown(), "apple pie\n\nan Apple\n\nplum");

    // Escape hands the keyboard to the note, with the match selected.
    page.key(slint::platform::Key::Escape, false);
    page.settle();
    assert!(!page.ui.global::<NotesBridge>().get_finding());
    page.text("F");
    assert_eq!(page.markdown(), "apple pie\n\nan Fe\n\nplum");
}

#[test]
fn replacing_from_the_bar_moves_on_to_the_next_match() {
    let page = Page::open("one one\n\none");
    page.type_in(0);
    page.controller.borrow_mut().open_find();
    page.settle();
    page.text("one");

    let bridge = page.ui.global::<NotesBridge>();
    // The replacement holds the query, which must not be matched again at once.
    bridge.invoke_find_replace("bone".into());
    assert_eq!(page.markdown(), "bone one\n\none");
    assert_eq!(page.status(), "2 of 3");
    bridge.invoke_find_replace_all("two".into());
    assert_eq!(page.markdown(), "btwo two\n\ntwo");
    assert_eq!(page.status(), "Replaced 3");
}

#[test]
fn the_outline_lists_headings_and_goes_to_them() {
    let filler = "line\n\n".repeat(60);
    let body = format!("# Top\n\n{filler}## **Further** down\n\n{filler}tail");
    let page = Page::open(&body);
    page.type_in(1);
    page.controller.borrow_mut().toggle_note_outline();
    page.settle();

    let bridge = page.ui.global::<NotesBridge>();
    let outline: Vec<_> = {
        use slint::Model;
        bridge.get_outline().iter().collect()
    };
    let listed: Vec<_> = outline.iter().map(|h| (h.level, h.text.as_str())).collect();
    assert_eq!(listed, [(1, "Top"), (2, "Further down")]);

    bridge.invoke_open_heading(outline[1].id);
    page.settle();
    assert_eq!(page.typing_in(), Some(61));
    // Reported by the new input, then brought near the top of the page.
    assert!(!bridge.get_reveal_wanted());
    page.key(slint::platform::Key::Space, false);
    assert!(bridge.get_input_top() < 300.0, "{}", bridge.get_input_top());
}

#[test]
fn notes_link_to_each_other_and_list_what_links_back() {
    use slint::Model;

    let page = Page::open("start");
    let (here, target) = {
        let controller = page.controller.borrow();
        let crate::app::controller::Source::Demo(data) = &controller.source else {
            panic!("demo data");
        };
        (data.notes[0].id.clone(), data.notes[1].id.clone())
    };
    {
        let mut controller = page.controller.borrow_mut();
        let crate::app::controller::Source::Demo(data) = &mut controller.source else {
            panic!("demo data");
        };
        data.notes[0].body = format!("[There](sealbook:note/{target})");
        // Spelled in code, which is not a link.
        data.notes[2].body = format!("`[x](sealbook:note/{target})`");
    }
    let bridge = page.ui.global::<NotesBridge>();
    let backlinks = || {
        bridge
            .get_backlinks()
            .iter()
            .map(|crumb| crumb.id.to_string())
            .collect::<Vec<_>>()
    };

    bridge.invoke_link_clicked(format!("sealbook:note/{target}").into());
    page.settle();
    assert_eq!(bridge.get_open_id(), target.as_str());
    assert_eq!(backlinks(), std::slice::from_ref(&here));

    bridge.invoke_open_backlink(here.as_str().into());
    page.settle();
    assert_eq!(bridge.get_open_id(), here.as_str());

    bridge.invoke_link_clicked("sealbook:note/gone".into());
    assert_eq!(bridge.get_open_id(), here.as_str());
}

#[test]
fn the_link_box_offers_other_notes_and_links_the_one_picked() {
    use slint::Model;

    let page = Page::open("see ");
    page.type_in(0);
    {
        let mut controller = page.controller.borrow_mut();
        let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
        editor.selected(4, 4);
        controller.open_link_box();
    }
    page.settle();
    let bridge = page.ui.global::<NotesBridge>();
    let choices: Vec<_> = bridge.get_link_choices().iter().collect();
    assert!(!choices.is_empty());
    assert!(choices.iter().all(|c| c.key != bridge.get_open_id()));

    bridge.invoke_link_note(choices[0].key.clone());
    assert_eq!(
        page.markdown(),
        format!(
            "see [{}](sealbook:note/{})",
            choices[0].label, choices[0].key
        )
    );
}

impl Page {
    /// Frames are drawn while the button is down, as they are for a real click.
    fn click(&self, x: f32, y: f32) {
        self.point_event(Some((x, y)), true);
        self.draw();
        self.point_event(Some((x, y)), false);
        self.settle();
        self.settle();
    }

    fn leave(&self) {
        self.controller.borrow_mut().leave_body();
        self.settle();
    }
}

#[test]
fn clicking_a_link_in_the_editor_follows_it_and_other_text_takes_the_caret() {
    let target = crate::demo::data().notes[1].id.clone();
    let page = Page::open(&format!(
        "[A link to follow](sealbook:note/{target}) and plain text after it"
    ));
    page.draw();
    let on_link = page.spot_of(0, 3);
    let after = page.spot_of(0, 25);
    let open = page.ui.global::<NotesBridge>().get_open_id();

    page.click(after.0, after.1);
    assert_eq!(page.ui.global::<NotesBridge>().get_open_id(), open);
    assert_eq!(page.typing_in(), Some(0));
    page.leave();

    page.click(on_link.0, on_link.1);
    assert_eq!(
        page.ui.global::<NotesBridge>().get_open_id(),
        target.as_str()
    );
}

#[test]
fn typing_slash_link_opens_the_link_box() {
    let page = Page::open("see ");
    page.type_in(0);
    page.key(slint::platform::Key::End, false);
    page.text("x /link");
    page.text("\n");
    page.settle();
    let bridge = page.ui.global::<NotesBridge>();
    assert_eq!(bridge.get_dialog(), crate::NotesDialog::Link);
    assert!(!page.markdown().contains('/'), "{}", page.markdown());
}

/// A measurement, not a check. Run with:
/// `cargo test long_note_timing -- --ignored --nocapture`
#[test]
#[ignore = "timing only"]
fn long_note_timing() {
    use std::time::Instant;

    use crate::{AuthStep, Route, ShellBridge};

    let (screen, ui) = crate::app::controller::lock_tests::headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(1200, 800));
    ui.global::<crate::AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Notes);

    let section = "## Heading\n\nA paragraph with **bold**, *italic* and a \
                   [link](https://example.com).\n\n1. first\n2. second\n\n- loose\n\n";
    let body = format!(
        "{}```rust\nfn main() {{}}\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |",
        section.repeat(400)
    );
    let mut data = crate::demo::data();
    let long = CoreNote {
        body,
        attachments: Vec::new(),
        ..data.notes[0].clone()
    };
    let id = long.id.clone();
    data.notes[0] = long.clone();
    let mut controller = Controller::new(
        &ui,
        crate::app::controller::Source::Demo(Box::new(data)),
        None,
        None,
        crate::contacts::model::ViewState::default(),
        false,
    );
    controller.open_note(id);
    controller.note_state.draft = Some(Draft::new(&long));

    let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
    let blocks = editor.blocks().len();
    let target = editor.blocks()[1].id;
    editor.focus_block(target, None);
    controller.show_open_note();

    let mut pixels = vec![slint::Rgb8Pixel::default(); 1200 * 800];
    let mut draw = || {
        slint::platform::update_timers_and_animations();
        screen.request_redraw();
        screen.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 1200);
        });
    };
    draw();

    const ROUNDS: u32 = 20;
    let mut text = controller
        .note_state
        .draft
        .as_ref()
        .unwrap()
        .editor
        .blocks()[1]
        .text
        .clone();
    let (mut key, mut paint) = (Duration::ZERO, Duration::ZERO);
    for _ in 0..ROUNDS {
        text.push('x');
        let generation = controller
            .note_state
            .draft
            .as_ref()
            .unwrap()
            .editor
            .generation();
        let start = Instant::now();
        controller.block_edited(target as i32, generation as i32, &text, text.len());
        key += start.elapsed();
        let start = Instant::now();
        draw();
        paint += start.elapsed();
    }
    let start = Instant::now();
    for _ in 0..ROUNDS {
        controller.refresh_notes();
    }
    let echo = start.elapsed();

    println!(
        "{blocks} blocks: keystroke {:?}, redraw {:?}, refresh {:?}",
        key / ROUNDS,
        paint / ROUNDS,
        echo / ROUNDS
    );
}

#[test]
fn shift_command_v_pastes_the_clipboard_as_text() {
    use slint::platform::{Key, WindowEvent};

    let page = Page::open("start");
    page.type_in(0);
    crate::app::controller::lock_tests::CLIPBOARD.set(Some("**x** ".into()));
    for (modified, key) in [(true, "V"), (false, "!")] {
        let send = |text: slint::SharedString, down: bool| {
            let event = if down {
                WindowEvent::KeyPressed { text }
            } else {
                WindowEvent::KeyReleased { text }
            };
            page.screen.dispatch_event(event);
        };
        if modified {
            send(Key::Control.into(), true);
            send(Key::Shift.into(), true);
        }
        send(key.into(), true);
        send(key.into(), false);
        if modified {
            send(Key::Shift.into(), false);
            send(Key::Control.into(), false);
        }
        page.draw();
    }
    let controller = page.controller.borrow();
    let draft = controller.note_state.draft.as_ref().unwrap();
    // The markers are escaped, and what is typed afterwards follows them.
    assert_eq!(draft.editor.markdown(), "\\*\\*x\\*\\* !start");
}

/// Holds what was copied, or refuses to.
struct FakeClipboard(std::rc::Rc<std::cell::RefCell<(String, String)>>, bool);

impl clipboard::Board for FakeClipboard {
    fn put(&mut self, html: &str, plain: &str) -> Result<(), String> {
        if self.1 {
            return Err("refused".into());
        }
        *self.0.borrow_mut() = (html.into(), plain.into());
        Ok(())
    }
}

impl Page {
    /// Where a character of a block's drawn text is in the window, found with
    /// the pointer as a person would.
    fn spot_of(&self, block: usize, at: usize) -> (f32, f32) {
        let ids: Vec<u64> = {
            let controller = self.controller.borrow();
            let editor = controller.body_editor().unwrap();
            editor.blocks().iter().map(|block| block.id).collect()
        };
        let bridge = self.ui.global::<NotesBridge>();
        let seen: std::rc::Rc<std::cell::RefCell<Option<crate::NoteSpot>>> = Default::default();
        let put = std::rc::Rc::clone(&seen);
        bridge.on_text_pressed(move |spot, _| {
            put.replace(Some(spot));
        });
        let found = (90..700).step_by(6).find_map(|y| {
            let y = y as f32;
            self.point_event(Some((1100.0, y)), true);
            self.point_event(Some((1100.0, y)), false);
            let spot = seen.take()?;
            (spot.id as u64 == ids[block]).then_some((spot, y))
        });
        text::wire(&self.ui, &self.controller);
        let (spot, y) = found.expect("the block under the pointer");
        let place = {
            let controller = self.controller.borrow();
            controller.drawn_place(&spot, at)
        };
        (
            1100.0 - spot.x + place.x + 1.0,
            y - spot.y + place.y + place.height / 2.0,
        )
    }

    fn point_event(&self, at: Option<(f32, f32)>, down: bool) {
        self.button(at, down, slint::platform::PointerEventButton::Left);
    }

    fn button(
        &self,
        at: Option<(f32, f32)>,
        down: bool,
        button: slint::platform::PointerEventButton,
    ) {
        let (x, y) = at.unwrap_or_default();
        let position = LogicalPosition::new(x, y);
        let window = self.ui.window();
        window.dispatch_event(WindowEvent::PointerMoved { position });
        // The app's window hook sees each press and release before Slint does.
        if button == slint::platform::PointerEventButton::Left {
            if down {
                crate::app::input_drag::pressed(&self.ui, x, y);
            } else {
                crate::app::input_drag::released(&self.ui);
            }
        }
        window.dispatch_event(if down {
            WindowEvent::PointerPressed { position, button }
        } else {
            WindowEvent::PointerReleased { position, button }
        });
    }

    fn drag(&self, from: (f32, f32), to: (f32, f32)) {
        self.point_event(Some(from), true);
        for step in 1..=6 {
            let part = step as f32 / 6.0;
            self.ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(
                    from.0 + (to.0 - from.0) * part,
                    from.1 + (to.1 - from.1) * part,
                ),
            });
            self.draw();
        }
        self.point_event(Some(to), false);
        self.draw();
    }

    fn right_click(&self, at: (f32, f32)) -> Vec<String> {
        let button = PointerEventButton::Right;
        self.button(Some(at), true, button);
        self.button(Some(at), false, button);
        self.settle();
        use slint::Model;
        let bridge = self.ui.global::<NotesBridge>();
        let items = bridge.get_text_menu_items();
        items.iter().map(|item| item.label.to_string()).collect()
    }

    fn selected(&self) -> Option<String> {
        let controller = self.controller.borrow();
        controller.body_editor()?.selected_markdown()
    }

    /// Command and a letter, with Shift for a capital.
    fn command(&self, letter: &str) {
        use slint::platform::Key;
        let shift = letter.chars().all(char::is_uppercase);
        let send = |text: slint::SharedString, down: bool| {
            self.ui.window().dispatch_event(if down {
                WindowEvent::KeyPressed { text }
            } else {
                WindowEvent::KeyReleased { text }
            });
        };
        send(Key::Control.into(), true);
        if shift {
            send(Key::Shift.into(), true);
        }
        send(letter.into(), true);
        send(letter.into(), false);
        if shift {
            send(Key::Shift.into(), false);
        }
        send(Key::Control.into(), false);
        self.settle();
    }

    fn clipboard(&self, refuses: bool) -> std::rc::Rc<std::cell::RefCell<(String, String)>> {
        let held = std::rc::Rc::default();
        self.controller.borrow_mut().text_clipboard =
            RichClipboard::with_board(Box::new(FakeClipboard(std::rc::Rc::clone(&held), refuses)));
        held
    }
}

/// What the next paste finds on the system clipboard.
fn on_clipboard(text: &str) {
    crate::app::controller::lock_tests::CLIPBOARD.set(Some(text.into()));
}

#[test]
fn a_drag_inside_a_block_selects_the_text_it_covers() {
    let page = Page::open("one **two three** four\n\nnext");
    page.draw();
    page.drag(page.spot_of(0, 4), page.spot_of(0, 7));
    assert_eq!(page.selected().as_deref(), Some("**two**"));
    // And backwards.
    page.drag(page.spot_of(0, 13), page.spot_of(0, 8));
    assert_eq!(page.selected().as_deref(), Some("**three**"));
    assert_eq!(page.typing_in(), None);
}

#[test]
fn a_drag_across_blocks_selects_from_character_to_character() {
    let page = Page::open("first line\n\n- middle\n\n```\nsome code\n```\n\nlast line");
    page.draw();
    page.drag(page.spot_of(0, 6), page.spot_of(3, 4));
    assert_eq!(
        page.selected().unwrap(),
        "line\n\n- middle\n\n```\nsome code\n```\n\nlast"
    );
    page.command("b");
    assert_eq!(
        page.markdown(),
        "first **line**\n\n- **middle**\n\n```\nsome code\n```\n\n**last** line"
    );
    page.command("z");
    page.command("Z");
    assert!(page.markdown().starts_with("first **line**"), "redone");
}

#[test]
fn dragging_past_the_end_of_the_note_takes_the_rest_of_it() {
    let page = Page::open("first line\n\nlast line");
    page.draw();
    let from = page.spot_of(0, 6);
    page.drag(from, (from.0 + 300.0, from.1 + 200.0));
    assert_eq!(page.selected().unwrap(), "line\n\nlast line");
}

#[test]
fn a_click_puts_the_caret_where_it_lands() {
    let page = Page::open("one **two** three");
    page.draw();
    let (x, y) = page.spot_of(0, 8);
    page.click(x, y);
    let controller = page.controller.borrow();
    let focus = controller.body_editor().unwrap().focus().unwrap();
    assert_eq!((focus.caret, focus.anchor), (12, 12));
}

#[test]
fn a_shift_click_selects_up_to_it() {
    use slint::platform::Key;
    let page = Page::open("one two\n\nthree four");
    page.draw();
    let to = page.spot_of(1, 5);
    let (x, y) = page.spot_of(0, 4);
    page.click(x, y);
    let shift = slint::SharedString::from(Key::Shift);
    let window = page.ui.window();
    window.dispatch_event(WindowEvent::KeyPressed {
        text: shift.clone(),
    });
    page.click(to.0, to.1);
    window.dispatch_event(WindowEvent::KeyReleased { text: shift });
    assert_eq!(page.selected().unwrap(), "two\n\nthree");
}

#[test]
fn copying_keeps_formatting_for_other_apps_and_for_pasting_back() {
    let page = Page::open("one **two**\n\nthree");
    page.draw();
    let held = page.clipboard(false);
    page.drag(page.spot_of(0, 4), page.spot_of(0, 7));
    page.command("c");
    assert_eq!(
        *held.borrow(),
        ("<strong>two</strong>".to_string(), "two".to_string())
    );

    on_clipboard("two");
    page.drag(page.spot_of(1, 0), page.spot_of(1, 3));
    page.command("v");
    assert_eq!(page.markdown(), "one **two**\n\n**two**ee");
    page.command("z");
    assert_eq!(page.markdown(), "one **two**\n\nthree");

    // Something copied elsewhere since is pasted as itself.
    on_clipboard("other");
    page.command("v");
    assert_eq!(page.markdown(), "one **two**\n\notheree");
}

#[test]
fn a_copy_without_formatting_still_reaches_the_clipboard() {
    let page = Page::open("one **two**");
    page.draw();
    page.clipboard(true);
    page.drag(page.spot_of(0, 0), page.spot_of(0, 6));
    page.command("x");
    let bridge = page.ui.global::<NotesBridge>();
    assert_eq!(bridge.get_copy_text(), "one tw");
    assert_eq!(page.markdown(), "**o**");
}

#[test]
fn what_was_copied_is_forgotten_at_a_lock() {
    let page = Page::open("one **two**");
    page.draw();
    page.clipboard(false);
    page.drag(page.spot_of(0, 0), page.spot_of(0, 6));
    page.command("c");
    let mut controller = page.controller.borrow_mut();
    assert!(controller.note_state.text.copied.is_some());
    controller.lock_notes();
    assert!(controller.note_state.text.copied.is_none());
}

#[test]
fn the_toolbar_floats_over_selected_text_and_formats_it() {
    let page = Page::open("# Title\n\none two three");
    page.draw();
    let bridge = page.ui.global::<NotesBridge>();
    assert!(!bridge.get_format_shown());
    let (from, to) = (page.spot_of(1, 4), page.spot_of(1, 7));
    page.drag(from, to);
    assert!(bridge.get_format_shown() && bridge.get_format_can_link());
    assert!((bridge.get_format_x() - (from.0 + to.0) / 2.0).abs() < 4.0);
    assert!(bridge.get_format_top() < from.1 && bridge.get_format_bottom() > from.1);

    // The first button, over the middle of the selection and to its left.
    let y = bridge.get_format_top() - 24.0;
    page.click(bridge.get_format_x() - 60.0, y);
    assert_eq!(page.markdown(), "# Title\n\none **two** three");
    assert!(bridge.get_format_bold());
    assert_eq!(
        page.selected().as_deref(),
        Some("**two**"),
        "still selected"
    );

    page.command("c");
    assert_eq!(bridge.get_copy_text(), "two", "the page still has the keys");
    page.key(slint::platform::Key::Escape, false);
    assert!(!bridge.get_format_shown());
}

#[test]
fn the_toolbar_follows_a_selection_made_while_typing() {
    let page = Page::open("one two three");
    page.type_in(0);
    let bridge = page.ui.global::<NotesBridge>();
    assert!(!bridge.get_format_shown());
    page.command("a");
    assert!(bridge.get_format_shown());
    page.key(slint::platform::Key::Escape, false);
    assert!(!bridge.get_format_shown());
    assert_eq!(page.typing_in(), Some(0), "only the toolbar goes");
}

#[test]
fn every_toolbar_button_formats_text_selected_while_typing() {
    let page = Page::open("one two three");
    page.type_in(0);
    page.command("a");
    page.draw();
    let bridge = page.ui.global::<NotesBridge>();
    for (button, formatted) in [
        (0.0, "**one two three**"),
        (1.0, "*one two three*"),
        (2.0, "~~one two three~~"),
        (3.0, "`one two three`"),
    ] {
        // A second click takes the formatting off again.
        for expected in [formatted, "one two three"] {
            assert!(bridge.get_format_shown());
            let y = bridge.get_format_top() - 24.0;
            page.click(bridge.get_format_x() - 60.0 + button * 30.0, y);
            assert_eq!(page.markdown(), expected);
            assert_eq!(page.typing_in(), Some(0), "still typing there");
        }
    }
}

#[test]
fn a_right_click_offers_what_can_be_done_where_it_lands() {
    let page = Page::open("one two three\n\n[docs](https://e.com/)");
    page.draw();
    let on = page.spot_of(0, 5);
    page.drag(page.spot_of(0, 4), page.spot_of(0, 7));
    let labels = page.right_click(on);
    for label in ["Cut", "Copy", "Paste", "Bold", "Link...", "Select all"] {
        assert!(
            labels.iter().any(|each| each == label),
            "{label}: {labels:?}"
        );
    }
    assert_eq!(page.selected().as_deref(), Some("two"));
    page.controller.borrow_mut().text_menu_chosen(0);
    page.settle();
    assert_eq!(page.markdown(), "one  three\n\n[docs](https://e.com/)");
}

#[test]
fn a_right_click_away_from_the_selection_moves_the_caret_there() {
    let page = Page::open("one two three\n\n[docs](https://e.com/)");
    page.draw();
    let labels = page.right_click(page.spot_of(1, 1));
    assert_eq!(
        labels,
        [
            "Open link",
            "Copy link",
            "Paste",
            "Paste as plain text",
            "Select all"
        ]
    );
    assert_eq!(page.typing_in(), Some(1));
}

#[test]
fn pasting_from_the_menu_goes_where_the_click_was() {
    let page = Page::open("one two");
    page.draw();
    on_clipboard("**x** ");
    page.right_click(page.spot_of(0, 4));
    let index = 1;
    page.controller.borrow_mut().text_menu_chosen(index);
    page.settle();
    assert_eq!(page.markdown(), "one \\*\\*x\\*\\* two");
}

#[test]
fn a_note_that_can_only_be_read_can_be_copied_from() {
    let page = Page::open("one **two**\n\nthree");
    {
        let mut controller = page.controller.borrow_mut();
        controller.note_state.draft = None;
        let ui = controller.ui.upgrade().unwrap();
        ui.global::<NotesBridge>().set_note_read_only(true);
        controller.show_open_note();
    }
    page.draw();
    let held = page.clipboard(false);
    page.drag(page.spot_of(0, 4), page.spot_of(1, 5));
    page.command("c");
    assert_eq!(held.borrow().1, "two\n\nthree");
    page.key(slint::platform::Key::Backspace, false);
    page.text("x");
    page.command("b");
    page.command("x");
    page.command("a");
    page.command("c");
    assert_eq!(held.borrow().1, "one two\n\nthree", "nothing changed it");
    let labels = page.right_click(page.spot_of(0, 1));
    assert_eq!(labels, ["Copy", "Copy as Markdown", "Select all"]);
}

#[test]
fn a_photo_or_divider_is_selected_by_a_right_click() {
    let page = Page::open("one\n\n---\n\ntwo");
    page.draw();
    let (x, above) = page.spot_of(0, 0);
    let (_, below) = page.spot_of(2, 0);
    let labels = page.right_click((x + 100.0, (above + below) / 2.0));
    assert!(labels.iter().any(|label| label == "Cut"), "{labels:?}");
    assert!(!labels.iter().any(|label| label == "Bold"));
    assert_eq!(page.selected().as_deref(), Some("---"));
}

#[test]
fn a_table_cell_offers_the_clipboard_first() {
    let page = Page::open("| a | b |\n| --- | --- |\n| one | 2 |");
    {
        let mut controller = page.controller.borrow_mut();
        let editor = &mut controller.note_state.draft.as_mut().unwrap().editor;
        let id = editor.blocks()[0].id;
        editor.focus_cell(id, (1, 0), false);
        editor.selected(3, 0);
        controller.show_open_note();
    }
    page.draw();
    on_clipboard("new");
    page.controller.borrow_mut().selection_menu_chosen(0);
    let bridge = page.ui.global::<NotesBridge>();
    assert_eq!(bridge.get_copy_text(), "one");
    // With nothing left to copy, Paste comes first.
    page.controller.borrow_mut().selection_menu_chosen(0);
    page.settle();
    assert!(
        page.markdown().contains("| new | 2 |"),
        "{}",
        page.markdown()
    );
}

#[test]
fn opening_an_untitled_note_leaves_its_title_alone() {
    let draft = Draft::new(&note(sealbook_core::UNTITLED_NOTE_TITLE, "a", "r1"));
    assert_eq!(draft.title, "", "the field shows its placeholder");
    assert!(!draft.dirty());
}

#[test]
fn a_dragged_block_lands_on_the_line_shown_for_it() {
    use slint::Model;

    let page = Page::open("one\n\ntwo\n\nthree");
    page.draw();
    let bridge = page.ui.global::<NotesBridge>();
    let ids: Vec<i32> = bridge.get_note_blocks().iter().map(|row| row.id).collect();
    let middles: Vec<f32> = (0..3).map(|row| page.spot_of(row, 1).1).collect();
    let handle = page.spot_of(0, 0).0 - 15.0;

    page.point_event(Some((handle, middles[0])), true);
    for (y, before) in [
        (middles[1] - 4.0, 0),
        (middles[1] + 6.0, ids[2]),
        (middles[2] - 6.0, ids[2]),
        (middles[2] + 6.0, -1),
        (middles[2] + 150.0, -1),
        (middles[0] + 8.0, 0),
        (middles[1] + 6.0, ids[2]),
    ] {
        page.ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(handle, y),
        });
        page.draw();
        assert_eq!(bridge.get_drop_before(), before, "at {y}: {middles:?}");
    }
    page.point_event(Some((handle, middles[1] + 6.0)), false);
    page.draw();
    assert_eq!(page.markdown(), "two\n\none\n\nthree");
    assert_eq!(bridge.get_dragging(), 0);
}

#[test]
fn the_copy_button_takes_the_whole_code_block() {
    let page = Page::open("before\n\n```rust\nfn main() {}\n\nend\n```");
    page.draw();
    let bridge = page.ui.global::<NotesBridge>();
    let code = slint::Model::row_data(&bridge.get_note_blocks(), 1).unwrap();
    assert_eq!(code.marker, "rust");
    let before = bridge.get_copy_request();
    page.controller.borrow_mut().copy_code(code.id);
    assert_eq!(bridge.get_copy_text(), "fn main() {}\n\nend");
    assert_eq!(bridge.get_copy_request(), before + 1);
}
