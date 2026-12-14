//! Table menus, actions and sizes.

use super::*;

/// `choice` is the menu row, which for colour, height and alignment starts
/// with "none".
pub(super) fn table_action_for(action: NoteTableAction, choice: usize) -> Option<TableAction> {
    let pick = choice.checked_sub(1);
    // A row past the menu's end names nothing, and must not read as "none".
    fn chosen<T: Copy>(pick: Option<usize>, from: &[T]) -> Option<Option<T>> {
        match pick {
            None => Some(None),
            Some(at) => from.get(at).copied().map(Some),
        }
    }
    Some(match action {
        NoteTableAction::InsertRow => TableAction::InsertRow,
        NoteTableAction::DeleteRow => TableAction::DeleteRow,
        NoteTableAction::InsertColumn => TableAction::InsertColumn,
        NoteTableAction::DeleteColumn => TableAction::DeleteColumn,
        NoteTableAction::Merge => TableAction::Merge,
        NoteTableAction::Split => TableAction::Split,
        NoteTableAction::Fill => {
            let fills: [TableFill; 6] = TABLE_FILLS;
            TableAction::Fill(chosen(pick, &fills)?)
        }
        NoteTableAction::Height => TableAction::Height(chosen(pick, &ROW_HEIGHTS)?),
        NoteTableAction::Align => {
            TableAction::Align(chosen(pick, &[Align::Left, Align::Center, Align::Right])?)
        }
        NoteTableAction::Delete => TableAction::Delete,
    })
}

/// Saves what a dragged column line left on screen.
pub(super) fn resize_columns(editor: &mut NoteEditor, id: u64, line: usize, moved: f32, room: f32) {
    let Some(shares) = editor.column_shares(id) else {
        return;
    };
    let mut widths = fit_columns(&shares, room);
    let before = widths.clone();
    move_line(&mut widths, line, moved);
    // A click on the line, or a drag the minimum held back, changes nothing.
    if widths != before {
        editor.set_column_shares(id, Some(&shares_of(&widths)));
    }
}

/// The exact-height box: blank for automatic, otherwise whole pixels.
pub(super) fn exact_height(typed: &str) -> Option<Option<u32>> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Some(None);
    }
    typed.parse().ok().filter(|height| *height > 0).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuAction {
    Act(TableAction),
    SelectRows,
    SelectColumns,
    Cut,
    Copy,
    Paste,
}

impl crate::app::menu::MenuAction for MenuAction {
    fn tone(self) -> Tone {
        match self {
            Self::Act(TableAction::DeleteRow | TableAction::DeleteColumn | TableAction::Delete) => {
                Tone::Danger
            }
            _ => Tone::Plain,
        }
    }

    fn section(self) -> Section {
        match self {
            Self::Act(
                TableAction::InsertRow
                | TableAction::InsertRowAbove
                | TableAction::InsertColumn
                | TableAction::InsertColumnLeft,
            ) => Section::Create,
            Self::Act(TableAction::DeleteRow | TableAction::DeleteColumn | TableAction::Delete) => {
                Section::Remove
            }
            Self::Cut | Self::Copy | Self::Paste => Section::Clipboard,
            _ => Section::Change,
        }
    }
}

/// What a cell's or a grip's menu offers for the selected cells. Only what can
/// be done is listed.
pub(super) fn table_menu(state: TableState) -> Vec<(MenuAction, &'static str)> {
    use MenuAction::{Act, SelectColumns, SelectRows};
    let several_rows = state.area.bottom - state.area.top > 1;
    let several_columns = state.area.right - state.area.left > 1;
    [
        (true, "Insert row above", Act(TableAction::InsertRowAbove)),
        (true, "Insert row below", Act(TableAction::InsertRow)),
        (
            true,
            "Insert column left",
            Act(TableAction::InsertColumnLeft),
        ),
        (true, "Insert column right", Act(TableAction::InsertColumn)),
        (
            state.area.top > 0,
            "Move row up",
            Act(TableAction::MoveRowUp),
        ),
        (
            state.area.bottom < state.rows,
            "Move row down",
            Act(TableAction::MoveRowDown),
        ),
        (
            state.area.left > 0,
            "Move column left",
            Act(TableAction::MoveColumnLeft),
        ),
        (
            state.area.right < state.columns,
            "Move column right",
            Act(TableAction::MoveColumnRight),
        ),
        (state.can_merge, "Merge cells", Act(TableAction::Merge)),
        (state.can_split, "Split cell", Act(TableAction::Split)),
        (
            true,
            if several_rows {
                "Select rows"
            } else {
                "Select row"
            },
            SelectRows,
        ),
        (
            true,
            if several_columns {
                "Select columns"
            } else {
                "Select column"
            },
            SelectColumns,
        ),
        (
            state.can_delete_row,
            if several_rows {
                "Delete rows"
            } else {
                "Delete row"
            },
            Act(TableAction::DeleteRow),
        ),
        (
            state.can_delete_column,
            if several_columns {
                "Delete columns"
            } else {
                "Delete column"
            },
            Act(TableAction::DeleteColumn),
        ),
        (
            state.sized,
            "Even column widths",
            Act(TableAction::EvenColumns),
        ),
        (true, "Delete table", Act(TableAction::Delete)),
    ]
    .into_iter()
    .filter_map(|(offered, label, action)| offered.then_some((action, label)))
    .collect()
}

impl Controller {
    /// The line before column `line` was dragged `moved` pixels, in a table
    /// drawn `room` pixels wide.
    pub(super) fn resize_columns(&mut self, id: i32, line: usize, moved: f32, room: f32) {
        self.change_note(|editor| resize_columns(editor, id as u64, line, moved, room));
    }
}
