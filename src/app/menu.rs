//! Right-click menus split into sections by what their entries do.

use slint::{ModelRc, SharedString, VecModel};

use crate::MenuItem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Cut, copy and paste.
    Clipboard,
    /// Opens the item, or makes something inside it.
    Create,
    Change,
    /// Takes the item, or what is in it, out of use, or brings it back.
    Remove,
}

/// How big a step an entry is, which its colour shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// Puts something away without deleting it.
    Caution,
    /// Sends something to the trash.
    Danger,
}

/// What a right-click menu's action enum says about its entry.
pub trait MenuAction: Copy {
    fn tone(self) -> Tone;
    fn section(self) -> Section;
}

/// The menu for a list of actions and their labels.
pub fn actions<A: MenuAction, L: Into<SharedString>>(
    entries: impl IntoIterator<Item = (A, L)>,
) -> ModelRc<MenuItem> {
    sectioned(
        entries
            .into_iter()
            .map(|(action, label)| (label, action.tone(), action.section())),
    )
}

/// Like `actions`, with each entry's shortcut beside it.
pub fn actions_with_hints<A: MenuAction, L: Into<SharedString>>(
    entries: impl IntoIterator<Item = (A, L)>,
    hint: impl Fn(A) -> &'static str,
) -> ModelRc<MenuItem> {
    let entries: Vec<(A, L)> = entries.into_iter().collect();
    let hints: Vec<&str> = entries.iter().map(|(action, _)| hint(*action)).collect();
    let mut items = items(
        entries
            .into_iter()
            .map(|(action, label)| (label, action.tone(), action.section())),
    );
    for (item, hint) in items.iter_mut().zip(hints) {
        item.hint = hint.into();
    }
    ModelRc::new(VecModel::from(items))
}

/// Each entry's label, tone and section. A divider
/// follows from the section changing, so entries a menu leaves out never leave
/// a stray one behind.
pub fn sectioned<L: Into<SharedString>>(
    entries: impl IntoIterator<Item = (L, Tone, Section)>,
) -> ModelRc<MenuItem> {
    ModelRc::new(VecModel::from(items(entries)))
}

/// Entries with nothing but a label.
pub fn plain<L: Into<SharedString>>(labels: impl IntoIterator<Item = L>) -> ModelRc<MenuItem> {
    ModelRc::new(VecModel::from(
        labels
            .into_iter()
            .map(|label| MenuItem {
                label: label.into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ))
}

/// A choice menu with a tick on the current entry. The others are indented to
/// the same width, so the labels line up.
pub fn ticked<L: std::fmt::Display>(
    labels: impl IntoIterator<Item = (L, bool)>,
) -> ModelRc<MenuItem> {
    plain(labels.into_iter().map(|(label, current)| {
        let mark = if current { "\u{2713} " } else { "    " };
        format!("{mark}{label}")
    }))
}

fn items<L: Into<SharedString>>(
    entries: impl IntoIterator<Item = (L, Tone, Section)>,
) -> Vec<MenuItem> {
    let mut previous = None;
    entries
        .into_iter()
        .map(|(label, tone, section)| MenuItem {
            label: label.into(),
            danger: tone == Tone::Danger,
            caution: tone == Tone::Caution,
            starts_section: previous
                .replace(section)
                .is_some_and(|before| before != section),
            ..Default::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    #[test]
    fn only_the_current_choice_is_ticked_and_the_labels_line_up() {
        let menu = ticked([("Name", false), ("Date", true)]);
        let labels: Vec<String> = menu.iter().map(|item| item.label.to_string()).collect();
        assert_eq!(labels, ["    Name", "\u{2713} Date"]);
    }

    #[test]
    fn a_divider_falls_only_where_the_section_changes() {
        let starts: Vec<bool> = items([
            ("a", Tone::Plain, Section::Change),
            ("b", Tone::Plain, Section::Change),
            ("c", Tone::Danger, Section::Remove),
        ])
        .iter()
        .map(|item| item.starts_section)
        .collect();
        assert_eq!(starts, [false, false, true]);
    }
}
