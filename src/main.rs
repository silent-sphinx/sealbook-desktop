mod app;
mod contacts;
mod display;
mod mock;
mod state;

use std::cell::RefCell;
use std::rc::Rc;

use slint::{Color, ModelRc, SharedString, VecModel};

use display::{
    address_book_tone, avatar_colours, display_name, format_timestamp, initials, subtitle, Rgb,
};
use mock::{AddressBook, Contact};
use state::{AppState, Relation, View};

slint::include_modules!();

const ACCOUNT_INITIAL: &str = "A";

fn colour(rgb: Rgb) -> Color {
    Color::from_rgb_u8(rgb.0, rgb.1, rgb.2)
}

fn avatar(state: &mut AppState, contact: &Contact) -> AvatarData {
    let name = display_name(contact.name);
    let (background, foreground) = avatar_colours(name);
    let photo = contact.photo.map(|photo| state.photo(photo));
    AvatarData {
        initials: initials(name).into(),
        background: colour(background),
        foreground: colour(foreground),
        has_photo: photo.is_some(),
        photo: photo.unwrap_or_default(),
    }
}

fn book_item(book: &AddressBook, view: View) -> AddressBookItem {
    AddressBookItem {
        id: book.id.into(),
        name: book.name.into(),
        tone: colour(address_book_tone(book.id, book.colour)),
        selected: view == View::Book(book.id),
    }
}

fn contact_row(state: &mut AppState, contact: &Contact) -> ContactRow {
    ContactRow {
        id: contact.id.into(),
        name: display_name(contact.name).into(),
        subtitle: subtitle(
            contact.phones.iter().map(|channel| channel.value),
            contact.emails.iter().map(|channel| channel.value),
            contact.work.as_ref().map(|work| work.organisation),
        )
        .into(),
        avatar: avatar(state, contact),
        selected: state.selected_contact == Some(contact.id),
    }
}

fn linked_people(state: &mut AppState, ids: &[&'static str]) -> ModelRc<LinkedPerson> {
    let linked: Vec<Contact> = ids
        .iter()
        .filter_map(|id| state.contact(id).cloned())
        .collect();
    let people: Vec<LinkedPerson> = linked
        .iter()
        .map(|person| LinkedPerson {
            id: person.id.into(),
            name: display_name(person.name).into(),
            avatar: avatar(state, person),
        })
        .collect();
    ModelRc::new(VecModel::from(people))
}

fn contact_detail(state: &mut AppState, contact: &Contact) -> ContactDetail {
    let book = state.book(contact.address_book_id).cloned();
    let channels: Vec<ChannelRow> = contact
        .emails
        .iter()
        .map(|channel| ("mail", channel))
        .chain(contact.phones.iter().map(|channel| ("phone", channel)))
        .map(|(icon, channel)| ChannelRow {
            icon: icon.into(),
            value: channel.value.into(),
            label: channel.kind.label().into(),
        })
        .collect();
    let work = contact.work.as_ref();
    ContactDetail {
        id: contact.id.into(),
        name: display_name(contact.name).into(),
        avatar: avatar(state, contact),
        book_name: book.as_ref().map_or("", |book| book.name).into(),
        book_tone: colour(address_book_tone(
            contact.address_book_id,
            book.and_then(|book| book.colour),
        )),
        channels: ModelRc::new(VecModel::from(channels)),
        has_work: work.is_some(),
        organisation: work.map_or("", |work| work.organisation).into(),
        job_title: work.map_or("", |work| work.title).into(),
        family: linked_people(state, &contact.family),
        friends: linked_people(state, &contact.friends),
        colleagues: linked_people(state, &contact.colleagues),
        created: format_timestamp(contact.created_at).into(),
        // As on the web, "Modified" only shows once the contact has changed.
        modified: if contact.updated_at == contact.created_at {
            SharedString::new()
        } else {
            format_timestamp(contact.updated_at).into()
        },
    }
}

fn refresh(ui: &AppWindow, state: &mut AppState) {
    let view = state.view;
    let (archived, active): (Vec<&AddressBook>, Vec<&AddressBook>) =
        state.books.iter().partition(|book| book.archived);
    let active: Vec<AddressBookItem> = active.iter().map(|book| book_item(book, view)).collect();
    let archived: Vec<AddressBookItem> =
        archived.iter().map(|book| book_item(book, view)).collect();
    ui.set_address_books(ModelRc::new(VecModel::from(active)));
    ui.set_archived_books(ModelRc::new(VecModel::from(archived)));
    ui.set_archived_contacts_count(state.archived_contact_count() as i32);
    ui.set_archived_contacts_active(view == View::ArchivedContacts);
    ui.set_trash_active(view == View::Trash);
    ui.set_list_title(state.list_title().into());
    ui.set_empty_text(state.empty_text().into());

    let visible: Vec<Contact> = state.visible_contacts().into_iter().cloned().collect();
    let rows: Vec<ContactRow> = visible
        .iter()
        .map(|contact| contact_row(state, contact))
        .collect();
    ui.set_contacts(ModelRc::new(VecModel::from(rows)));

    let selected = state
        .selected_contact
        .and_then(|id| state.contact(id).cloned());
    ui.set_has_detail(selected.is_some());
    if let Some(contact) = selected {
        let detail = contact_detail(state, &contact);
        ui.set_detail(detail);
    }
}

/// Applies a change from a UI callback, then redraws from the new state.
fn update(
    ui: &slint::Weak<AppWindow>,
    state: &Rc<RefCell<AppState>>,
    change: impl FnOnce(&mut AppState),
) {
    let Some(ui) = ui.upgrade() else { return };
    let mut state = state.borrow_mut();
    change(&mut state);
    refresh(&ui, &mut state);
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let system_dark = app::theme::system_is_dark(&ui);
    app::theme::apply(&ui, app::theme::ThemeMode::default().resolve(system_dark), app::accents::DEFAULT_ACCENT);
    let state = Rc::new(RefCell::new(AppState::new()));
    ui.set_account_initial(ACCOUNT_INITIAL.into());
    refresh(&ui, &mut state.borrow_mut());

    let handles = || (ui.as_weak(), Rc::clone(&state));

    let (weak, shared) = handles();
    ui.on_select_book(move |id| update(&weak, &shared, |state| state.select_book(&id)));

    let (weak, shared) = handles();
    ui.on_select_archived_contacts(move || {
        update(&weak, &shared, |state| {
            state.select_view(View::ArchivedContacts)
        })
    });

    let (weak, shared) = handles();
    ui.on_select_trash(move || update(&weak, &shared, |state| state.select_view(View::Trash)));

    let (weak, shared) = handles();
    ui.on_select_contact(move |id| update(&weak, &shared, |state| state.select_contact(&id)));

    let (weak, shared) = handles();
    ui.on_close_detail(move || update(&weak, &shared, |state| state.selected_contact = None));

    let (weak, shared) = handles();
    ui.on_search_edited(move |text| update(&weak, &shared, |state| state.search = text.into()));

    let (weak, shared) = handles();
    ui.on_unlink(move |kind, id| {
        let Some(relation) = Relation::parse(&kind) else {
            eprintln!("unlink: unknown relationship kind {kind:?}");
            return;
        };
        update(&weak, &shared, |state| state.unlink(relation, &id));
    });

    if let Some(dir) = shots_dir() {
        return app::shots::run(&ui, dir);
    }
    ui.run()
}

fn shots_dir() -> Option<std::path::PathBuf> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--shots" {
            return args.next().map(Into::into);
        }
    }
    None
}
