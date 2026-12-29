//! What is left on screen once the vault locks. The next unlock may be of
//! another account, so nothing may carry over.

use std::cell::RefCell;
use std::rc::Rc;

use sealbook_vault::VaultEvent;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Clipboard, Platform, WindowAdapter};
use slint::Rgb8Pixel;
use slint::{ComponentHandle, Model, ModelRc};

use super::*;
use crate::contacts::edit::Relation;
use crate::{AuthStep, BannerKind, BookmarksBridge, DialogBridge, DialogOwner, NoticeTone};

/// A platform with no screen, so the real window can be built in a test.
struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }

    fn clipboard_text(&self, clipboard: Clipboard) -> Option<String> {
        CLIPBOARD
            .with_borrow(Clone::clone)
            .filter(|_| clipboard == Clipboard::DefaultClipboard)
    }

    fn set_clipboard_text(&self, text: &str, clipboard: Clipboard) {
        if clipboard == Clipboard::DefaultClipboard {
            CLIPBOARD.set(Some(text.into()));
        }
    }

    fn duration_since_start(&self) -> std::time::Duration {
        STARTED.with(std::time::Instant::elapsed) + SKIPPED.get()
    }
}

thread_local! {
    /// What a test's paste finds, and its copy leaves.
    pub(super) static CLIPBOARD: RefCell<Option<String>> = const { RefCell::new(None) };
    static STARTED: std::time::Instant = std::time::Instant::now();
    /// How far tests have moved the headless window's time ahead of the real clock.
    static SKIPPED: std::cell::Cell<std::time::Duration> =
        const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

/// Moves the headless window's time on and fires the timers that fall due.
pub(crate) fn advance_time(by: std::time::Duration) {
    SKIPPED.set(SKIPPED.get() + by);
    slint::platform::update_timers_and_animations();
}

pub(crate) fn headless_window() -> (Rc<MinimalSoftwareWindow>, AppWindow) {
    let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    // Slint keeps the platform per thread, and each test has its own.
    slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
    let ui = AppWindow::new().unwrap();
    crate::notes::layout::use_bundled_mono();
    (screen, ui)
}

#[test]
fn nothing_pops_up_over_the_lock_screen() {
    const WIDTH: usize = 1200;
    const HEIGHT: usize = 800;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    let picture = || {
        let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
        screen.request_redraw();
        assert!(screen.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, WIDTH);
        }));
        pixels
    };
    ui.global::<AuthBridge>().set_step(AuthStep::Unlock);
    let before = picture();

    // A task that finishes after the lock still raises its message.
    toast(&ui.as_weak(), "Saved passport.pdf", NoticeTone::Success);

    assert!(picture() == before);
}

#[test]
fn the_banner_is_an_error_only_when_a_check_failed_or_sync_was_halted() {
    let (_screen, ui) = headless_window();
    let shell = ui.global::<ShellBridge>();
    for (kind, tone) in [
        (BannerKind::Offline, NoticeTone::Warning),
        (BannerKind::SignIn, NoticeTone::Warning),
        (BannerKind::Rotation, NoticeTone::Warning),
        (BannerKind::Halted, NoticeTone::Error),
        (BannerKind::Untrusted, NoticeTone::Error),
    ] {
        shell.set_banner_kind(kind);
        assert_eq!(shell.get_banner_tone(), tone, "{kind:?}");
    }
}

fn type_text(ui: &AppWindow, text: impl Into<slint::SharedString>) {
    use slint::platform::WindowEvent;
    let text = text.into();
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

/// The lock screen as it is a moment after it appears.
fn lock_screen() -> (Rc<MinimalSoftwareWindow>, AppWindow) {
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(1200, 800));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));
    ui.global::<AuthBridge>().set_step(AuthStep::Unlock);
    draw(&screen);
    advance_time(std::time::Duration::from_millis(50));
    (screen, ui)
}

pub(crate) fn draw(screen: &MinimalSoftwareWindow) {
    let mut pixels = vec![Rgb8Pixel::default(); 1200 * 800];
    screen.request_redraw();
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, 1200);
    });
}

#[test]
fn the_password_can_be_typed_as_soon_as_the_app_locks() {
    let (screen, ui) = lock_screen();
    let auth = ui.global::<AuthBridge>();
    let sent = Rc::new(RefCell::new(Vec::new()));
    auth.on_unlock({
        let sent = sent.clone();
        move |_, _, password| sent.borrow_mut().push(password.to_string())
    });

    type_text(&ui, "a");
    type_text(&ui, slint::platform::Key::Return);
    assert_eq!(*sent.borrow(), ["a"]);

    // A refused password can be corrected without reaching for the mouse.
    auth.set_busy(true);
    draw(&screen);
    auth.set_busy(false);
    auth.set_error("That password is not right. Try again.".into());
    draw(&screen);
    type_text(&ui, "b");
    type_text(&ui, slint::platform::Key::Return);
    assert_eq!(*sent.borrow(), ["a", "ab"]);
}

#[test]
fn the_lock_screen_buttons_work_from_the_keyboard() {
    let (_screen, ui) = lock_screen();
    let auth = ui.global::<AuthBridge>();
    let shown = Rc::new(RefCell::new(Vec::new()));
    auth.on_show_step({
        let shown = shown.clone();
        move |step| shown.borrow_mut().push(step)
    });

    // Past the show and unlock buttons inside the field.
    for _ in 0..3 {
        type_text(&ui, slint::platform::Key::Tab);
    }
    type_text(&ui, slint::platform::Key::Return);

    assert_eq!(*shown.borrow(), [AuthStep::Recover]);
}

#[test]
fn locking_leaves_nothing_open_for_the_next_unlock() {
    let (_screen, ui) = headless_window();
    let mut controller = Controller::new(
        &ui,
        Source::Live(Default::default()),
        None,
        None,
        ViewState::default(),
        false,
    );
    let contacts = ui.global::<ContactsBridge>();
    let dialog = ui.global::<DialogBridge>();
    let calendar = ui.global::<CalendarBridge>();
    let shell = ui.global::<ShellBridge>();

    ui.set_search_text("Ada".into());
    controller.picker = Some((Relation::Friends, "Ada".into()));
    contacts.set_picker_open(true);
    contacts.set_picker_rows(ModelRc::new(VecModel::from(vec![Default::default()])));
    contacts.set_book_editor_open(true);
    contacts.set_book_editor_name("Family".into());
    contacts.set_trash_book_name("Family".into());
    controller.book_to_trash = Some("book".into());
    controller.pending_trash = Some("card".into());
    controller.pending_nav = Some(Nav::Contact("card".into()));
    controller.duplicates.apart.insert(("a".into(), "b".into()));
    contacts.set_duplicates_open(true);
    contacts.set_duplicate_reason("Same email.".into());
    dialog.set_confirm_owner(DialogOwner::Bookmarks);
    dialog.set_confirm_body("Delete \"Bank\" for good?".into());
    dialog.set_colour_owner(DialogOwner::Tasks);
    calendar.set_editor_open(true);
    calendar.set_editor_name("Health".into());
    calendar.set_search_query("dentist".into());
    toast(&ui.as_weak(), "Saved passport.pdf", NoticeTone::Success);
    ui.global::<crate::SettingsBridge>()
        .set_modal(crate::SettingsModal::Confirm);
    assert!(ui.get_dialog_showing());

    controller.on_vault_event(VaultEvent::Locked);

    assert!(!ui.get_dialog_showing());
    assert_eq!(ui.get_search_text(), "");
    assert!(controller.picker.is_none());
    assert_eq!(slint::Model::row_count(&contacts.get_picker_rows()), 0);
    assert_eq!(contacts.get_book_editor_name(), "");
    assert_eq!(contacts.get_trash_book_name(), "");
    assert!(controller.book_to_trash.is_none());
    assert!(controller.pending_trash.is_none());
    assert!(controller.pending_nav.is_none());
    assert!(!contacts.get_duplicates_open());
    assert_eq!(contacts.get_duplicate_reason(), "");
    assert!(controller.duplicates.apart.is_empty());
    assert_eq!(dialog.get_confirm_body(), "");
    assert_eq!(calendar.get_editor_name(), "");
    assert_eq!(calendar.get_search_query(), "");
    assert_eq!(shell.get_toast_text(), "");
}

#[test]
fn the_rail_can_be_used_with_the_keyboard() {
    use slint::platform::Key;
    use slint::platform::WindowEvent;
    use slint::SharedString;

    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(1200, 800));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    let shell = ui.global::<ShellBridge>();
    shell.set_route(Route::Settings);
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut vec![Rgb8Pixel::default(); 1200 * 800], 1200);
    });
    let press = |text: SharedString| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };

    // Tab walks the screen's controls and then the rail's, and Space presses
    // the one that has the keyboard. A few controls sit before the rail.
    for _ in 0..10 {
        press(Key::Tab.into());
        press(" ".into());
        if shell.get_route() == Route::Overview {
            return;
        }
    }
    panic!("the rail's Overview button was not reached with Tab");
}

pub(super) fn bare_controller(ui: &AppWindow) -> Controller {
    Controller::new(
        ui,
        Source::Live(Default::default()),
        None,
        None,
        ViewState::default(),
        false,
    )
}

#[test]
fn only_forms_with_something_typed_are_kept() {
    use crate::contacts::edit::Editing as ContactForm;
    use crate::tasks::form::{Editing as TaskForm, Values};

    let (_screen, ui) = headless_window();
    let mut controller = bare_controller(&ui);

    controller.editing = Some(ContactForm::create("card", "book"));
    assert!(controller.unsaved_drafts().is_empty(), "a blank card");

    controller.editing.as_mut().unwrap().draft.name = "Ada".into();
    assert_eq!(
        controller.unsaved_drafts().contact.unwrap().draft.name,
        "Ada"
    );

    controller.restore_task_form(TaskForm::new(Values::default()));
    assert!(
        controller.unsaved_drafts().task.is_none(),
        "an untouched form"
    );
}

#[test]
fn kept_forms_open_again_and_say_so() {
    use crate::app::drafts::{ContactDraft, Drafts};

    let (_screen, ui) = headless_window();
    let mut controller = bare_controller(&ui);
    ui.global::<ShellBridge>().set_route(Route::Overview);

    controller.restore_drafts(Drafts {
        contact: Some(ContactDraft {
            id: "card".into(),
            is_new: true,
            draft: sealbook_core::CoreContactDraft {
                name: "Ada".into(),
                ..Default::default()
            },
        }),
        ..Default::default()
    });

    assert_eq!(controller.editing.as_ref().unwrap().draft.name, "Ada");
    assert_eq!(ui.global::<ShellBridge>().get_route(), Route::Contacts);
    assert_eq!(
        ui.global::<ShellBridge>().get_toast_text(),
        "Restored a form you had not saved."
    );
}

#[test]
fn locking_asks_again_for_kept_forms_at_the_next_unlock() {
    let (_screen, ui) = headless_window();
    let mut controller = bare_controller(&ui);
    controller.drafts_checked = true;

    controller.on_vault_event(VaultEvent::Locked);

    assert!(!controller.drafts_checked);
}

#[test]
fn a_bookmark_pane_is_kept_only_with_something_typed_and_opens_again() {
    use crate::app::drafts::{BookmarkDraft, Drafts};
    use crate::bookmarks::model::Form;
    use crate::{BookmarkForm, BookmarksBridge};

    let (_screen, ui) = headless_window();
    let mut controller = bare_controller(&ui);
    ui.global::<ShellBridge>().set_route(Route::Overview);
    let bridge = ui.global::<BookmarksBridge>();

    controller.new_bookmark();
    assert!(controller.unsaved_bookmark_form().is_none(), "a blank pane");

    bridge.set_typing(BookmarkForm {
        url: "https://example.com".into(),
        ..Default::default()
    });
    assert_eq!(
        controller.unsaved_bookmark_form().unwrap().form.url,
        "https://example.com"
    );

    controller.discard_bookmark_pane();
    assert!(
        controller.unsaved_bookmark_form().is_none(),
        "a closed pane"
    );

    controller.restore_drafts(Drafts {
        bookmark: Some(BookmarkDraft {
            id: String::new(),
            form: Form {
                url: "https://kept.example".into(),
                collection_id: "default".into(),
                ..Default::default()
            },
        }),
        ..Default::default()
    });
    assert_eq!(bridge.get_detail().url, "https://kept.example");
    assert!(bridge.get_creating());
    assert_eq!(ui.global::<ShellBridge>().get_route(), Route::Bookmarks);
}

#[test]
fn the_bookmark_pane_mirrors_its_fields_to_the_bridge() {
    use crate::{BookmarkForm, BookmarksBridge};

    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(1200, 800));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    let mut controller = bare_controller(&ui);
    ui.global::<ShellBridge>().set_route(Route::Bookmarks);
    controller.new_bookmark();
    let bridge = ui.global::<BookmarksBridge>();
    let mut pixels = vec![Rgb8Pixel::default(); 1200 * 800];
    let mut draw = || {
        for _ in 0..3 {
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, 1200);
            });
        }
    };
    // The pane has mounted before its fields change, as it has when someone types.
    draw();
    bridge.set_detail(BookmarkForm {
        url: "https://loaded.example".into(),
        ..Default::default()
    });
    bridge.set_detail_revision(bridge.get_detail_revision() + 1);
    draw();

    assert_eq!(bridge.get_typing().url, "https://loaded.example");

    // Leaving the screen and coming back keeps what was typed.
    ui.global::<ShellBridge>().set_route(Route::Overview);
    draw();
    ui.global::<ShellBridge>().set_route(Route::Bookmarks);
    draw();
    assert_eq!(bridge.get_typing().url, "https://loaded.example");
}

#[test]
fn a_reminder_clicked_while_locked_opens_after_the_unlock() {
    let (_screen, ui) = headless_window();
    let mut controller = bare_controller(&ui);
    let shell = ui.global::<ShellBridge>();
    shell.set_route(Route::Overview);

    controller.reminder_clicked("event".into());
    assert_eq!(shell.get_route(), Route::Overview, "nothing opens locked");

    controller.reminders.unlocked();
    controller.open_pending_reminder();
    assert_eq!(shell.get_route(), Route::Calendar);

    shell.set_route(Route::Overview);
    controller.open_pending_reminder();
    assert_eq!(shell.get_route(), Route::Overview, "a click is used once");
}

#[test]
fn a_reminder_clicked_long_ago_is_not_opened_at_the_next_unlock() {
    let (_screen, ui) = headless_window();
    let mut controller = bare_controller(&ui);
    let shell = ui.global::<ShellBridge>();
    shell.set_route(Route::Overview);

    controller.reminder_clicked("event".into());
    let Some((_, at)) = controller.reminders.clicked.as_mut() else {
        panic!("the click was not kept");
    };
    *at -= std::time::Duration::from_secs(11 * 60);
    controller.reminders.unlocked();
    controller.open_pending_reminder();

    assert_eq!(shell.get_route(), Route::Overview);
}

#[test]
fn the_link_picker_shows_several_contacts_at_once() {
    use crate::{ContactRow, ContactsBridge};
    use slint::platform::{PointerEventButton, WindowEvent};

    const WIDTH: usize = 1200;
    const HEIGHT: usize = 800;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    let bridge = ui.global::<ContactsBridge>();
    let rows: Vec<ContactRow> = (0..20)
        .map(|n| ContactRow {
            id: n.to_string().into(),
            name: format!("Contact {n}").into(),
            ..Default::default()
        })
        .collect();
    bridge.set_picker_rows(ModelRc::new(VecModel::from(rows)));
    bridge.set_picker_open(true);
    let picked: Rc<RefCell<Vec<String>>> = Rc::default();
    let log = picked.clone();
    bridge.on_link_to(move |id| log.borrow_mut().push(id.into()));

    let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
        screen.request_redraw();
        screen.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, WIDTH);
        });
    }

    // Down the middle of the card, pressing whatever is there.
    for y in (0..HEIGHT).step_by(20) {
        let position = slint::LogicalPosition::new(WIDTH as f32 / 2.0, y as f32);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
    }

    let mut reached = picked.borrow().clone();
    reached.dedup();
    assert!(reached.len() >= 5, "only {reached:?} could be pressed");
}

#[test]
fn a_long_contact_name_is_shown_whole_in_the_smallest_window() {
    use crate::{ContactDetail, ContactsBridge};

    const WIDTH: usize = 1100;
    const HEIGHT: usize = 640;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Contacts);
    let bridge = ui.global::<ContactsBridge>();
    bridge.set_has_detail(true);

    let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    let mut picture = |name: &str| {
        bridge.set_detail(ContactDetail {
            id: "one".into(),
            name: name.into(),
            ..Default::default()
        });
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, WIDTH);
            });
        }
        pixels.clone()
    };

    // Cut short, the two would look the same.
    assert!(
        picture("Alexandra Marshall-Reed") != picture("Alexandra Marshall-Reef"),
        "the end of the name is cut off"
    );
}

#[test]
fn the_two_row_edit_header_stays_at_the_top_of_the_pane() {
    use crate::{ContactDetail, ContactsBridge};
    use slint::platform::{PointerEventButton, WindowEvent};

    const WIDTH: usize = 1100;
    const HEIGHT: usize = 640;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Contacts);
    let bridge = ui.global::<ContactsBridge>();
    bridge.set_has_detail(true);
    bridge.set_editing(true);
    bridge.set_detail(ContactDetail {
        id: "one".into(),
        name: "Alexandra Marshall-Reed".into(),
        ..Default::default()
    });
    let cancelled = Rc::new(std::cell::Cell::new(false));
    let seen = cancelled.clone();
    bridge.on_cancel_edit(move || seen.set(true));

    let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    screen.request_redraw();
    screen.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, WIDTH);
    });

    let position = slint::LogicalPosition::new(974.0, 72.0);
    let button = PointerEventButton::Left;
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed { position, button },
        WindowEvent::PointerReleased { position, button },
    ] {
        ui.window().dispatch_event(event);
    }
    assert!(cancelled.get(), "Cancel is not at the top of the pane");
}

#[test]
fn dragging_near_the_bottom_edge_scrolls_the_bookmark_list() {
    use crate::BookmarkRow;

    const WIDTH: usize = 1200;
    const HEIGHT: usize = 800;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Bookmarks);
    let bridge = ui.global::<BookmarksBridge>();
    let rows: Vec<BookmarkRow> = (0..60)
        .map(|n| BookmarkRow {
            title: format!("Bookmark {n}").into(),
            ..Default::default()
        })
        .collect();
    bridge.set_rows(ModelRc::new(VecModel::from(rows)));

    let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    let mut picture = || {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, WIDTH);
            });
        }
        // The columns left of the pointer, clear of the label that follows it.
        pixels
            .chunks(WIDTH)
            .flat_map(|line| line[..650].to_vec())
            .collect::<Vec<_>>()
    };
    let top = picture();

    // Held in the middle of the list, nothing moves.
    let drag = ui.global::<crate::DragBridge>();
    drag.set_source(crate::DragSource::Bookmarks);
    drag.set_x(700.0);
    drag.set_y(400.0);
    drag.set_id("row".into());
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(picture() == top, "the middle is not an edge");

    // Held at the bottom edge, the list moves.
    drag.set_y(HEIGHT as f32 - 4.0);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(picture() != top, "the list should have scrolled");

    // Dropped, it stays where it is.
    drag.set_id("".into());
    let stopped = picture();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(picture() == stopped, "scrolling stops with the drag");
}

#[test]
fn the_bookmark_list_has_the_keyboard_on_arrival_and_scrolls_to_its_row() {
    use crate::BookmarkRow;
    use slint::platform::{Key, WindowEvent};
    use slint::Model;

    const WIDTH: usize = 1200;
    const HEIGHT: usize = 800;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Bookmarks);
    let bridge = ui.global::<BookmarksBridge>();
    let rows = Rc::new(VecModel::from(
        (0..60)
            .map(|n| BookmarkRow {
                title: format!("Bookmark {n}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    bridge.set_rows(ModelRc::from(rows.clone()));
    let heard: Rc<RefCell<Vec<String>>> = Rc::default();
    let log = heard.clone();
    bridge.on_move_cursor(move |delta| log.borrow_mut().push(format!("move {delta}")));
    let log = heard.clone();
    bridge.on_open_cursor(move || log.borrow_mut().push("open".into()));
    let log = heard.clone();
    bridge.on_press_cursor(move || log.borrow_mut().push("press".into()));
    let log = heard.clone();
    bridge.on_enter_list(move || log.borrow_mut().push("enter".into()));

    let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    let mut picture = || {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, WIDTH);
            });
        }
        pixels.clone()
    };
    let top = picture();

    for key in [Key::DownArrow, Key::UpArrow, Key::Return, Key::Space] {
        let text: slint::SharedString = key.into();
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
    assert_eq!(*heard.borrow(), ["move 1", "move -1", "open", "press"]);

    // Down from the search field enters the list, and the next Down moves in it.
    heard.borrow_mut().clear();
    let position = slint::LogicalPosition::new(1000.0, 24.0);
    let button = slint::platform::PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    picture();
    let press = |key: Key| {
        let text: slint::SharedString = key.into();
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    };
    press(Key::Space);
    assert!(
        heard.borrow().is_empty(),
        "the search field has the keyboard"
    );
    press(Key::DownArrow);
    press(Key::DownArrow);
    assert_eq!(*heard.borrow(), ["enter", "move 1"]);

    let mut far = rows.row_data(50).unwrap();
    far.current = true;
    rows.set_row_data(50, far);
    assert!(picture() != top, "the list should have scrolled to the row");
}

#[test]
fn dragging_near_the_bottom_edge_scrolls_the_task_list() {
    use crate::{TaskRow, TasksBridge};

    const WIDTH: usize = 1200;
    const HEIGHT: usize = 800;
    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(WIDTH as u32, HEIGHT as u32));
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    ui.global::<ShellBridge>().set_route(Route::Tasks);
    let bridge = ui.global::<TasksBridge>();
    let rows: Vec<TaskRow> = (0..60)
        .map(|n| TaskRow {
            title: format!("Task {n}").into(),
            ..Default::default()
        })
        .collect();
    bridge.set_rows(ModelRc::new(VecModel::from(rows)));

    let mut pixels = vec![Rgb8Pixel::default(); WIDTH * HEIGHT];
    let mut picture = || {
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, WIDTH);
            });
        }
        pixels
            .chunks(WIDTH)
            .flat_map(|line| line[..650].to_vec())
            .collect::<Vec<_>>()
    };
    picture();

    // A drop strip opens above the list, so the held picture is the baseline.
    let drag = ui.global::<crate::DragBridge>();
    drag.set_source(crate::DragSource::Tasks);
    drag.set_x(700.0);
    drag.set_y(400.0);
    drag.set_id("task".into());
    std::thread::sleep(std::time::Duration::from_millis(100));
    let top = picture();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(picture() == top, "the middle is not an edge");

    drag.set_y(HEIGHT as f32 - 4.0);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(picture() != top, "the list should have scrolled");
}

#[test]
fn previewing_an_accent_shows_it_until_the_pointer_leaves() {
    use crate::Theme;

    let (_screen, ui) = headless_window();
    let controller = Controller::new(
        &ui,
        Source::Demo(Box::new(crate::demo::data())),
        None,
        None,
        ViewState::default(),
        false,
    );
    let theme = ui.global::<Theme>();
    controller.preview_accent("");
    let chosen = theme.get_accent();
    let other = ["rose", "green", "amber"]
        .into_iter()
        .find(|key| {
            controller.preview_accent(key);
            theme.get_accent() != chosen
        })
        .expect("an accent that differs from the chosen one");
    controller.preview_accent(other);
    assert_ne!(theme.get_accent(), chosen);
    controller.preview_accent("");
    assert_eq!(theme.get_accent(), chosen);
}

#[test]
fn setup_comes_back_after_a_lock_until_it_is_skipped() {
    let (_screen, ui) = headless_window();
    let root = std::env::temp_dir().join(format!("sealbook-setup-lock-{}", std::process::id()));
    let account = AccountEntry {
        account_id: new_id().parse().unwrap(),
        server: "https://vault.example".into(),
        username: "ada".into(),
    };
    std::fs::create_dir_all(sealbook_vault::store::Store::account_dir(
        &root,
        account.account_id,
    ))
    .unwrap();
    let mut controller = Controller::new(
        &ui,
        Source::Live(Default::default()),
        None,
        Some(root.clone()),
        ViewState::default(),
        false,
    );
    controller.account = Some(account.clone());
    let setup = ui.global::<crate::OnboardingBridge>();

    controller.offer_onboarding();
    assert!(!setup.get_open());

    crate::onboarding::mark(&root, &account).unwrap();
    controller.offer_onboarding();
    assert!(setup.get_open());

    controller.on_vault_event(VaultEvent::Locked);
    assert!(!setup.get_open());
    assert!(crate::onboarding::is_pending(&root, &account));

    controller.account = Some(account.clone());
    controller.offer_onboarding();
    onboarding::wire(&ui, &Rc::new(RefCell::new(controller)));
    setup.invoke_skip();
    assert!(!setup.get_open());
    assert!(!crate::onboarding::is_pending(&root, &account));

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_plain_settings_file_cannot_change_what_the_vault_holds() {
    use crate::app::device_settings::DeviceSettings;

    let (_screen, ui) = headless_window();
    let root = std::env::temp_dir().join(format!("sealbook-sealed-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut controller = Controller::new(
        &ui,
        Source::Live(Default::default()),
        None,
        Some(root.clone()),
        ViewState::default(),
        false,
    );
    controller.configure_device(ThemeMode::Dark, false, None);
    let mut sealed = DeviceSettings::default();
    sealed.device.auto_lock_minutes = Some(5);
    sealed.device.chat_keep_downloaded = false;
    sealed.calendar.week_start = 1;
    let plain = root.join("device-prefs.json");
    std::fs::write(&plain, r#"{"theme":"dark","autoLockMinutes":null}"#).unwrap();

    controller.on_vault_event(VaultEvent::DeviceSettings(Some(sealed.to_bytes())));

    assert_eq!(controller.prefs, sealed.device);
    assert_eq!(controller.calendar.prefs, sealed.calendar);
    let shell = ui.global::<ShellBridge>();
    let label = shell
        .get_auto_lock_labels()
        .row_data(shell.get_auto_lock_index() as usize);
    assert_eq!(label.as_deref(), Some("5 min"));
    assert_eq!(
        std::fs::read_to_string(&plain).unwrap(),
        r#"{"theme":"dark"}"#
    );

    // Another account opens, with nothing sealed yet.
    controller.on_vault_event(VaultEvent::Locked);
    controller.on_vault_event(VaultEvent::DeviceSettings(None));
    assert_eq!(controller.prefs, DevicePrefs::default());
    assert_eq!(controller.calendar.prefs, Default::default());
    assert_eq!(controller.theme_mode, ThemeMode::Dark);

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn locking_keeps_the_name_the_lock_screen_shows() {
    let (_screen, ui) = headless_window();
    let root = std::env::temp_dir().join(format!("sealbook-name-lock-{}", std::process::id()));
    let account = AccountEntry {
        account_id: new_id().parse().unwrap(),
        server: "https://vault.example".into(),
        username: "ada".into(),
    };
    std::fs::create_dir_all(sealbook_vault::store::Store::account_dir(
        &root,
        account.account_id,
    ))
    .unwrap();
    std::fs::write(
        root.join("accounts.json"),
        serde_json::to_vec(&[&account]).unwrap(),
    )
    .unwrap();
    let mut controller = Controller::new(
        &ui,
        Source::Live(Default::default()),
        None,
        Some(root.clone()),
        ViewState::default(),
        false,
    );
    controller.account = Some(account.clone());
    let auth = ui.global::<AuthBridge>();

    controller.on_vault_event(VaultEvent::Locked);
    assert_eq!(auth.get_shown_name(), "ada");
    assert_eq!(auth.get_initial(), "A");

    crate::auth::lock_name::turn_on(&root, &account, Some("Grace Hopper")).unwrap();
    controller.on_vault_event(VaultEvent::Locked);
    controller.update_lock_name();
    controller.on_vault_event(VaultEvent::Locked);
    assert_eq!(auth.get_shown_name(), "Grace Hopper");
    assert_eq!(auth.get_initial(), "GH");
    assert_eq!(auth.get_username_hint(), "ada");

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn setup_takes_typed_names_and_closes_on_escape() {
    use slint::platform::{Key, WindowEvent};

    let (screen, ui) = headless_window();
    ui.show().unwrap();
    screen.set_size(slint::PhysicalSize::new(1200, 800));
    let draw = || {
        let mut pixels = vec![Rgb8Pixel::default(); 1200 * 800];
        slint::platform::update_timers_and_animations();
        screen.request_redraw();
        screen.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, 1200);
        });
    };
    let press = |text: SharedString| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
        draw();
    };
    let controller = Rc::new(RefCell::new(Controller::new(
        &ui,
        Source::Live(Default::default()),
        None,
        None,
        ViewState::default(),
        false,
    )));
    onboarding::wire(&ui, &controller);
    ui.global::<AuthBridge>().set_step(AuthStep::Main);
    controller.borrow_mut().open_onboarding();
    let setup = ui.global::<crate::OnboardingBridge>();
    for _ in 0..3 {
        setup.invoke_next();
        draw();
    }

    setup.invoke_add_name("contacts".into());
    draw();
    for letter in "Family".chars() {
        press(letter.to_string().into());
    }
    press(Key::Return.into());
    for letter in "Work".chars() {
        press(letter.to_string().into());
    }
    let names = || {
        let section = setup.get_sections().row_data(0).unwrap();
        section.names.iter().collect::<Vec<_>>()
    };
    // Rows are pushed when one is added or removed, which is what reads back the typing.
    setup.invoke_add_name("contacts".into());
    draw();
    assert_eq!(names(), ["Family", "Work", ""]);

    press(Key::Escape.into());
    assert!(!setup.get_open());
}
