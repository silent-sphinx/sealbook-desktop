//! What a Drive right-click menu offers, and how each entry is drawn.

use crate::app::menu::{Section, Tone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveAction {
    Open,
    NewSubfolder,
    Download,
    Properties,
    Rename,
    MoveTo,
    Colour,
    ClearColour,
    Select,
    Trash,
    CopyToDrive,
    ShowConversation,
}

impl DriveAction {
    /// The keys that do the same to a row in the list.
    pub fn shortcut(self) -> &'static str {
        let mac = cfg!(target_os = "macos");
        match self {
            Self::Open => "Enter",
            Self::Properties if mac => "\u{2318}I",
            Self::Properties => "Ctrl+I",
            Self::Rename => "F2",
            Self::Select => "Space",
            Self::Trash if mac => "\u{2318}\u{232b}",
            Self::Trash => "Del",
            _ => "",
        }
    }

    /// Whether it leaves what it acts on as it was.
    pub fn reads_only(self) -> bool {
        matches!(self, Self::Download | Self::Properties)
    }
}

impl crate::app::menu::MenuAction for DriveAction {
    fn tone(self) -> Tone {
        match self {
            Self::Trash => Tone::Danger,
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::Open
            | Self::NewSubfolder
            | Self::Download
            | Self::Properties
            | Self::CopyToDrive
            | Self::ShowConversation => Section::Create,
            Self::Rename | Self::MoveTo | Self::Colour | Self::ClearColour | Self::Select => {
                Section::Change
            }
            Self::Trash => Section::Remove,
        }
    }
}

/// The folder a menu is for, as far as its entries depend on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FolderSubject {
    pub top_level: bool,
    pub coloured: bool,
}

/// The menu for a file (`None`) or a folder. Only a top-level folder carries a
/// colour, which everything inside it shows. Only a listed row can be ticked.
pub fn item_actions(
    folder: Option<FolderSubject>,
    in_list: bool,
) -> Vec<(DriveAction, &'static str)> {
    use DriveAction as Action;
    let mut actions = vec![(Action::Open, "Open")];
    if folder.is_some() {
        actions.push((Action::NewSubfolder, "New subfolder"));
    }
    actions.push((Action::Download, "Download\u{2026}"));
    actions.push((Action::Properties, "Properties"));
    actions.push((Action::Rename, "Rename"));
    actions.push((Action::MoveTo, "Move to\u{2026}"));
    if let Some(folder) = folder.filter(|folder| folder.top_level) {
        actions.push((Action::Colour, "Change colour"));
        if folder.coloured {
            actions.push((Action::ClearColour, "Remove colour"));
        }
    }
    if in_list {
        actions.push((Action::Select, "Select"));
    }
    actions.push((Action::Trash, "Move to trash"));
    actions
}

/// The menu for a row of the read-only Messages folder.
pub fn locked_actions(
    folder: bool,
    conversation: bool,
    in_list: bool,
) -> Vec<(DriveAction, &'static str)> {
    use DriveAction as Action;
    let mut actions = vec![
        (Action::Open, "Open"),
        (Action::Download, "Download\u{2026}"),
        (Action::Properties, "Properties"),
    ];
    if !folder {
        actions.push((Action::CopyToDrive, "Copy to Drive"));
    }
    if conversation {
        actions.push((Action::ShowConversation, "Show in conversation"));
    }
    if in_list {
        actions.push((Action::Select, "Select"));
    }
    actions
}

/// The menu for a row inside a selection of several, which acts on all of them.
pub fn picked_actions(count: usize) -> Vec<(DriveAction, String)> {
    use DriveAction as Action;
    vec![
        (Action::Download, format!("Download {count} items\u{2026}")),
        (Action::Properties, "Properties".to_string()),
        (Action::MoveTo, format!("Move {count} items to\u{2026}")),
        (Action::Trash, format!("Move {count} items to trash")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::menu::MenuAction;

    fn offered(folder: Option<FolderSubject>) -> Vec<DriveAction> {
        item_actions(folder, true)
            .into_iter()
            .map(|(action, _)| action)
            .collect()
    }

    #[test]
    fn only_a_top_level_folder_offers_a_colour_change() {
        let nested = FolderSubject::default();
        let top = FolderSubject {
            top_level: true,
            coloured: false,
        };
        assert!(offered(Some(top)).contains(&DriveAction::Colour));
        assert!(!offered(Some(nested)).contains(&DriveAction::Colour));
        assert!(!offered(None).contains(&DriveAction::Colour));
    }

    #[test]
    fn remove_colour_is_offered_only_for_a_coloured_top_level_folder() {
        for (top_level, coloured, expected) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
        ] {
            let subject = FolderSubject {
                top_level,
                coloured,
            };
            assert_eq!(
                offered(Some(subject)).contains(&DriveAction::ClearColour),
                expected
            );
        }
    }

    #[test]
    fn moving_to_the_trash_is_the_one_danger_and_sits_alone() {
        for folder in [None, Some(FolderSubject::default())] {
            let actions = offered(folder);
            let dangers: Vec<_> = actions
                .iter()
                .filter(|action| action.tone() == Tone::Danger)
                .collect();
            assert_eq!(dangers, [&DriveAction::Trash]);
            let removing: Vec<_> = actions
                .iter()
                .filter(|action| action.section() == Section::Remove)
                .collect();
            assert_eq!(removing, [&DriveAction::Trash]);
        }
    }

    #[test]
    fn only_a_listed_row_can_be_ticked() {
        let sidebar = item_actions(Some(FolderSubject::default()), false);
        assert!(!sidebar
            .iter()
            .any(|(action, _)| *action == DriveAction::Select));
        assert!(offered(None).contains(&DriveAction::Select));
    }

    #[test]
    fn nothing_in_the_messages_folder_can_be_changed() {
        for folder in [true, false] {
            let offered: Vec<_> = locked_actions(folder, true, true)
                .into_iter()
                .map(|(action, _)| action)
                .collect();
            assert!(!offered.iter().any(|action| matches!(
                action,
                DriveAction::Rename
                    | DriveAction::MoveTo
                    | DriveAction::Trash
                    | DriveAction::NewSubfolder
                    | DriveAction::Colour
            )));
            assert_eq!(offered.contains(&DriveAction::CopyToDrive), !folder);
        }
    }

    #[test]
    fn a_picked_rows_menu_acts_on_the_whole_selection() {
        let actions = picked_actions(3);
        assert_eq!(actions[2].1, "Move 3 items to\u{2026}");
        assert_eq!(actions.last().map(|(a, _)| a.tone()), Some(Tone::Danger));
    }
}
