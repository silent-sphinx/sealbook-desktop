use std::time::Duration;

use super::blocks::DropPlace;
use super::*;

/// An editor on `body`, with the caret where `|` is in the block that has it.
fn editing(body: &str) -> NoteEditor {
    let mut editor = NoteEditor::load(body);
    let found = editor
        .blocks
        .iter()
        .find_map(|block| Some((block.id, block.text.find('|')?)));
    if let Some((id, at)) = found {
        let index = editor.index(id).unwrap();
        editor.blocks[index].text.remove(at);
        editor.focus_block(id, Some(at));
    }
    editor
}

/// Types at the caret one character at a time, as a keyboard would.
fn type_in(editor: &mut NoteEditor, text: &str) {
    let mut now = Instant::now();
    for c in text.chars() {
        if c == '\n' {
            let focus = editor.focus.unwrap();
            let press = Press::Enter {
                shift: false,
                command: false,
            };
            if editor.accept_command(press).is_some() {
                continue;
            }
            if !editor.press(press, focus.caret, focus.anchor) {
                insert(editor, "\n", now);
            }
        } else {
            insert(editor, &c.to_string(), now);
        }
        now += Duration::from_millis(50);
    }
}

fn insert(editor: &mut NoteEditor, text: &str, now: Instant) {
    let focus = editor.focus.expect("a focused block");
    let index = editor.index(focus.block).unwrap();
    let mut next = editor.blocks[index].field(focus.cell).to_string();
    let (from, to) = focus.range();
    next.replace_range(from..to, text);
    editor.typed(focus.block, &next, from + text.len(), now);
}

fn press(editor: &mut NoteEditor, press: Press) -> bool {
    let focus = editor.focus.expect("a focused block");
    editor.press(press, focus.caret, focus.anchor)
}

const ENTER: Press = Press::Enter {
    shift: false,
    command: false,
};

fn focused(editor: &NoteEditor) -> (String, usize) {
    let focus = editor.focus.unwrap();
    let block = &editor.blocks[editor.index(focus.block).unwrap()];
    (block.text.clone(), focus.caret)
}

#[test]
fn typing_markdown_builds_the_blocks_it_spells() {
    let mut editor = editing("|");
    type_in(
        &mut editor,
        "# Title\nSome text\n- one\ntwo\n\n1. first\nsecond\n\n[ ] task\nmore\n\n> said\n\n```rust\nlet a = 1;",
    );
    assert_eq!(
        editor.markdown(),
        "# Title\n\nSome text\n\n- one\n- two\n\n1. first\n2. second\n\n- [ ] task\n- [ ] more\n\n> said\n\n```rust\nlet a = 1;\n```"
    );
}

#[test]
fn a_bullet_followed_by_brackets_becomes_a_task() {
    let mut editor = editing("|");
    type_in(&mut editor, "- [x] done");
    assert_eq!(editor.markdown(), "- [x] done");
}

#[test]
fn three_dashes_make_a_divider() {
    let mut editor = editing("|");
    type_in(&mut editor, "---after");
    assert_eq!(editor.markdown(), "---\n\nafter");
}

#[test]
fn undo_gives_back_the_characters_a_rule_took() {
    let mut editor = editing("|");
    type_in(&mut editor, "# ");
    assert!(matches!(editor.blocks[0].kind, BlockKind::Heading(1)));
    press(&mut editor, Press::Undo);
    assert_eq!(editor.blocks[0].kind, BlockKind::Paragraph);
    assert_eq!(editor.blocks[0].text, "# ");
    press(&mut editor, Press::Redo);
    assert!(matches!(editor.blocks[0].kind, BlockKind::Heading(1)));
}

#[test]
fn enter_splits_at_the_caret_and_backspace_joins_again() {
    let mut editor = editing("Hello |world");
    press(&mut editor, ENTER);
    assert_eq!(editor.markdown(), "Hello\n\nworld");
    assert_eq!(focused(&editor), ("world".into(), 0));
    press(&mut editor, Press::Backspace);
    assert_eq!(editor.blocks.len(), 1);
    // The left half was respelled on being left, dropping its trailing space
    // only when written.
    assert_eq!(focused(&editor), ("Hello world".into(), 6));
}

#[test]
fn enter_in_a_heading_starts_text_below_or_makes_room_above() {
    let mut editor = editing("# Title|");
    press(&mut editor, ENTER);
    assert_eq!(editor.blocks[1].kind, BlockKind::Paragraph);
    let mut editor = editing("# |Title");
    press(&mut editor, ENTER);
    assert_eq!(editor.blocks.len(), 2);
    assert!(matches!(editor.blocks[1].kind, BlockKind::Heading(1)));
    assert_eq!(focused(&editor), ("Title".into(), 0));
}

#[test]
fn empty_items_climb_out_of_their_list() {
    let mut editor = editing("- a\n  - b|");
    press(&mut editor, ENTER);
    press(&mut editor, ENTER);
    assert_eq!(editor.blocks.last().unwrap().depth, 0);
    press(&mut editor, ENTER);
    assert_eq!(editor.blocks.last().unwrap().kind, BlockKind::Paragraph);
}

#[test]
fn tab_nests_an_item_with_what_is_under_it() {
    let mut editor = editing("- a\n- |b\n  - c\n- d");
    assert!(press(&mut editor, Press::Tab { shift: false }));
    assert_eq!(editor.markdown(), "- a\n  - b\n    - c\n- d");
    press(&mut editor, Press::Tab { shift: true });
    assert_eq!(editor.markdown(), "- a\n- b\n  - c\n- d");
    // The first item has nothing to nest under.
    let mut editor = editing("- |a");
    press(&mut editor, Press::Tab { shift: false });
    assert_eq!(editor.markdown(), "- a");
}

#[test]
fn nesting_under_a_numbered_item_keeps_the_nested_list_as_it_is() {
    let mut editor = editing("1. a\n   - b\n2. |c");
    press(&mut editor, Press::Tab { shift: false });
    assert_eq!(editor.markdown(), "1. a\n   - b\n   - c");
}

#[test]
fn backspace_takes_a_layer_off_before_it_joins() {
    let mut editor = editing("text\n\n- |item");
    press(&mut editor, Press::Backspace);
    assert_eq!(editor.markdown(), "text\n\nitem");
    press(&mut editor, Press::Backspace);
    assert_eq!(editor.markdown(), "textitem");
}

#[test]
fn leaving_a_quote_from_its_middle_leaves_two_quotes() {
    let mut editor = editing("> a|\n>\n> c");
    // Once for an empty line in the quote, again to leave it.
    press(&mut editor, ENTER);
    press(&mut editor, ENTER);
    type_in(&mut editor, "b");
    assert_eq!(editor.markdown(), "> a\n\nb\n\n> c");
}

#[test]
fn a_stray_backspace_never_removes_a_table() {
    let mut editor = editing("| a |\n| --- |\n| 1 |\n\n|x");
    let table = editor.blocks.len();
    press(&mut editor, Press::Backspace);
    assert_eq!(editor.blocks.len(), table);
}

#[test]
fn backspace_removes_a_divider_above() {
    let mut editor = editing("a\n\n---\n\n|b");
    press(&mut editor, Press::Backspace);
    assert_eq!(editor.markdown(), "a\n\nb");
}

#[test]
fn delete_at_the_end_pulls_the_next_block_up() {
    let mut editor = editing("one|\n\ntwo");
    press(&mut editor, Press::Delete);
    assert_eq!(editor.markdown(), "onetwo");
    assert_eq!(focused(&editor).1, 3);
}

#[test]
fn arrows_cross_blocks_and_skip_those_without_text() {
    let mut editor = editing("one|\n\n---\n\ntwo");
    assert!(press(&mut editor, Press::Down));
    assert_eq!(focused(&editor), ("two".into(), 0));
    assert!(press(&mut editor, Press::Up));
    assert_eq!(focused(&editor), ("one".into(), 3));
    assert!(!press(&mut editor, Press::Up));
}

#[test]
fn a_code_block_keeps_enter_and_can_still_be_left() {
    let mut editor = editing("```\n|\n```");
    let code = editor.blocks[0].id;
    editor.focus_block(code, Some(0));
    assert!(!press(&mut editor, ENTER));
    assert!(press(&mut editor, Press::Down));
    assert_eq!(editor.blocks[1].kind, BlockKind::Paragraph);
}

#[test]
fn blocks_move_with_their_children() {
    let mut editor = editing("- a\n  - a1\n- |b");
    press(&mut editor, Press::MoveUp);
    assert_eq!(editor.markdown(), "- b\n- a\n  - a1");
    press(&mut editor, Press::MoveDown);
    assert_eq!(editor.markdown(), "- a\n  - a1\n- b");
}

#[test]
fn a_dragged_block_lands_where_it_was_dropped() {
    let mut editor = editing("one\n\ntwo\n\nthree");
    let ids: Vec<u64> = editor.blocks.iter().map(|block| block.id).collect();
    editor.drag_to(ids[0], DropPlace::End);
    assert_eq!(editor.markdown(), "two\n\nthree\n\none");
    editor.drag_to(ids[0], DropPlace::Before(ids[1]));
    assert_eq!(editor.markdown(), "one\n\ntwo\n\nthree");
}

#[test]
fn a_drag_lands_on_the_side_of_a_block_the_pointer_is_on() {
    let editor = editing("- a\n  - a1\n- b\n- c|");
    let ids: Vec<u64> = editor.blocks.iter().map(|block| block.id).collect();
    let place = |target: usize, after| editor.drop_place(ids[0], ids[target], after);
    for (target, after) in [(0, false), (0, true), (1, false), (1, true), (2, false)] {
        assert_eq!(place(target, after), None, "it is already there");
    }
    assert_eq!(place(2, true), Some(DropPlace::Before(ids[3])));
    assert_eq!(place(3, false), Some(DropPlace::Before(ids[3])));
    assert_eq!(place(3, true), Some(DropPlace::End));
    assert_eq!(
        editor.drop_place(ids[3], ids[0], false),
        Some(DropPlace::Before(ids[0]))
    );
}

#[test]
fn a_block_moved_out_of_a_quote_stops_being_quoted() {
    let mut editor = editing("> a\n\nb\n\nc");
    let ids: Vec<u64> = editor.blocks.iter().map(|block| block.id).collect();
    editor.drag_to(ids[0], DropPlace::End);
    assert_eq!(editor.markdown(), "b\n\nc\n\na");
}

#[test]
fn pasted_markdown_becomes_blocks_around_the_caret() {
    let mut editor = editing("before |after");
    insert(&mut editor, "one\n\n- two\n- three", Instant::now());
    assert_eq!(editor.markdown(), "before one\n\n- two\n- threeafter");
    assert_eq!(focused(&editor).1, "three".len());
}

#[test]
fn pasted_wrapped_text_stays_one_paragraph() {
    let mut editor = editing("|");
    insert(&mut editor, "a line\nand its wrap", Instant::now());
    assert_eq!(editor.markdown(), "a line and its wrap");
}

#[test]
fn a_soft_enter_is_a_hard_break() {
    let mut editor = editing("a|b");
    let shift = Press::Enter {
        shift: true,
        command: false,
    };
    assert!(!press(&mut editor, shift));
    insert(&mut editor, "\n", Instant::now());
    assert_eq!(editor.markdown(), "a\\\nb");
}

#[test]
fn pasting_into_code_leaves_it_as_it_is() {
    let mut editor = editing("```\n|\n```");
    let code = editor.blocks[0].id;
    editor.focus_block(code, Some(0));
    insert(&mut editor, "# a\n- b", Instant::now());
    assert_eq!(editor.markdown(), "```\n# a\n- b\n```");
}

#[test]
fn text_that_looks_like_a_block_is_written_escaped() {
    let mut editor = editing("x|");
    press(&mut editor, ENTER);
    insert(&mut editor, "#hash", Instant::now());
    press(&mut editor, ENTER);
    // Pasted in one go, so no typing rule fires.
    insert(&mut editor, "- not a list", Instant::now());
    assert_eq!(editor.markdown(), "x\n\n#hash\n\n\\- not a list");
}

#[test]
fn the_slash_menu_narrows_moves_and_runs() {
    let mut editor = editing("|");
    type_in(&mut editor, "/head");
    let (entries, chosen) = editor.slash_menu().unwrap();
    assert_eq!((entries.len(), chosen), (3, 0));
    assert!(press(&mut editor, Press::Down));
    type_in(&mut editor, "\nTitle");
    assert_eq!(editor.markdown(), "## Title");
}

#[test]
fn the_slash_menu_closes_on_a_space_or_escape() {
    let mut editor = editing("|");
    type_in(&mut editor, "and/or");
    assert!(editor.slash_menu().is_none(), "a slash inside a word");
    type_in(&mut editor, " /");
    assert!(editor.slash_menu().is_some());
    assert!(press(&mut editor, Press::Escape));
    assert!(editor.slash_menu().is_none());
    assert!(editor.focus.is_some(), "escape only closes the menu first");
    type_in(&mut editor, " /x y");
    assert!(editor.slash_menu().is_none());
}

#[test]
fn a_new_table_survives_being_written_and_read() {
    let mut editor = editing("|");
    type_in(&mut editor, "/table\nName");
    let written = editor.markdown();
    let again = NoteEditor::load(&written);
    assert!(matches!(again.blocks[0].kind, BlockKind::Table(_)));
    assert_eq!(again.markdown(), written);
    // The caret starts in the first cell.
    assert!(written.starts_with("| Name |"), "{written}");
}

#[test]
fn marks_wrap_the_selection_and_keep_it_selected() {
    let mut editor = editing("a word|");
    editor.selected(6, 2);
    press(&mut editor, Press::Mark(Mark::Bold));
    assert_eq!(editor.markdown(), "a **word**");
    assert_eq!(editor.focus.unwrap().range(), (4, 8));
}

#[test]
fn a_link_goes_on_the_selection_the_box_took_over() {
    let mut editor = editing("see docs|");
    editor.selected(8, 4);
    let focus = editor.focus.unwrap();
    editor.blur();
    editor.set_link(focus, "https://e.com/");
    assert_eq!(editor.markdown(), "see [docs](https://e.com/)");
}

#[test]
fn leaving_a_block_respells_it_as_it_will_be_stored() {
    let mut editor = editing("a|\n\nb");
    insert(&mut editor, " __x__ [y](javascript:z)", Instant::now());
    let first = editor.blocks[0].id;
    let before = editor.markdown();
    press(&mut editor, Press::Down);
    let index = editor.index(first).unwrap();
    assert!(editor.blocks[index].text.starts_with("a **x** \\[y]"));
    assert_eq!(editor.markdown(), before);
}

#[test]
fn opening_and_clicking_through_a_note_changes_nothing() {
    let body = "# T\n\n- [ ] a\n  - b\n\n> q\n\n```js\nx\n```\n\n| a |\n| --- |\n| 1 |\n\n![p](attachment:1)";
    let mut editor = NoteEditor::load(body);
    let written = editor.markdown();
    for id in editor
        .blocks
        .iter()
        .map(|block| block.id)
        .collect::<Vec<_>>()
    {
        editor.focus_block(id, None);
        assert_eq!(editor.markdown(), written);
    }
    editor.blur();
    assert_eq!(editor.markdown(), written);
}

#[test]
fn removing_every_block_leaves_somewhere_to_type() {
    let mut editor = NoteEditor::load("---");
    editor.remove_block(editor.blocks[0].id);
    assert_eq!(editor.blocks.len(), 1);
    assert_eq!(editor.markdown(), "");
}

const TABLE: &str = "| a | b |\n| --- | --- |\n| 1 | 2 |";

fn table_id(editor: &NoteEditor) -> u64 {
    editor
        .blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::Table(_)))
        .unwrap()
        .id
}

/// An editor on `body` with the caret at the end of a cell of its table.
fn in_cell(body: &str, row: usize, column: usize) -> NoteEditor {
    let mut editor = NoteEditor::load(body);
    let id = table_id(&editor);
    editor.focus_cell(id, (row, column), false);
    editor
}

fn cell_of(editor: &NoteEditor) -> (usize, usize) {
    editor.focus.unwrap().cell.expect("a cell")
}

#[test]
fn typing_in_a_cell_changes_only_that_cell() {
    let mut editor = in_cell(TABLE, 1, 0);
    type_in(&mut editor, "0 # /");
    let (entries, _) = editor.slash_menu().expect("a menu");
    assert_eq!(entries.len(), 1, "only a link goes in a cell");
    assert_eq!(
        editor.markdown(),
        "| a | b |\n| --- | --- |\n| 10 # / | 2 |"
    );
    press(&mut editor, Press::Undo);
    assert_eq!(editor.markdown(), TABLE);
}

#[test]
fn each_cell_typed_in_is_its_own_undo_step() {
    let mut editor = in_cell(TABLE, 1, 0);
    type_in(&mut editor, "x");
    press(&mut editor, Press::Tab { shift: false });
    type_in(&mut editor, "y");
    press(&mut editor, Press::Undo);
    assert_eq!(editor.markdown(), "| a | b |\n| --- | --- |\n| 1x | 2 |");
}

#[test]
fn a_pasted_newline_becomes_a_space_in_a_cell() {
    let mut editor = in_cell(TABLE, 1, 0);
    editor.typed(table_id(&editor), "1 two\nlines", 11, Instant::now());
    assert_eq!(
        editor.markdown(),
        "| a | b |\n| --- | --- |\n| 1 two lines | 2 |"
    );
}

#[test]
fn tab_walks_the_cells_and_adds_a_row_after_the_last() {
    let mut editor = in_cell(TABLE, 0, 0);
    for expected in [(0, 1), (1, 0), (1, 1), (2, 0)] {
        assert!(press(&mut editor, Press::Tab { shift: false }));
        assert_eq!(cell_of(&editor), expected);
    }
    assert!(press(&mut editor, Press::Tab { shift: true }));
    assert_eq!(cell_of(&editor), (1, 1));
    assert!(editor.markdown().ends_with("| 1 | 2 |\n|  |  |"));
}

#[test]
fn enter_and_arrows_move_through_the_table_and_out_of_it() {
    let mut editor = in_cell(&format!("above\n\n{TABLE}"), 0, 1);
    press(&mut editor, ENTER);
    assert_eq!(cell_of(&editor), (1, 1));
    press(&mut editor, ENTER);
    type_in(&mut editor, "below");
    assert_eq!(editor.markdown(), format!("above\n\n{TABLE}\n\nbelow"));
    // Back up into the last row, then up and out of the top.
    editor.selected(0, 0);
    press(&mut editor, Press::Up);
    assert_eq!(cell_of(&editor), (1, 0));
    press(&mut editor, Press::Up);
    press(&mut editor, Press::Up);
    assert_eq!(editor.focus.unwrap().cell, None);
    press(&mut editor, Press::Down);
    assert_eq!(cell_of(&editor), (0, 0));
}

#[test]
fn backspace_and_delete_stay_inside_a_cell() {
    let mut editor = in_cell(TABLE, 1, 1);
    editor.selected(0, 0);
    assert!(press(&mut editor, Press::Backspace));
    editor.selected(1, 1);
    assert!(press(&mut editor, Press::Delete));
    assert_eq!(editor.markdown(), TABLE);
}

#[test]
fn marks_and_links_work_in_a_cell() {
    let mut editor = in_cell("| a |\n| --- |\n| word |", 1, 0);
    editor.selected(4, 0);
    press(&mut editor, Press::Mark(Mark::Bold));
    assert!(editor.markdown().ends_with("| **word** |"));
    let focus = editor.focus.unwrap();
    editor.set_link(focus, "https://example.com/");
    assert!(editor.markdown().contains("](https://example.com/)"));
    assert_eq!(editor.blocks[0].links(), ["https://example.com/"]);
    assert_eq!(cell_of(&editor), (1, 0));
}

#[test]
fn shift_click_selects_cells_to_merge_and_undo_brings_them_back() {
    let mut editor = in_cell(TABLE, 1, 0);
    let id = table_id(&editor);
    assert!(!editor.table_state().unwrap().can_merge);
    editor.focus_cell(id, (1, 1), true);
    assert_eq!(cell_of(&editor), (1, 0), "the caret stays");
    assert!(editor.table_state().unwrap().can_merge);
    editor.selected(0, 0);
    editor.table_action(TableAction::Merge);
    assert_eq!(editor.markdown(), "| a | b |\n| --- | --- |\n| 1 2 ||");
    assert_eq!(editor.focus.unwrap().caret, 3, "after the joined text");
    assert!(editor.table_state().unwrap().can_split);
    editor.table_action(TableAction::Split);
    assert_eq!(editor.markdown(), "| a | b |\n| --- | --- |\n| 1 2 |  |");
    press(&mut editor, Press::Undo);
    press(&mut editor, Press::Undo);
    assert_eq!(editor.markdown(), TABLE);
}

#[test]
fn the_toolbar_adds_and_removes_rows_and_columns() {
    let mut editor = in_cell(TABLE, 1, 0);
    editor.table_action(TableAction::InsertRow);
    editor.table_action(TableAction::InsertColumn);
    assert_eq!(
        editor.markdown(),
        "| a |  | b |\n| --- | --- | --- |\n| 1 |  | 2 |\n|  |  |  |"
    );
    assert_eq!(cell_of(&editor), (1, 0));
    press(&mut editor, Press::Tab { shift: false });
    editor.table_action(TableAction::DeleteColumn);
    editor.table_action(TableAction::DeleteRow);
    assert_eq!(editor.markdown(), "| a | b |\n| --- | --- |\n|  |  |");
    assert!(editor.focus.unwrap().cell.is_some());
}

#[test]
fn a_refused_toolbar_action_leaves_no_undo_step() {
    let mut editor = in_cell("| a |\n| --- |", 0, 0);
    let state = editor.table_state().unwrap();
    assert!(!state.can_delete_row && !state.can_delete_column);
    editor.table_action(TableAction::DeleteRow);
    editor.table_action(TableAction::Merge);
    assert!(editor.history.undo(editor.snapshot()).is_none());
}

#[test]
fn deleting_a_table_drops_the_caret_and_can_be_undone() {
    let mut editor = in_cell(&format!("{TABLE}\n\nafter"), 0, 0);
    editor.table_action(TableAction::Delete);
    assert_eq!(editor.markdown(), "after");
    assert!(editor.focus.is_none());
}

#[test]
fn backspace_on_an_empty_line_after_a_table_goes_into_it() {
    let mut editor = in_cell(TABLE, 1, 1);
    press(&mut editor, ENTER);
    assert!(press(&mut editor, Press::Backspace));
    assert_eq!(cell_of(&editor), (1, 1));
    assert_eq!(editor.markdown(), TABLE);
}

const GRID: &str = "| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |";

fn selected_area(editor: &NoteEditor) -> (usize, usize, usize, usize) {
    let area = editor.cell_area().expect("cells");
    (area.top, area.left, area.bottom, area.right)
}

fn block_selected(editor: &NoteEditor, id: u64) -> bool {
    editor.selected_parts().iter().any(|(each, _)| *each == id)
}

/// As the input sends it, with the caret where it is.
fn extend(editor: &mut NoteEditor, side: Side) -> bool {
    press(editor, Press::Extend(side))
}

#[test]
fn shift_arrows_grow_and_shrink_a_selection_of_cells() {
    let mut editor = in_cell(GRID, 1, 0);
    assert!(extend(&mut editor, Side::Right), "from the text's end");
    assert_eq!(selected_area(&editor), (1, 0, 2, 2));
    assert!(extend(&mut editor, Side::Down));
    assert_eq!(selected_area(&editor), (1, 0, 3, 2));
    assert!(extend(&mut editor, Side::Down), "held at the last row");
    assert_eq!(selected_area(&editor), (1, 0, 3, 2));
    assert!(extend(&mut editor, Side::Up));
    assert!(extend(&mut editor, Side::Left));
    assert_eq!(selected_area(&editor), (1, 0, 2, 1));
    assert_eq!(cell_of(&editor), (1, 0), "the caret stays");
}

#[test]
fn shift_arrows_inside_a_cells_text_are_left_to_the_input() {
    let mut editor = in_cell(GRID, 1, 1);
    let end = editor.focus.unwrap().caret;
    assert!(!editor.press(Press::Extend(Side::Left), end, end));
    assert!(!editor.press(Press::Extend(Side::Right), 0, 0));
    assert_eq!(selected_area(&editor), (1, 1, 2, 2));
    assert!(editor.press(Press::Extend(Side::Left), 0, 0));
    assert_eq!(selected_area(&editor), (1, 0, 2, 2));
}

#[test]
fn shift_arrows_outside_a_table_are_left_to_the_input() {
    let mut editor = NoteEditor::load("text");
    editor.focus_end();
    assert!(!extend(&mut editor, Side::Down));
}

#[test]
fn escape_drops_the_selected_cells_before_leaving_the_table() {
    let mut editor = in_cell(GRID, 1, 0);
    extend(&mut editor, Side::Down);
    assert!(press(&mut editor, Press::Escape));
    assert_eq!(selected_area(&editor), (1, 0, 2, 1));
    assert!(press(&mut editor, Press::Escape));
    assert!(editor.focus.is_none());
}

#[test]
fn a_drag_selects_from_the_cell_it_began_on() {
    let mut editor = in_cell(GRID, 0, 0);
    let id = table_id(&editor);
    editor.select_cells(id, (2, 2), (1, 1));
    assert_eq!(cell_of(&editor), (2, 2));
    assert_eq!(selected_area(&editor), (1, 1, 3, 3));
    editor.select_cells(id, (2, 2), (2, 2));
    assert_eq!(selected_area(&editor), (2, 2, 3, 3));
}

#[test]
fn rows_and_columns_are_selected_whole() {
    let mut editor = in_cell(GRID, 0, 0);
    let id = table_id(&editor);
    editor.select_row(id, 2);
    assert_eq!(selected_area(&editor), (2, 0, 3, 3));
    editor.select_column(id, 1);
    assert_eq!(selected_area(&editor), (0, 1, 3, 2));
    editor.select_cells(id, (1, 0), (2, 1));
    editor.select_lines(true);
    assert_eq!(selected_area(&editor), (1, 0, 3, 3));
    editor.select_lines(false);
    assert_eq!(selected_area(&editor), (0, 0, 3, 3));
    assert_eq!(editor.markdown(), GRID, "selecting writes nothing");
}

#[test]
fn a_right_click_keeps_a_selection_it_lands_in() {
    let mut editor = in_cell(GRID, 1, 0);
    let id = table_id(&editor);
    editor.focus_cell(id, (2, 1), true);
    editor.context_cell(id, (2, 0));
    assert_eq!(selected_area(&editor), (1, 0, 3, 2));
    editor.context_cell(id, (0, 2));
    assert_eq!(selected_area(&editor), (0, 2, 1, 3));
    assert_eq!(cell_of(&editor), (0, 2));
}

#[test]
fn the_toolbar_is_told_only_what_the_selected_cells_share() {
    let mut editor = in_cell(GRID, 1, 0);
    let id = table_id(&editor);
    editor.table_action(TableAction::Fill(Some(TableFill::Red)));
    editor.table_action(TableAction::Height(Some(48)));
    let state = editor.table_state().unwrap();
    assert_eq!(state.fill, Some(Some(TableFill::Red)));
    assert_eq!(state.height, Some(Some(48)));
    assert_eq!(state.align, Some(None));
    editor.focus_cell(id, (2, 1), true);
    let state = editor.table_state().unwrap();
    assert_eq!((state.fill, state.height), (None, None));
}

#[test]
fn a_second_select_all_takes_every_block() {
    let mut editor = editing("# Title\n\nfirst |line\n\nsecond");
    // Only part of the block's text is selected: the input's own select-all.
    assert!(!editor.press(Press::SelectAll, 6, 6));
    assert!(!editor.blocks_selected());

    let length = editor.blocks[1].text.len();
    assert!(editor.press(Press::SelectAll, length, 0));
    assert!(editor.blocks_selected());
    assert!(editor.focus.is_none(), "nothing is being typed in");
    assert!(editor
        .blocks
        .iter()
        .all(|block| block_selected(&editor, block.id)));
    assert_eq!(
        editor.selected_markdown().unwrap().trim_end(),
        editor.markdown().trim_end()
    );
}

#[test]
fn shift_up_and_down_at_a_block_edge_grow_a_selection_of_blocks() {
    let mut editor = editing("one\n\n|two\n\nthree\n\nfour");
    // Mid-text, the input moves its own selection.
    let two = editor.focus.unwrap().block;
    assert!(!editor.press(Press::Extend(Side::Up), 1, 1));

    assert!(editor.press(Press::Extend(Side::Up), 0, 0));
    assert_eq!(editor.selected_markdown().unwrap().trim(), "one\n\ntwo");
    assert!(block_selected(&editor, two));

    // One end stays where it began, the other follows.
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));
    assert_eq!(editor.selected_markdown().unwrap().trim(), "two");
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));
    assert_eq!(
        editor.selected_markdown().unwrap().trim(),
        "two\n\nthree\n\nfour"
    );
}

#[test]
fn deleting_selected_blocks_leaves_the_caret_and_can_be_undone() {
    let mut editor = editing("one\n\n|two\n\nthree\n\nfour");
    assert!(editor.press(Press::Extend(Side::Down), 3, 3));
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));
    assert_eq!(
        editor.selected_markdown().unwrap().trim(),
        "two\n\nthree\n\nfour"
    );

    assert!(editor.press(Press::Backspace, 0, 0));
    assert_eq!(editor.markdown().trim(), "one");
    assert!(!editor.blocks_selected());
    assert_eq!(editor.focus.unwrap().block, editor.blocks[0].id);

    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown().trim(), "one\n\ntwo\n\nthree\n\nfour");
}

#[test]
fn deleting_every_block_leaves_one_empty_paragraph_to_type_in() {
    let mut editor = editing("one\n\ntwo|");
    let length = editor.blocks[1].text.len();
    assert!(editor.press(Press::SelectAll, length, 0));
    assert!(editor.press(Press::Delete, 0, 0));
    assert_eq!(editor.blocks.len(), 1);
    assert!(editor.blocks[0].is_empty());
    assert!(editor.focus.is_some());
}

#[test]
fn escape_and_the_arrows_hand_the_caret_back() {
    let mut editor = editing("one\n\n|two\n\nthree");
    assert!(editor.press(Press::Extend(Side::Up), 0, 0));
    assert!(editor.press(Press::Escape, 0, 0));
    assert!(!editor.blocks_selected());
    assert_eq!(editor.markdown().trim(), "one\n\ntwo\n\nthree");
    assert!(editor.focus.is_some());

    let mut editor = editing("one\n\n|two\n\nthree");
    assert!(editor.press(Press::Extend(Side::Down), 3, 3));
    assert!(editor.press(Press::Up, 0, 0));
    let focus = editor.focus.unwrap();
    assert_eq!(
        editor.blocks[editor.index(focus.block).unwrap()].text,
        "two"
    );
}

#[test]
fn focusing_a_block_drops_the_selection() {
    let mut editor = editing("one\n\n|two");
    assert!(editor.press(Press::Extend(Side::Up), 0, 0));
    let id = editor.blocks[0].id;
    editor.focus_block(id, None);
    assert!(!editor.blocks_selected());
}

#[test]
fn typing_over_selected_blocks_replaces_them_and_can_be_undone() {
    let mut editor = editing("one\n\n|two\n\nthree\n\nfour");
    assert!(editor.press(Press::Extend(Side::Down), 3, 3));
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));

    editor.type_over_blocks("x");
    assert_eq!(editor.markdown().trim(), "one\n\nx");
    assert!(!editor.blocks_selected());
    assert_eq!(editor.focus.unwrap().caret, 1);

    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown().trim(), "one\n\ntwo\n\nthree\n\nfour");
}

#[test]
fn backspace_with_several_cells_selected_clears_them_and_can_be_undone() {
    let mut editor = in_cell(GRID, 0, 0);
    assert!(editor.press(Press::Extend(Side::Right), 1, 1));
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));

    assert!(editor.press(Press::Backspace, 0, 0));
    assert_eq!(
        editor.markdown().trim(),
        "|  |  | c |\n| --- | --- | --- |\n|  |  | 3 |\n| 4 | 5 | 6 |"
    );
    assert!(editor.cell_area().is_some_and(|area| area.right == 2));

    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown().trim(), GRID);
}

#[test]
fn backspace_in_one_cell_is_left_to_the_input() {
    let mut editor = in_cell(GRID, 1, 1);
    assert!(!editor.press(Press::Backspace, 1, 1));
    assert_eq!(editor.markdown().trim(), GRID);
}

#[test]
fn rows_and_columns_insert_above_and_left_keeping_the_caret_cell() {
    let mut editor = in_cell(TABLE, 1, 1);
    editor.table_action(TableAction::InsertRowAbove);
    assert_eq!(
        editor.markdown(),
        "| a | b |\n| --- | --- |\n|  |  |\n| 1 | 2 |"
    );
    assert_eq!(cell_of(&editor), (2, 1));

    editor.table_action(TableAction::InsertColumnLeft);
    assert_eq!(
        editor.markdown(),
        "| a |  | b |\n| --- | --- | --- |\n|  |  |  |\n| 1 |  | 2 |"
    );
    assert_eq!(cell_of(&editor), (2, 2));

    press(&mut editor, Press::Undo);
    press(&mut editor, Press::Undo);
    assert_eq!(editor.markdown(), TABLE);
}

#[test]
fn rows_and_columns_move_with_the_caret_and_stop_at_the_edges() {
    let mut editor = in_cell(GRID, 1, 0);
    editor.table_action(TableAction::MoveRowDown);
    assert_eq!(
        editor.markdown().trim(),
        "| a | b | c |\n| --- | --- | --- |\n| 4 | 5 | 6 |\n| 1 | 2 | 3 |"
    );
    assert_eq!(cell_of(&editor), (2, 0));
    editor.table_action(TableAction::MoveRowDown);
    assert_eq!(cell_of(&editor), (2, 0));

    editor.table_action(TableAction::MoveColumnRight);
    assert_eq!(
        editor.markdown().trim(),
        "| a | b | c |\n| --- | --- | --- |\n| 4 | 5 | 6 |\n| 1 | 2 | 3 |"
            .replace("| 1 | 2 | 3 |", "| 2 | 1 | 3 |")
            .replace("| 4 | 5 | 6 |", "| 5 | 4 | 6 |")
            .replace("| a | b | c |", "| b | a | c |")
    );
    assert_eq!(cell_of(&editor), (2, 1));

    for _ in 0..2 {
        press(&mut editor, Press::Undo);
    }
    assert_eq!(editor.markdown().trim(), GRID);
}

#[test]
fn a_move_that_would_tear_a_merged_cell_changes_nothing() {
    let mut editor = in_cell(GRID, 0, 0);
    editor.press(Press::Extend(Side::Down), 1, 1);
    editor.table_action(TableAction::Merge);
    let id = editor.focus.unwrap().block;
    editor.focus_cell(id, (2, 0), false);
    let merged = editor.markdown();
    assert_ne!(merged.trim(), GRID);
    editor.table_action(TableAction::MoveRowUp);
    assert_eq!(editor.markdown(), merged);
}

#[test]
fn selected_cells_copy_as_spreadsheet_text() {
    let mut editor = in_cell(GRID, 0, 1);
    assert_eq!(editor.cell_range_text(), None);
    assert!(editor.press(Press::Extend(Side::Right), 1, 1));
    assert!(editor.press(Press::Extend(Side::Down), 0, 0));
    assert_eq!(editor.cell_range_text().as_deref(), Some("b\tc\n2\t3"));
}

#[test]
fn spreadsheet_text_pasted_into_a_cell_fills_the_cells_from_there() {
    let mut editor = in_cell(GRID, 1, 1);
    let id = table_id(&editor);
    editor.typed(id, "2x\ty\nz\tw\nq\tr\n", 12, Instant::now());
    assert_eq!(
        editor.markdown().trim(),
        "| a | b | c |\n| --- | --- | --- |\n| 1 | x | y |\n| 4 | z | w |\n|  | q | r |"
    );
    assert_eq!(cell_of(&editor), (1, 1));
}

/// Selects from one place to another, each a block's number and how far into its
/// shown text.
fn select(editor: &mut NoteEditor, from: (usize, usize), to: (usize, usize)) {
    let point = |(block, at): (usize, usize)| selection::Point {
        block: editor.blocks[block].id,
        at,
    };
    let (anchor, head) = (point(from), point(to));
    editor.select_text(anchor, head);
}

#[test]
fn a_selection_takes_only_the_text_between_its_ends() {
    let mut editor = NoteEditor::load("one **two**\n\nthree\n\nfour");
    select(&mut editor, (0, 2), (0, 2));
    assert!(!editor.blocks_selected(), "staying put selects nothing");
    select(&mut editor, (0, 5), (0, 7));
    assert_eq!(editor.selected_markdown().unwrap(), "**wo**");
    select(&mut editor, (0, 5), (2, 2));
    assert_eq!(editor.selected_markdown().unwrap(), "**wo**\n\nthree\n\nfo");
    // The same dragged backwards.
    select(&mut editor, (2, 2), (0, 5));
    assert_eq!(editor.selected_markdown().unwrap(), "**wo**\n\nthree\n\nfo");
}

#[test]
fn deleting_across_blocks_joins_what_is_left_and_is_one_step() {
    let body = "# one **two**\n\nthree\n\n- four *five*";
    let mut editor = NoteEditor::load(body);
    select(&mut editor, (0, 5), (2, 6));
    assert!(editor.press(Press::Delete, 0, 0));
    assert_eq!(editor.markdown(), "# one **t***ive*");
    let focus = editor.focus.unwrap();
    assert_eq!((focus.block, focus.caret), (editor.blocks[0].id, 7));
    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown(), body);
    assert!(editor.blocks_selected(), "undo brings the selection back");
}

#[test]
fn deleting_part_of_a_line_keeps_its_formatting_whole() {
    let mut editor = NoteEditor::load("a **bold word** z");
    select(&mut editor, (0, 4), (0, 13));
    assert!(editor.press(Press::Backspace, 0, 0));
    assert_eq!(editor.markdown(), "a **bo**");
}

#[test]
fn code_beside_prose_keeps_its_own_block() {
    let mut editor = NoteEditor::load("before\n\n```\nlet x;\nlet y;\n```\n\nafter");
    select(&mut editor, (0, 3), (1, 7));
    assert!(editor.press(Press::Delete, 0, 0));
    assert_eq!(editor.markdown(), "bef\n\n```\nlet y;\n```\n\nafter");
    select(&mut editor, (1, 4), (1, 5));
    editor.type_over_blocks("z");
    assert_eq!(editor.markdown(), "bef\n\n```\nlet z;\n```\n\nafter");
}

#[test]
fn a_divider_inside_a_selection_goes_with_it() {
    let mut editor = NoteEditor::load("one\n\n---\n\ntwo");
    select(&mut editor, (0, 1), (2, 1));
    assert_eq!(editor.selected_parts().len(), 3);
    editor.type_over_blocks("-");
    assert_eq!(editor.markdown(), "o-wo");
    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown(), "one\n\n---\n\ntwo");
}

#[test]
fn a_mark_covers_every_selected_block_and_comes_off_again() {
    let body = "one two\n\n```\ncode\n```\n\n**three** four";
    let mut editor = NoteEditor::load(body);
    select(&mut editor, (0, 4), (2, 10));
    assert!(editor.takes_marks() && !editor.has_mark(Mark::Bold));
    assert!(editor.press(Press::Mark(Mark::Bold), 0, 0));
    assert_eq!(
        editor.markdown(),
        "one **two**\n\n```\ncode\n```\n\n**three four**"
    );
    assert!(editor.has_mark(Mark::Bold) && editor.blocks_selected());
    assert!(editor.press(Press::Mark(Mark::Bold), 0, 0));
    assert_eq!(editor.markdown(), "one two\n\n```\ncode\n```\n\nthree four");
}

#[test]
fn marking_text_that_is_partly_marked_marks_all_of_it() {
    let mut editor = editing("|one **two** three");
    let length = editor.blocks[0].text.len();
    assert!(editor.press(Press::Mark(Mark::Bold), length, 0));
    assert_eq!(editor.blocks[0].text, "**one two three**");
    let focus = editor.focus.unwrap();
    assert_eq!(focus.range(), (2, 15));
}

#[test]
fn pasting_replaces_the_selection_as_one_step() {
    let mut editor = NoteEditor::load("one two\n\nthree four");
    select(&mut editor, (0, 4), (1, 6));
    editor.paste_over("**x** ", false, Instant::now());
    assert_eq!(editor.markdown(), "one **x** four");
    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown(), "one two\n\nthree four");

    select(&mut editor, (0, 4), (1, 6));
    editor.paste_over("**x** ", true, Instant::now());
    assert_eq!(editor.markdown(), "one \\*\\*x\\*\\* four");
    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown(), "one two\n\nthree four");
}

#[test]
fn several_blocks_pasted_over_whole_ones_take_their_place() {
    let mut editor = editing("one\n\n|two\n\nthree");
    assert!(editor.press(Press::Extend(Side::Down), 3, 3));
    editor.paste_over("# a\n\n- b", false, Instant::now());
    assert_eq!(editor.markdown(), "one\n\n# a\n\n- b");
    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown(), "one\n\ntwo\n\nthree");
}

#[test]
fn shift_and_the_side_arrows_move_the_end_of_a_selection() {
    let mut editor = NoteEditor::load("one two\n\né four");
    select(&mut editor, (0, 4), (0, 6));
    let extend = |editor: &mut NoteEditor, press| {
        assert!(editor.press(press, 0, 0));
        editor.selected_markdown().unwrap_or_default()
    };
    assert_eq!(extend(&mut editor, Press::Extend(Side::Right)), "two");
    // Over the end of the block, and then past its first character.
    extend(&mut editor, Press::Extend(Side::Right));
    let over = extend(&mut editor, Press::Extend(Side::Right));
    assert_eq!(over, "two\n\né");
    let word = extend(&mut editor, Press::ExtendWord { forward: true });
    assert_eq!(word, "two\n\né four");
    let back = extend(&mut editor, Press::ExtendWord { forward: false });
    assert_eq!(back, "two\n\né");
}

#[test]
fn the_arrows_leave_the_caret_at_either_end_of_a_selection() {
    for (press, block, caret) in [(Press::Left, 0, 4), (Press::Right, 1, 2)] {
        let mut editor = NoteEditor::load("**one** two\n\nthree");
        select(&mut editor, (0, 2), (1, 2));
        assert!(editor.press(press, 0, 0));
        let focus = editor.focus.unwrap();
        assert_eq!((focus.block, focus.caret), (editor.blocks[block].id, caret));
    }
}

#[test]
fn enter_over_a_selection_splits_there_as_one_step() {
    let mut editor = NoteEditor::load("one two three");
    select(&mut editor, (0, 3), (0, 8));
    let enter = Press::Enter {
        shift: false,
        command: false,
    };
    assert!(editor.press(enter, 0, 0));
    assert_eq!(editor.markdown(), "one\n\nthree");
    assert!(editor.press(Press::Undo, 0, 0));
    assert_eq!(editor.markdown(), "one two three");
}

#[test]
fn a_link_goes_on_text_selected_within_one_block_only() {
    let mut editor = NoteEditor::load("see **the docs**\n\nnow");
    select(&mut editor, (0, 8), (0, 12));
    let focus = editor.link_focus().unwrap();
    editor.set_link(focus, "https://e.com/");
    assert_eq!(
        editor.markdown(),
        "see **the** [**docs**](https://e.com/)\n\nnow"
    );
    select(&mut editor, (0, 8), (1, 1));
    assert!(editor.link_focus().is_none());
}

#[test]
fn jumping_to_an_end_of_the_note_moves_the_caret_there() {
    let mut editor = editing("first\n\nmid|dle\n\nlast");
    assert!(press(&mut editor, Press::DocEnd { shift: false }));
    assert_eq!(focused(&editor), ("last".to_string(), 4));
    assert!(press(&mut editor, Press::DocStart { shift: false }));
    assert_eq!(focused(&editor), ("first".to_string(), 0));
}

#[test]
fn shift_jumping_selects_the_blocks_to_that_end() {
    let mut editor = editing("first\n\nmid|dle\n\nlast");
    assert!(press(&mut editor, Press::DocEnd { shift: true }));
    assert_eq!(editor.selected_markdown().unwrap(), "middle\n\nlast");
    assert!(editor.press(Press::DocStart { shift: true }, 0, 0));
    assert_eq!(editor.selected_markdown().unwrap(), "first\n\nmiddle");
}

#[test]
fn shift_jumping_within_the_end_block_is_left_to_the_input() {
    let mut editor = editing("fir|st\n\nlast");
    assert!(!press(&mut editor, Press::DocStart { shift: true }));
    assert!(!editor.blocks_selected());
}

#[test]
fn jumping_into_a_table_lands_in_a_cell() {
    let mut editor = editing("te|xt\n\n| a | b |\n| --- | --- |\n| 1 | 2 |");
    assert!(press(&mut editor, Press::DocEnd { shift: false }));
    assert!(editor.focus.unwrap().cell.is_some());
}

#[test]
fn find_ignores_case_and_covers_code_and_cells() {
    let editor = editing("Tea and TEA\n\n```\ntea\n```\n\n| a | tea |\n| --- | --- |\n| 1 | 2 |");
    let found = editor.find("tea");
    assert_eq!(found.len(), 4);
    assert_eq!((found[1].start, found[1].end), (8, 11));
    assert!(found[3].cell.is_some());
    assert!(editor.find("").is_empty());
}

#[test]
fn a_match_is_measured_in_the_text_not_its_lowercase_form() {
    // 'İ' lowercases to two characters and three bytes.
    assert_eq!(find::hits("xİy İ", "y"), [(3, 4)]);
    assert_eq!(find::hits("aaaa", "aa"), [(0, 2), (2, 4)]);
    assert_eq!(find::hits("ÉCOLE", "école"), [(0, 6)]);
}

#[test]
fn replacing_all_is_one_step_to_undo() {
    let body = "cat cat\n\nthe cat\n\n| cat |\n| --- |\n| dog |";
    let mut editor = editing(body);
    assert_eq!(editor.replace_all("cat", "lion"), 4);
    assert_eq!(
        editor.markdown(),
        "lion lion\n\nthe lion\n\n| lion |\n| --- |\n| dog |"
    );
    editor.press(Press::Undo, 0, 0);
    assert_eq!(editor.markdown(), body);
}

#[test]
fn replacing_one_match_leaves_the_others() {
    let mut editor = editing("one two one");
    let found = editor.find("one");
    editor.select_match(found[1]);
    assert_eq!(
        (editor.focus.unwrap().anchor, editor.focus.unwrap().caret),
        (8, 11)
    );
    editor.replace(found[1], "1\n2");
    assert_eq!(editor.markdown(), "one two 1 2");
}

#[test]
fn linking_a_note_names_it_or_keeps_the_selected_text() {
    let mut editor = editing("see |");
    let focus = editor.focus.unwrap();
    editor.set_note_link(focus, "abc", "The [*] plan");
    assert_eq!(editor.markdown(), "see [The \\* plan](sealbook:note/abc)");
    assert_eq!(editor.blocks()[0].links(), ["sealbook:note/abc"]);

    let mut editor = editing("|word");
    editor.selected(4, 0);
    let focus = editor.focus.unwrap();
    editor.set_note_link(focus, "abc", "Plan");
    assert_eq!(editor.markdown(), "[word](sealbook:note/abc)");
}

#[test]
fn the_link_command_takes_only_its_word_away() {
    let mut editor = editing("see |");
    type_in(&mut editor, "/link");
    assert_eq!(editor.slash_choice(), Some(Command::Link));
    editor.run_command(Command::Link);
    assert_eq!(focused(&editor), ("see ".to_string(), 4));
}

#[test]
fn a_table_cell_offers_the_link_command_and_no_other() {
    let mut editor = in_cell(GRID, 1, 1);
    type_in(&mut editor, " /");
    let (entries, _) = editor.slash_menu().expect("a menu");
    assert_eq!(entries.len(), 1);
    editor.run_command(Command::Link);
    assert!(editor.focus.unwrap().cell.is_some());
    assert!(!editor.markdown().contains('/'), "{}", editor.markdown());
}

/// The source each match of `query` covers, and whether it can be replaced.
fn found(body: &str, query: &str) -> Vec<(String, bool)> {
    let editor = NoteEditor::load(body);
    editor
        .find(query)
        .iter()
        .map(|each| {
            let block = &editor.blocks[editor.index(each.block).unwrap()];
            let covered = &block.field(each.cell)[each.start..each.end];
            (covered.to_string(), each.whole)
        })
        .collect()
}

#[test]
fn find_reads_the_text_as_shown() {
    assert_eq!(found("**bo**ld", "bold"), [("bo**ld".to_string(), false)]);
    assert_eq!(
        found("a **bold** word", "bold"),
        [("bold".to_string(), true)]
    );
    assert_eq!(
        found("see [the docs](https://example.com/)", "docs"),
        [("docs".to_string(), true)]
    );
    assert!(found("see [here](https://example.com/)", "example").is_empty());
    assert_eq!(found("2 \\* 3", "* 3"), [("\\* 3".to_string(), true)]);
}

#[test]
fn replace_leaves_a_match_that_crosses_formatting() {
    let mut editor = NoteEditor::load("**bo**ld and bold");
    let first = editor.find("bold")[0];
    assert!(!editor.replace(first, "x"));
    assert_eq!(editor.replace_all("bold", "x"), 1);
    assert_eq!(editor.markdown(), "**bo**ld and x");
}

/// A paste over bytes `from..to`, reported in the order Slint does: the caret
/// first, then the text.
fn paste_over(editor: &mut NoteEditor, from: usize, to: usize, pasted: &str) {
    let focus = editor.focus.expect("a focused block");
    let mut next = editor.blocks[editor.index(focus.block).unwrap()]
        .field(focus.cell)
        .to_string();
    editor.selected(to, from);
    next.replace_range(from..to, pasted);
    let caret = from + pasted.len();
    editor.selected(caret, caret);
    editor.typed(focus.block, &next, caret, Instant::now());
}

#[test]
fn an_address_pasted_over_words_links_them() {
    let mut editor = editing("see http docs| now");
    paste_over(&mut editor, 4, 13, "https://example.com/");
    assert_eq!(
        editor.markdown(),
        "see [http docs](https://example.com/) now"
    );
    press(&mut editor, Press::Undo);
    assert_eq!(editor.markdown(), "see http docs now");
}

#[test]
fn other_pastes_over_words_just_replace_them() {
    for pasted in ["javascript:alert(1)", "two words", "example.com"] {
        let mut editor = editing("see docs|");
        paste_over(&mut editor, 4, 8, pasted);
        assert_eq!(focused(&editor).0, format!("see {pasted}"));
    }
}

#[test]
fn spreadsheet_text_pasted_into_prose_becomes_a_table() {
    let mut editor = editing("before|");
    paste_over(&mut editor, 6, 6, "a\tb|c\n1\t2\n");
    let markdown = editor.markdown();
    assert!(
        markdown.starts_with("before\n\n| a | b\\|c |\n"),
        "{markdown}"
    );
    assert!(markdown.contains("| 1 | 2 |"), "{markdown}");
}

#[test]
fn indented_lines_are_not_taken_for_a_spreadsheet() {
    let mut editor = editing("|");
    paste_over(&mut editor, 0, 0, "\tone\n\ttwo");
    assert!(!editor
        .blocks
        .iter()
        .any(|block| matches!(block.kind, BlockKind::Table(_))));
}

#[test]
fn a_plain_paste_keeps_markers_as_text() {
    let mut editor = editing("|");
    editor.plain = true;
    paste_over(&mut editor, 0, 0, "# a\n1. b\n- **c**\n> d");
    editor.plain = false;
    let reloaded = NoteEditor::load(&editor.markdown());
    let shown: Vec<_> = reloaded
        .blocks
        .iter()
        .map(|block| {
            assert_eq!(block.kind, BlockKind::Paragraph);
            markdown::inline_text(&doc::parse_source(&block.text))
        })
        .collect();
    assert_eq!(shown, ["# a", "1. b", "- **c**", "> d"]);
}
