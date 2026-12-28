//! Drives the first-run setup dialog and writes what was chosen in it.

use sealbook_client::DEFAULT_CALENDAR_COLOR;
use sealbook_core::{
    CoreAddressBookDraft, CoreBookmarkCollectionDraft, CoreCalendarDraft, CoreError,
    CoreTaskListDraft, PendingWrite,
};
use sealbook_vault::edits::{new_id, NotebookEdit};
use sealbook_vault::{AccountEntry, EditContext};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{toast, with_controller, Controller, Shared};
use crate::onboarding::model::{copy, Draft, Step};
use crate::settings::model;
use crate::{
    AppWindow, FeatureRow, ImportOffer, NameSection, NoticeTone, OnboardingBridge, OnboardingStep,
    Route, SettingsBridge, SettingsPage,
};

pub(super) struct Wizard {
    draft: Draft,
    step: Step,
    busy: bool,
}

impl Controller {
    /// Opens the setup if the account that just opened has not been through it.
    pub(super) fn offer_onboarding(&mut self) {
        self.close_onboarding();
        let pending = match (&self.data_root, &self.account) {
            (Some(root), Some(account)) => crate::onboarding::is_pending(root, account),
            _ => false,
        };
        if pending {
            self.open_onboarding();
        }
    }

    pub(crate) fn open_onboarding(&mut self) {
        self.onboarding = Some(Wizard {
            draft: Draft::new(self.account_settings()),
            step: Step::Welcome,
            busy: false,
        });
        self.with_onboarding(|bridge| bridge.set_error("".into()));
        self.show_onboarding_name();
        self.show_onboarding();
        self.with_onboarding(|bridge| bridge.set_open(true));
    }

    /// Takes the dialog down without recording it as done, so a lock part way
    /// through brings it back.
    pub(super) fn close_onboarding(&mut self) {
        self.onboarding = None;
        self.with_onboarding(|bridge| {
            bridge.set_open(false);
            bridge.set_sections(ModelRc::default());
            bridge.set_username("".into());
            bridge.set_greeting_name("".into());
            bridge.set_display_name("".into());
        });
    }

    fn with_onboarding(&self, apply: impl FnOnce(&OnboardingBridge<'_>)) {
        if let Some(ui) = self.ui.upgrade() {
            apply(&ui.global::<OnboardingBridge>());
        }
    }

    /// Everything but the name fields' text, which is only pushed when rows
    /// appear or go: replacing it while someone types would drop their cursor.
    fn show_onboarding(&self) {
        let Some(wizard) = &self.onboarding else {
            return;
        };
        let steps = wizard.draft.steps();
        let at = steps
            .iter()
            .position(|step| *step == wizard.step)
            .unwrap_or_default();
        let (step, title) = match wizard.step {
            Step::Welcome => (OnboardingStep::Welcome, "Welcome to Sealbook"),
            Step::Features => (OnboardingStep::Features, "Choose what you want"),
            Step::Contacts => (OnboardingStep::Contacts, "How much should a contact hold?"),
            Step::Containers => (OnboardingStep::Containers, "Set up your containers"),
            Step::Import => (OnboardingStep::Import, "Bring your data with you"),
            Step::Clients => (OnboardingStep::Clients, "Sealbook on your other devices"),
        };
        let features: Vec<FeatureRow> = model::features(&wizard.draft.settings)
            .into_iter()
            .map(|feature| FeatureRow {
                description: match copy(&feature.key) {
                    Some(copy) if !feature.locked => copy.blurb.into(),
                    _ => feature.description.into(),
                },
                key: feature.key.into(),
                label: feature.label.into(),
                enabled: feature.enabled,
                locked: feature.locked,
            })
            .collect();
        let imports: Vec<ImportOffer> = wizard
            .draft
            .enabled()
            .filter(|copy| !copy.import.is_empty())
            .map(|copy| {
                let label = model::feature_label(copy.key);
                ImportOffer {
                    key: copy.key.into(),
                    title: label.into(),
                    text: copy.import.into(),
                    button: format!("Finish and import {}", label.to_lowercase()).into(),
                }
            })
            .collect();
        let finish = if wizard.busy {
            "Finishing..."
        } else if wizard.draft.containers().is_empty() {
            "Finish"
        } else {
            "Create and finish"
        };
        self.with_onboarding(|bridge| {
            bridge.set_step(step);
            bridge.set_title(title.into());
            bridge.set_position(format!("Step {} of {}", at + 1, steps.len()).into());
            bridge.set_first(at == 0);
            bridge.set_last(at + 1 == steps.len());
            bridge.set_busy(wizard.busy);
            bridge.set_finish_label(finish.into());
            bridge.set_features(ModelRc::new(VecModel::from(features)));
            bridge.set_detailed(wizard.draft.settings.contact_mode == "detailed");
            bridge.set_imports(ModelRc::new(VecModel::from(imports)));
        });
    }

    /// Pushed only as the welcome step appears, so its text does not change
    /// while the name is being typed.
    fn show_onboarding_name(&self) {
        let Some(wizard) = &self.onboarding else {
            return;
        };
        let username = self
            .account
            .as_ref()
            .map(|account| account.username.clone())
            .unwrap_or_default();
        let chosen = wizard.draft.settings.display_name.clone();
        self.with_onboarding(|bridge| {
            bridge.set_greeting_name(chosen.as_ref().unwrap_or(&username).into());
            bridge.set_display_name(chosen.unwrap_or_default().into());
            bridge.set_username(username.into());
        });
    }

    fn show_onboarding_names(&self) {
        let Some(wizard) = &self.onboarding else {
            return;
        };
        let sections: Vec<NameSection> = wizard
            .draft
            .enabled()
            .filter(|copy| !copy.containers.is_empty())
            .map(|copy| {
                let names: Vec<SharedString> = wizard
                    .draft
                    .names(copy.key)
                    .iter()
                    .map(Into::into)
                    .collect();
                NameSection {
                    key: copy.key.into(),
                    title: copy.containers.into(),
                    note: copy.existing_note().into(),
                    example: copy.example.into(),
                    add_label: copy.add_label(names.len()).into(),
                    label: format!("{} name", copy.singular).into(),
                    names: ModelRc::new(VecModel::from(names)),
                }
            })
            .collect();
        self.with_onboarding(|bridge| bridge.set_sections(ModelRc::new(VecModel::from(sections))));
    }

    /// Changes the draft and shows the result. Ignored while it is being saved.
    fn edit_onboarding(&mut self, change: impl FnOnce(&mut Draft)) {
        let Some(wizard) = self.onboarding.as_mut().filter(|wizard| !wizard.busy) else {
            return;
        };
        change(&mut wizard.draft);
        self.show_onboarding();
    }

    fn move_onboarding(&mut self, forward: bool) {
        let Some(wizard) = self.onboarding.as_mut().filter(|wizard| !wizard.busy) else {
            return;
        };
        let steps = wizard.draft.steps();
        let Some(at) = steps.iter().position(|step| *step == wizard.step) else {
            return;
        };
        let to = if forward {
            steps.get(at + 1)
        } else {
            at.checked_sub(1).and_then(|before| steps.get(before))
        };
        let Some(&to) = to else {
            if forward {
                self.finish_onboarding(None);
            }
            return;
        };
        wizard.step = to;
        self.with_onboarding(|bridge| bridge.set_error("".into()));
        match to {
            Step::Welcome => self.show_onboarding_name(),
            Step::Containers => self.show_onboarding_names(),
            _ => {}
        }
        self.show_onboarding();
    }

    fn skip_onboarding(&mut self) {
        if self.onboarding.as_ref().is_some_and(|wizard| wizard.busy) {
            return;
        }
        if let Some(account) = self.account.clone() {
            self.forget_onboarding(&account);
        }
        self.close_onboarding();
    }

    fn forget_onboarding(&self, account: &AccountEntry) {
        let Some(root) = &self.data_root else { return };
        if let Err(error) = crate::onboarding::clear(root, account) {
            toast(
                &self.ui,
                &format!("Setup will show again next time: {error}"),
                NoticeTone::Warning,
            );
        }
    }

    /// Writes the choices, then goes to `import`'s settings page if one is named.
    fn finish_onboarding(&mut self, import: Option<String>) {
        let Some(wizard) = self.onboarding.as_mut().filter(|wizard| !wizard.busy) else {
            return;
        };
        let draft = wizard.draft.clone();
        let account = self.account.clone();
        if self.vault.is_none() {
            self.with_onboarding(|bridge| {
                bridge.set_error("This is demo data, so it can't be changed.".into());
            });
            return;
        }
        wizard.busy = true;
        self.with_onboarding(|bridge| bridge.set_error("".into()));
        self.show_onboarding();
        self.write(
            "finish setup",
            move |ctx| writes(ctx, &draft),
            move |error| {
                with_controller(|c| c.onboarding_written(account, import, error));
            },
        );
    }

    fn onboarding_written(
        &mut self,
        account: Option<AccountEntry>,
        import: Option<String>,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            if let Some(wizard) = self.onboarding.as_mut() {
                wizard.busy = false;
                self.show_onboarding();
                self.with_onboarding(|bridge| {
                    bridge.set_error(format!("Could not finish setting up: {error}").into());
                });
            }
            return;
        }
        if let Some(account) = &account {
            self.forget_onboarding(account);
        }
        // Gone if the vault locked while this was being saved.
        if self.onboarding.is_none() {
            return;
        }
        self.close_onboarding();
        if let Some(key) = import {
            self.open_import_page(&key);
        }
    }

    fn open_import_page(&self, key: &str) {
        let page = match key {
            "contacts" => SettingsPage::Contacts,
            "calendar" => SettingsPage::Calendar,
            "notes" => SettingsPage::Notes,
            "bookmarks" => SettingsPage::Bookmarks,
            "tasks" => SettingsPage::Tasks,
            _ => return,
        };
        let Some(ui) = self.ui.upgrade() else { return };
        // The screen loads whichever page is set when it appears.
        ui.global::<SettingsBridge>().set_page(page);
        ui.global::<crate::ShellBridge>().set_route(Route::Settings);
    }
}

fn writes(ctx: &EditContext<'_>, draft: &Draft) -> Result<Vec<PendingWrite>, CoreError> {
    // Starts from what is stored, so the accent and unknown keys survive.
    let mut settings = ctx.model.settings().draft();
    settings.features = draft.settings.features.clone();
    settings.contact_mode = draft.settings.contact_mode.clone();
    settings.display_name = draft.settings.display_name.clone();
    let mut writes = vec![ctx.editor.settings(&settings)?];
    for (feature, name) in draft.containers() {
        let id = new_id();
        writes.push(match feature {
            "contacts" => ctx.editor.address_book(
                &id,
                &CoreAddressBookDraft {
                    name,
                    ..Default::default()
                },
            )?,
            "calendar" => ctx.editor.calendar(
                &id,
                &CoreCalendarDraft {
                    name,
                    color: DEFAULT_CALENDAR_COLOR.into(),
                    ..Default::default()
                },
            )?,
            "notes" => ctx.editor.notebook(&id, &NotebookEdit::named(&name))?,
            "bookmarks" => ctx.editor.bookmark_collection(
                &id,
                &CoreBookmarkCollectionDraft {
                    name,
                    ..Default::default()
                },
            )?,
            "drive" => ctx.editor.drive_folder(
                &id,
                &sealbook_core::CoreDriveFolderDraft {
                    name,
                    ..Default::default()
                },
            )?,
            "tasks" => ctx.editor.task_list(
                &id,
                &CoreTaskListDraft {
                    name,
                    ..Default::default()
                },
            )?,
            _ => continue,
        });
    }
    Ok(writes)
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<OnboardingBridge>();
    define_on!(bridge, controller);
    on!(on_next, |c| c.move_onboarding(true));
    on!(on_back, |c| c.move_onboarding(false));
    on!(on_skip, |c| c.skip_onboarding());
    on!(on_set_feature, |c, key, enabled| c
        .edit_onboarding(|draft| draft.set_feature(&key, enabled)));
    on!(on_set_display_name, |c, name| c
        .edit_onboarding(|draft| draft.set_display_name(&name)));
    on!(on_set_detailed, |c, detailed| c
        .edit_onboarding(|draft| draft.set_detailed(detailed)));
    on!(on_add_name, |c, key| {
        c.edit_onboarding(|draft| draft.add_name(&key));
        c.show_onboarding_names();
    });
    on!(on_edit_name, |c, key, at, name| c.edit_onboarding(
        |draft| draft.set_name(&key, at as usize, &name)
    ));
    on!(on_remove_name, |c, key, at| {
        c.edit_onboarding(|draft| draft.remove_name(&key, at as usize));
        c.show_onboarding_names();
    });
    on!(on_finish_and_import, |c, key| c
        .finish_onboarding(Some(key.into())));
    on!(on_open_link, |c, url| c.ask_to_open(&url));
}
