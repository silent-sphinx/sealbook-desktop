//! Right-click menus split into sections by what their entries do.

use slint::{ModelRc, SharedString, VecModel};

use crate::MenuItem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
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

/// Each entry's label, tone and section. A divider
/// follows from the section changing, so entries a menu leaves out never leave
/// a stray one behind.
pub fn sectioned<L: Into<SharedString>>(
    entries: impl IntoIterator<Item = (L, Tone, Section)>,
) -> ModelRc<MenuItem> {
    ModelRc::new(VecModel::from(items(entries)))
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
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
