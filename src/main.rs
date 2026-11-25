mod app;
mod contacts;
mod demo;
mod display;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use app::controller::{self, Controller, Source};
use app::theme::{self, ThemeMode};
use contacts::model::{View, ViewState};

slint::include_modules!();

const ACCOUNT_INITIAL: &str = "A";

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let dark = ThemeMode::default().resolve(theme::system_is_dark(&ui));
    theme::apply(&ui, dark, app::accents::DEFAULT_ACCENT);
    ui.set_account_initial(ACCOUNT_INITIAL.into());

    // Until sign-in is wired (the next step), the window shows the demo account.
    let state = ViewState {
        view: View::Book(demo::START_BOOK.into()),
        selected: Some(demo::START_CONTACT.into()),
        search: String::new(),
    };
    let controller = Rc::new(RefCell::new(Controller::new(
        &ui,
        Source::Demo(demo::data()),
        None,
        state,
        dark,
    )));
    controller::wire(&ui, &controller);
    controller.borrow_mut().refresh();

    if let Some(dir) = shots_dir() {
        return app::shots::run(&ui, dir, &controller);
    }
    ui.run()
}

fn shots_dir() -> Option<PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--shots" {
            return args.next().map(Into::into);
        }
    }
    None
}
