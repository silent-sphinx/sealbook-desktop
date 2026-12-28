use std::cell::RefCell;
use std::rc::Rc;

use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::platform::{Key, WindowEvent};

use super::*;
use crate::app::controller::lock_tests::headless_window;
use crate::{AuthBridge, AuthStep, Route, ShellBridge};

/// The window on the notes overview, drawn, with its controller wired.
struct List {
    screen: Rc<MinimalSoftwareWindow>,
    ui: AppWindow,
    controller: Shared,
}

impl List {
    fn open() -> Self {
        Self::with(crate::demo::data())
    }

    fn with(data: crate::demo::DemoData) -> Self {
        let (screen, ui) = headless_window();
        ui.show().unwrap();
        screen.set_size(slint::PhysicalSize::new(1200, 800));
        ui.global::<AuthBridge>().set_step(AuthStep::Main);
        ui.global::<ShellBridge>().set_route(Route::Notes);
        let controller = Rc::new(RefCell::new(Controller::new(
            &ui,
            Source::Demo(Box::new(data)),
            None,
            None,
            crate::contacts::model::ViewState::default(),
            false,
        )));
        crate::app::controller::wire(&ui, &controller);
        controller.borrow_mut().select_notes_view("overview");
        let list = Self {
            screen,
            ui,
            controller,
        };
        list.draw();
        list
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

    fn key(&self, key: impl Into<slint::SharedString>, command: bool) {
        let key: slint::SharedString = key.into();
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
        send(key.clone(), true);
        send(key, false);
        if command {
            send(Key::Control.into(), false);
        }
        self.draw();
    }

    fn pointer(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
        self.draw();
    }

    fn listed(&self) -> Vec<String> {
        self.controller.borrow().note_state.listed.clone()
    }

    fn picked(&self) -> Vec<String> {
        self.controller.borrow().picked_notes()
    }
}

#[test]
fn command_a_selects_every_listed_note_and_escape_clears_them() {
    let list = List::open();
    assert!(list.listed().len() > 2);

    list.key("a", true);
    assert_eq!(list.picked(), list.listed());

    // Pressed again it keeps them all, rather than toggling them off.
    list.key("a", true);
    assert_eq!(list.picked(), list.listed());

    list.key(Key::Escape, false);
    assert!(list.picked().is_empty());
}

#[test]
fn the_new_note_button_adds_a_note_and_its_arrow_offers_an_import() {
    let list = List::open();
    let asked = Rc::new(RefCell::new(Vec::new()));
    let bridge = list.ui.global::<NotesBridge>();
    let log = Rc::clone(&asked);
    bridge.on_new_note(move || log.borrow_mut().push("note"));
    let log = Rc::clone(&asked);
    bridge.on_import_files(move || log.borrow_mut().push("import"));

    let new_note = 750.0;
    let arrow = 816.0;
    list.click(new_note, 24.0);
    assert_eq!(*asked.borrow(), ["note"]);

    // Where each entry sits in the menu under the button.
    for (before, entry) in [(1, 61.0), (2, 93.0)] {
        list.click(arrow, 24.0);
        assert_eq!(asked.borrow().len(), before, "the arrow opens the menu");
        list.click(new_note, entry);
        // The menu answers once it has closed.
        std::thread::sleep(std::time::Duration::from_millis(5));
        list.draw();
    }
    assert_eq!(*asked.borrow(), ["note", "note", "import"]);
}

#[test]
fn a_plain_a_does_not_select() {
    let list = List::open();
    list.key("a", false);
    assert!(list.picked().is_empty());
}

#[test]
fn shift_click_selects_the_run_between_two_notes() {
    let list = List::open();
    let listed = list.listed();
    let mut controller = list.controller.borrow_mut();

    controller.press_note(listed[1].clone(), true, false);
    controller.press_note(listed[3].clone(), false, true);
    assert_eq!(controller.picked_notes(), listed[1..=3]);

    // Back up past the anchor, the run reaches the other way too.
    controller.press_note(listed[0].clone(), false, true);
    assert_eq!(controller.picked_notes(), listed[0..=3]);
}

#[test]
fn shift_click_after_opening_a_note_selects_from_it() {
    let list = List::open();
    let listed = list.listed();
    let mut controller = list.controller.borrow_mut();

    controller.press_note(listed[2].clone(), false, false);
    controller.close_note();
    controller.press_note(listed[0].clone(), false, true);
    assert_eq!(controller.picked_notes(), listed[0..=2]);
}

#[test]
fn dragging_a_picked_note_drags_the_whole_selection() {
    let list = List::open();
    let listed = list.listed();
    let mut controller = list.controller.borrow_mut();
    controller.pick_note(listed[0].clone(), false);
    controller.pick_note(listed[1].clone(), false);

    assert_eq!(controller.start_note_drag(listed[1].clone()), "2 notes");
    assert_eq!(controller.note_state.dragged, listed[0..=1]);

    // A note outside the selection is dragged alone, by its title.
    let title = controller.source.note(&listed[2]).unwrap().title.clone();
    assert_eq!(controller.start_note_drag(listed[2].clone()), title);
    assert_eq!(controller.note_state.dragged, [listed[2].clone()]);
}

#[test]
fn notes_drop_only_on_a_notebook_that_would_move_them() {
    let list = List::open();
    let mut controller = list.controller.borrow_mut();

    controller.start_note_drag("groceries".into());
    assert!(controller.can_drop_notes("teaching"));
    assert!(!controller.can_drop_notes("home"), "already there");
    assert!(!controller.can_drop_notes("no-such-notebook"));
}

#[test]
fn notes_do_not_drop_on_an_archived_notebook() {
    let mut data = crate::demo::data();
    for book in &mut data.notebooks {
        book.archived = book.id == "teaching";
    }
    let list = List::with(data);
    let mut controller = list.controller.borrow_mut();

    controller.start_note_drag("groceries".into());
    assert!(!controller.can_drop_notes("teaching"));
}

#[test]
fn a_note_dragged_onto_a_sidebar_notebook_is_dropped_there() {
    use slint::platform::PointerEventButton;
    use slint::LogicalPosition;

    let list = List::open();
    // Groceries' row in the overview, then Teaching in the sidebar.
    let row = LogicalPosition::new(600.0, 394.0);
    let notebook = LogicalPosition::new(130.0, 208.0);
    let button = PointerEventButton::Left;
    list.pointer(WindowEvent::PointerMoved { position: row });
    list.pointer(WindowEvent::PointerPressed {
        position: row,
        button,
    });
    for step in 1..=10 {
        let at = |from: f32, to: f32| from + (to - from) * step as f32 / 10.0;
        list.pointer(WindowEvent::PointerMoved {
            position: LogicalPosition::new(at(row.x, notebook.x), at(row.y, notebook.y)),
        });
    }

    let bridge = list.ui.global::<crate::DragBridge>();
    assert_eq!(bridge.get_id(), "groceries");
    assert_eq!(bridge.get_label(), "Groceries");
    assert_eq!(bridge.get_target(), "teaching");
    assert_eq!(bridge.get_place(), "sidebar");

    list.pointer(WindowEvent::PointerReleased {
        position: notebook,
        button,
    });
    assert_eq!(bridge.get_id(), "");
    assert!(
        list.controller.borrow().note_state.dragged.is_empty(),
        "the drop was taken"
    );
    assert!(
        list.controller.borrow().note_state.open.is_none(),
        "not opened"
    );
}

#[test]
fn a_notebook_nests_only_where_it_would_move_and_not_inside_itself() {
    let list = List::open();
    let mut controller = list.controller.borrow_mut();

    assert_eq!(controller.start_notebook_drag("home".into()), "Home");
    assert!(controller.can_drop_on_notebook("teaching"));
    assert!(controller.can_drop_on_notebook("seminars"));
    assert!(!controller.can_drop_on_notebook("home"), "into itself");
    assert!(
        !controller.can_drop_on_notebook("top"),
        "already at the top"
    );

    controller.start_notebook_drag("teaching".into());
    assert!(
        !controller.can_drop_on_notebook("seminars"),
        "into its own child"
    );

    controller.start_notebook_drag("seminars".into());
    assert!(
        !controller.can_drop_on_notebook("teaching"),
        "already there"
    );
    assert!(controller.can_drop_on_notebook("home"));
    assert!(controller.can_drop_on_notebook("top"));

    controller.start_notebook_drag(sealbook_core::default_notebook_id());
    assert!(
        !controller.can_drop_on_notebook("home"),
        "the default stays put"
    );
}

#[test]
fn a_notebook_does_not_nest_in_an_archived_one() {
    let mut data = crate::demo::data();
    for book in &mut data.notebooks {
        book.archived = book.id == "teaching";
    }
    let list = List::with(data);
    let mut controller = list.controller.borrow_mut();

    controller.start_notebook_drag("home".into());
    assert!(!controller.can_drop_on_notebook("teaching"));
}

#[test]
fn notes_never_drop_on_the_top_level() {
    let list = List::open();
    let mut controller = list.controller.borrow_mut();
    controller.start_note_drag("groceries".into());
    assert!(!controller.can_drop_on_notebook("top"));
}

#[test]
fn a_sidebar_notebook_dragged_onto_another_is_dropped_there() {
    use slint::platform::PointerEventButton;
    use slint::LogicalPosition;

    let list = List::open();
    // Home, then Teaching, both in the sidebar.
    let home = LogicalPosition::new(130.0, 174.0);
    let teaching = LogicalPosition::new(130.0, 208.0);
    let button = PointerEventButton::Left;
    list.pointer(WindowEvent::PointerMoved { position: home });
    list.pointer(WindowEvent::PointerPressed {
        position: home,
        button,
    });
    for step in 1..=5 {
        list.pointer(WindowEvent::PointerMoved {
            position: LogicalPosition::new(home.x, home.y + 34.0 * step as f32 / 5.0),
        });
    }

    let bridge = list.ui.global::<crate::DragBridge>();
    assert!(bridge.get_container());
    assert_eq!(bridge.get_label(), "Home");
    assert_eq!(bridge.get_target(), "teaching");

    list.pointer(WindowEvent::PointerReleased {
        position: teaching,
        button,
    });
    assert_eq!(bridge.get_id(), "");
    let controller = list.controller.borrow();
    assert!(
        controller.note_state.dragged_notebook.is_none(),
        "the drop was taken"
    );
    assert_eq!(
        controller.note_state.view,
        NotesView::Overview,
        "not opened"
    );
}

#[test]
fn the_default_notebook_does_not_drag() {
    use slint::platform::PointerEventButton;
    use slint::LogicalPosition;

    let list = List::open();
    let default = LogicalPosition::new(130.0, 140.0);
    let button = PointerEventButton::Left;
    list.pointer(WindowEvent::PointerMoved { position: default });
    list.pointer(WindowEvent::PointerPressed {
        position: default,
        button,
    });
    list.pointer(WindowEvent::PointerMoved {
        position: LogicalPosition::new(130.0, 194.0),
    });
    assert_eq!(list.ui.global::<crate::DragBridge>().get_id(), "");
}

#[test]
fn ticking_shows_what_a_full_refresh_would() {
    let list = List::open();
    let listed = list.listed();
    let bridge = list.ui.global::<crate::NotesBridge>();
    let shown = || {
        let rows: Vec<_> = slint::Model::iter(&bridge.get_rows()).collect();
        (rows, bridge.get_selected_count())
    };
    let mut controller = list.controller.borrow_mut();

    controller.pick_note(listed[1].clone(), false);
    controller.pick_note(listed[3].clone(), true);
    let ticked = shown();
    assert_eq!(ticked.0.iter().filter(|row| row.picked).count(), 3);
    assert_eq!(ticked.1, 3);
    controller.refresh_notes();
    assert_eq!(shown(), ticked);

    controller.clear_note_selection();
    assert!(shown().0.iter().all(|row| !row.picked));
    assert_eq!(shown().1, 0);
}

/// Enough notes that most are off screen, named in the order they are listed.
fn many_notes() -> List {
    let mut data = crate::demo::data();
    let one = data.notes[0].clone();
    data.notes = (0..2000)
        .map(|at| CoreNote {
            id: format!("note-{at}"),
            title: format!("Note {at:04}"),
            updated_at: None,
            created_at: None,
            ..one.clone()
        })
        .collect();
    let list = List::with(data);
    list.controller.borrow_mut().pick_note_sort(3);
    list.draw();
    list
}

impl List {
    fn click(&self, x: f32, y: f32) {
        use slint::platform::PointerEventButton;
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        self.pointer(WindowEvent::PointerMoved { position });
        self.pointer(WindowEvent::PointerPressed { position, button });
        self.pointer(WindowEvent::PointerReleased { position, button });
    }

    fn scroll(&self, x: f32, y: f32, by: f32) {
        self.pointer(WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(x, y),
            delta_x: 0.0,
            delta_y: by,
        });
    }

    fn open_id(&self) -> Option<String> {
        self.controller.borrow().note_state.open.clone()
    }
}

#[test]
fn a_click_opens_the_note_under_it_however_far_the_list_is_scrolled() {
    let list = many_notes();
    // The rows start at 184, under the notebooks.
    list.scroll(600.0, 500.0, -60.0 * 1000.0);
    list.click(600.0, 214.0);
    assert_eq!(list.open_id().as_deref(), Some("note-1000"));
}

#[test]
fn the_list_stays_beside_an_open_note_and_opens_others() {
    let list = List::open();
    let listed = list.listed();
    list.click(600.0, 214.0);
    assert_eq!(list.open_id(), Some(listed[0].clone()));

    // The rows now start under the header.
    list.click(450.0, 48.0 + 90.0);
    assert_eq!(list.open_id(), Some(listed[1].clone()));

    // With the list put away the same place is in the note.
    list.controller.borrow_mut().toggle_note_expanded();
    list.draw();
    list.click(450.0, 78.0);
    assert_eq!(list.open_id(), Some(listed[1].clone()));
}

#[test]
fn a_note_opened_from_elsewhere_is_scrolled_to_in_the_list() {
    let list = many_notes();
    list.controller.borrow_mut().focus_note("note-1500".into());
    list.draw();
    // It is last in sight, as it was below what was shown.
    list.click(450.0, 800.0 - 90.0);
    assert_eq!(list.open_id().as_deref(), Some("note-1499"));
}

#[test]
fn a_notebook_closed_in_the_sidebar_stays_closed_until_another_is_viewed() {
    let list = List::open();
    let bridge = list.ui.global::<crate::NotesBridge>();
    let listed = || slint::Model::iter(&bridge.get_notebooks()).any(|book| book.id == "seminars");
    let mut controller = list.controller.borrow_mut();
    assert!(!listed());

    controller.select_notes_view("teaching");
    assert!(listed());
    controller.toggle_notebook_expanded("teaching");
    assert!(!listed());
    controller.refresh_notes();
    assert!(!listed());

    controller.select_notes_view("seminars");
    assert!(listed());
}

#[test]
fn the_open_note_says_where_it_is_and_moves_by_notebook() {
    let list = List::open();
    let bridge = list.ui.global::<crate::NotesBridge>();
    let mut controller = list.controller.borrow_mut();
    controller.open_note(crate::demo::DEMO_NOTE.into());

    assert_eq!(bridge.get_note_notebook(), "Seminars");
    let crumbs: Vec<_> = slint::Model::iter(&bridge.get_note_crumbs())
        .map(|crumb| crumb.name.to_string())
        .collect();
    assert_eq!(crumbs, ["Teaching"]);
    let current: Vec<_> = slint::Model::iter(&bridge.get_note_move_choices())
        .filter(|choice| choice.current)
        .map(|choice| choice.key.to_string())
        .collect();
    assert_eq!(current, ["seminars"]);
}

#[test]
fn a_notebook_search_is_widened_from_the_box_and_goes_on_taking_text() {
    let list = List::open();
    let bridge = list.ui.global::<NotesBridge>();
    list.controller.borrow_mut().select_notes_view("teaching");
    // Lets the box finish widening.
    let settle = || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        list.draw();
    };
    settle();

    list.click(800.0, 24.0);
    settle();
    list.key("t", false);
    settle();
    assert_eq!(bridge.get_query(), "t");
    assert_eq!(list.listed(), ["reading-list", "office-hours"]);

    list.click(640.0, 24.0);
    // The window reports a click on the menu as one outside the box.
    let shell = list.ui.global::<ShellBridge>();
    shell.set_click_x(660.0);
    shell.set_click_y(61.0);
    shell.set_click_count(shell.get_click_count() + 1);
    list.click(660.0, 61.0);
    settle();
    assert!(bridge.get_search_everywhere(), "the menu should be pressed");
    assert_eq!(
        list.listed(),
        [
            crate::demo::DEMO_NOTE,
            "reading-list",
            "office-hours",
            "groceries"
        ]
    );

    list.key("h", false);
    assert_eq!(bridge.get_query(), "th");
}
