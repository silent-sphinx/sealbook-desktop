// A release build on Windows is a windowed app, with no console behind it.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
mod auth;
mod bookmarks;
mod calendar;
mod chats;
mod contacts;
mod demo;
mod display;
mod drive;
mod external_links;
mod files;
mod images;
mod isolate;
mod media;
mod memory;
mod notes;
mod onboarding;
mod overview;
mod recovery;
mod search;
mod settings;
mod tasks;
mod version;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use app::controller::{self, Controller, Source};
use app::idle;
use app::prefs::DevicePrefs;
use app::theme;
use contacts::model::{View, ViewState};
use sealbook_core::CoreDeviceKind;
use sealbook_vault::{store, Timing, VaultConfig, VaultHandle};

slint::include_modules!();

#[global_allocator]
static ALLOCATOR: memory::WipeOnFree = memory::WipeOnFree(std::alloc::System);

const ACCOUNT_INITIAL: &str = "A";

fn flag(name: &str) -> bool {
    std::env::args().skip(1).any(|arg| arg == name)
}

fn flag_value(name: &str) -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next().map(Into::into);
        }
    }
    None
}

/// The exit code, if the app was started to decode for another copy of itself.
fn run_as_helper() -> Option<i32> {
    let flag = std::env::args_os().nth(1)?;
    match flag.to_str()? {
        media::HELPER_FLAG => Some(media::decode_helper()),
        images::HELPER_FLAG => Some(images::decode_helper(false)),
        images::RAW_HELPER_FLAG => Some(images::decode_helper(true)),
        _ => None,
    }
}

fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

fn main() -> Result<(), slint::PlatformError> {
    // First, so that a helper reads no settings and starts no window.
    if let Some(code) = run_as_helper() {
        std::process::exit(code);
    }
    // Idle detection reads winit's events, so the backend is chosen explicitly.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;
    let ui = AppWindow::new()?;
    notes::layout::use_bundled_mono();
    ui.global::<AppInfo>().set_version(version::VERSION.into());
    let system_dark = theme::system_is_dark(&ui);
    ui.set_account_initial(ACCOUNT_INITIAL.into());

    let demo = flag("--demo")
        || [
            "--shots",
            "--auth-shots",
            "--calendar-shots",
            "--notes-shots",
            "--overview-shots",
            "--bookmarks-shots",
            "--drive-shots",
            "--chats-shots",
            "--tasks-shots",
            "--search-shots",
            "--add-device-shots",
            "--onboarding-shots",
        ]
        .iter()
        .any(|name| flag_value(name).is_some());
    let session = if demo {
        None
    } else {
        recovery::print::remove_stale(&std::env::temp_dir(), std::time::SystemTime::now());
        // The app starts locked, and a previous run may have left named reminders.
        calendar::reminders::clear_shown();
        let root = match flag_value("--data-dir") {
            Some(dir) => dir,
            None => {
                let dir = store::default_data_root().ok_or_else(|| {
                    slint::PlatformError::Other("no data folder for this user".into())
                })?;
                // Older versions left it open to other users. It is not there
                // yet on a first run, and failing to close it is no reason not
                // to start. A folder from `--data-dir` is not ours to change.
                let _ = store::restrict_dir(&dir);
                dir
            }
        };
        // For a self-hosted server whose certificate is not from a public authority.
        let pinned = match flag_value("--server-cert") {
            Some(path) => {
                let pem = std::fs::read_to_string(&path).map_err(|error| {
                    slint::PlatformError::Other(format!("{}: {error}", path.display()))
                })?;
                Some(
                    sealbook_client::certificate_from_pem(&pem)
                        .map_err(|error| slint::PlatformError::Other(error.to_string()))?,
                )
            }
            None => None,
        };
        let trust = sealbook_vault::ServerTrust::new(pinned);
        let vault = VaultHandle::spawn(
            VaultConfig {
                data_root: root.clone(),
                pinned_certificate: trust.clone(),
                device_kind: CoreDeviceKind::Desktop,
                device_platform: platform_name().into(),
                timing: Timing::default(),
            },
            controller::event_sink(),
        );
        chats::install_thumbnailer(&vault);
        let auth = Rc::new(RefCell::new(auth::screen::Auth::new(
            &ui,
            vault.clone(),
            root.clone(),
            trust,
        )));
        auth::screen::wire(&ui, &auth);
        Some((vault, root))
    };
    let vault = session.as_ref().map(|(vault, _)| vault.clone());
    let prefs = session
        .as_ref()
        .map(|(_, root)| DevicePrefs::load(root))
        .unwrap_or_default();
    let dark = prefs.theme.resolve(system_dark);
    theme::apply(&ui, dark, app::accents::DEFAULT_ACCENT);

    let controller = if demo {
        ui.global::<AuthBridge>().set_step(AuthStep::Main);
        let state = ViewState {
            view: View::Contacts,
            selected: Some(demo::START_CONTACT.into()),
            // The demo shows everything a card can hold.
            detailed: true,
            ..ViewState::default()
        };
        Controller::new(
            &ui,
            Source::Demo(Box::new(demo::data())),
            None,
            None,
            state,
            dark,
        )
    } else {
        let source = Source::Live(Default::default());
        let root = session.map(|(_, root)| root);
        Controller::new(&ui, source, vault.clone(), root, ViewState::default(), dark)
    };
    let controller = Rc::new(RefCell::new(controller));
    controller::wire(&ui, &controller);
    controller::install(&controller);
    controller.borrow_mut().refresh_all();
    // Demo data has no vault to lock and no device prefs to keep.
    if vault.is_some() {
        // For testing only: in a release it would let whatever starts the app keep the vault open.
        let override_timeout = cfg!(debug_assertions)
            .then(|| flag_value("--auto-lock-seconds"))
            .flatten()
            .and_then(|text| text.to_str()?.parse::<u64>().ok())
            .map(Duration::from_secs);
        let timeout =
            override_timeout.or_else(|| idle::timeout_from_minutes(prefs.auto_lock_minutes));
        let idle = idle::install(&ui, &controller, timeout);
        controller
            .borrow_mut()
            .configure_device(prefs, system_dark, Some(idle));
        app::system_lock::install(&ui, &controller);
        // Before the event loop runs, which is when the app finishes launching.
        #[cfg(target_os = "macos")]
        calendar::notification_clicks::install();
    } else {
        app::click_away::install(&ui, &controller);
    }
    app::lifecycle::install(&ui, &controller, vault.clone());
    let result = if let Some(dir) = flag_value("--shots") {
        app::shots::run(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--auth-shots") {
        app::shots::auth(&ui, dir)
    } else if let Some(dir) = flag_value("--calendar-shots") {
        app::shots::calendar(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--notes-shots") {
        app::shots::notes(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--bookmarks-shots") {
        app::shots::bookmarks(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--drive-shots") {
        app::shots::drive(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--chats-shots") {
        app::shots::chats(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--tasks-shots") {
        app::shots::tasks(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--search-shots") {
        app::shots::search(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--add-device-shots") {
        app::shots::add_device(&ui, dir)
    } else if let Some(dir) = flag_value("--onboarding-shots") {
        app::shots::onboarding(&ui, dir, &controller)
    } else if let Some(dir) = flag_value("--overview-shots") {
        app::shots::overview(&ui, dir, &controller)
    } else {
        match drive_plan() {
            #[cfg(debug_assertions)]
            Some(plan) => app::drive::run(&ui, plan),
            _ => ui.run(),
        }
    };
    app::lifecycle::finish(&controller, vault.as_ref());
    result
}

/// `--drive register|signin|join|recover <server> <user> <password> <dir>`, in debug builds only.
#[cfg(debug_assertions)]
fn drive_plan() -> Option<app::drive::Plan> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let at = args.iter().position(|arg| arg == "--drive")?;
    let [mode, server, username, password, dir] =
        <&[String; 5]>::try_from(args.get(at + 1..at + 6)?).ok()?;
    Some(app::drive::Plan {
        mode: match mode.as_str() {
            "register" => app::drive::Mode::Register,
            "join" => app::drive::Mode::Join,
            "recover" => app::drive::Mode::Recover,
            "lifecycle" => app::drive::Mode::Lifecycle,
            "contacts" => app::drive::Mode::Contacts,
            "books" => app::drive::Mode::Books,
            "inline" => app::drive::Mode::Inline,
            "settings" => app::drive::Mode::Settings,
            "linking" => app::drive::Mode::Linking,
            "write" => app::drive::Mode::Write,
            "shots" => app::drive::Mode::Shots,
            "tasks" => app::drive::Mode::Tasks,
            "trash" => app::drive::Mode::Trash,
            "bookmarks" => app::drive::Mode::Bookmarks,
            "files" => app::drive::Mode::Files,
            "chats" => app::drive::Mode::Chats,
            "parity" => app::drive::Mode::Parity,
            "network" => app::drive::Mode::Network,
            "calendar" => app::drive::Mode::Calendar,
            "notes" => app::drive::Mode::Notes,
            "notes-edit" => app::drive::Mode::NotesEdit,
            "overview" => app::drive::Mode::Overview,
            "search" => app::drive::Mode::Search,
            "add-device" => app::drive::Mode::AddDevice,
            "drafts" => app::drive::Mode::Drafts,
            "onboarding" => app::drive::Mode::Onboarding,
            _ => app::drive::Mode::SignIn,
        },
        server: server.clone(),
        username: username.clone(),
        password: password.clone(),
        dir: dir.into(),
    })
}

#[cfg(not(debug_assertions))]
fn drive_plan() -> Option<()> {
    None
}
