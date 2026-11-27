use sealbook_core::markdown::{self, Block};

use super::*;

fn tables(blocks: &[Block], out: &mut Vec<Table>) {
    for block in blocks {
        match block {
            Block::Table(table) => out.push(table.clone()),
            Block::Quote { blocks } => tables(blocks, out),
            Block::List { items, .. } => {
                for item in items {
                    tables(&item.blocks, out);
                }
            }
            _ => {}
        }
    }
}

fn load(body: &str) -> Grid {
    let mut found = Vec::new();
    tables(&markdown::parse(body), &mut found);
    Grid::from_table(&found[0])
}

fn write(grid: &Grid) -> String {
    markdown::serialize(&[Block::Table(grid.to_table())])
}

/// Every position has exactly one cell, and what is written reads back as the
/// same table.
fn check(grid: &Grid) {
    for row in 0..grid.rows() {
        for column in 0..grid.columns() {
            let covering = grid
                .cells()
                .iter()
                .filter(|cell| cell.covers(row, column))
                .count();
            assert_eq!(covering, 1, "({row}, {column}) in {grid:?}");
        }
    }
    let spans: usize = grid.cells().iter().map(|c| c.rows * c.columns).sum();
    assert_eq!(spans, grid.rows() * grid.columns());
    let written = write(grid);
    assert_eq!(write(&load(&written)), written);
}

fn texts(grid: &Grid) -> Vec<(usize, usize, usize, usize, &str)> {
    grid.cells()
        .iter()
        .map(|c| (c.row, c.column, c.rows, c.columns, c.text.as_str()))
        .collect()
}

const PLAIN: &str = "| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |";

#[test]
fn every_shared_table_is_written_as_core_would_write_it() {
    let text = std::fs::read_to_string(
        "../sealbook/crates/sealbook-protocol/fixtures/notes/markdown-roundtrip.json",
    )
    .unwrap();
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut seen = 0;
    for case in fixture["cases"].as_array().unwrap() {
        let mut found = Vec::new();
        tables(
            &markdown::parse(case["input"].as_str().unwrap()),
            &mut found,
        );
        for table in found {
            let mut grid = Grid::from_table(&table);
            assert_eq!(grid.to_table(), table, "untouched");
            // As it would be written once edited.
            grid.loaded = None;
            // The one difference: core keeps a rowspan running past the last
            // row, where the grid ends it there.
            let mut expected = table.clone();
            let rows = expected.rows.len() as u32 + 1;
            expected.layout.rowspans.retain(|(row, _), span| {
                *span = (*span).min(rows.saturating_sub(*row));
                *span > 1
            });
            assert_eq!(
                write(&grid),
                markdown::serialize(&[Block::Table(expected)]),
                "{table:?}"
            );
            check(&grid);
            seen += 1;
        }
    }
    assert!(seen > 5, "only {seen} tables in the fixture");
}

#[test]
fn a_rowspan_leaves_no_placeholder_cell() {
    let grid =
        load("| a | b |\n| --- | --- |\n| up | 2 |\n|  | 4 |\n<!-- sealbook:table rs=1.0:2 -->");
    assert_eq!(
        texts(&grid),
        [
            (0, 0, 1, 1, "a"),
            (0, 1, 1, 1, "b"),
            (1, 0, 2, 1, "up"),
            (1, 1, 1, 1, "2"),
            (2, 1, 1, 1, "4"),
        ]
    );
}

#[test]
fn spans_that_overlap_or_overrun_still_make_a_grid() {
    for body in [
        "| a | b |\n| --- | --- |\n| 1 | 2 |\n<!-- sealbook:table rs=0.1:2,1.0:3 bg=1.1:red -->",
        "| a |\n| --- |\n| 1 |\n<!-- sealbook:table h=9:40 bg=7.7:red rs=0.0:9 -->",
        "| a | b | c |\n| --- | --- | --- |\n| x | y | z |\n| wide || 3 |\n<!-- sealbook:table rs=1.1:2 -->",
    ] {
        check(&load(body));
    }
}

#[test]
fn rows_and_columns_are_added_and_removed() {
    let mut grid = load(PLAIN);
    grid.insert_row(2);
    grid.insert_column(1);
    assert_eq!((grid.rows(), grid.columns()), (4, 4));
    check(&grid);
    assert_eq!(grid.at(3, 2).unwrap().text, "5");
    assert!(grid.delete_rows(2, 3));
    assert!(grid.delete_columns(1, 2));
    assert_eq!(write(&grid), PLAIN);
}

#[test]
fn deleting_the_header_promotes_the_next_row() {
    let mut grid = load(PLAIN);
    assert!(grid.delete_rows(0, 1));
    assert!(write(&grid).starts_with("| 1 | 2 | 3 |\n| --- |"));
}

#[test]
fn the_last_row_and_column_stay() {
    let mut grid = load("| a |\n| --- |");
    assert!(!grid.delete_rows(0, 1));
    assert!(!grid.delete_columns(0, 1));
}

#[test]
fn merging_keeps_the_text_and_splitting_gives_the_cells_back() {
    let mut grid = load(PLAIN);
    let area = grid.area((1, 0), (2, 1)).unwrap();
    assert_eq!(grid.merge(area), Some((1, 0)));
    let merged = grid.cell((1, 0)).unwrap();
    assert_eq!(
        (merged.rows, merged.columns, merged.text.as_str()),
        (2, 2, "1 2 4 5")
    );
    check(&grid);
    assert!(grid.split((1, 0)));
    assert!(!grid.split((1, 0)));
    assert_eq!(grid.cells().len(), 9);
    check(&grid);
}

#[test]
fn a_selection_grows_to_hold_whole_cells() {
    let mut grid = load(PLAIN);
    grid.merge(grid.area((1, 1), (2, 1)).unwrap());
    let area = grid.area((2, 0), (2, 2)).unwrap();
    assert_eq!((area.top, area.bottom, area.left, area.right), (1, 3, 0, 3));
    assert_eq!(grid.area((1, 1), (1, 1)).unwrap().bottom, 3);
}

#[test]
fn rows_and_columns_through_a_merged_cell_resize_it() {
    let mut grid = load(PLAIN);
    grid.merge(grid.area((1, 0), (2, 1)).unwrap());
    grid.insert_row(2);
    grid.insert_column(1);
    let cell = grid.cell((1, 0)).unwrap();
    assert_eq!((cell.rows, cell.columns), (3, 3));
    check(&grid);
    // The cell's first row goes, and what it holds stays with the rest of it.
    assert!(grid.delete_rows(1, 2));
    assert!(grid.delete_columns(0, 1));
    let cell = grid.cell((1, 0)).unwrap();
    assert_eq!((cell.rows, cell.columns), (2, 2));
    assert_eq!(cell.text, "1 2 4 5");
    check(&grid);
}

#[test]
fn fills_heights_and_alignment_go_into_the_markdown() {
    let mut grid = load(PLAIN);
    let area = grid.area((1, 1), (1, 2)).unwrap();
    grid.set_fill(area, Some(TableFill::Amber));
    grid.set_height(area, Some(48));
    grid.set_align(area, Some(Align::Right));
    assert_eq!(
        write(&grid),
        "| a | b | c |\n| --- | --: | --: |\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n<!-- sealbook:table h=1:48 bg=1.1:amber,1.2:amber -->"
    );
    grid.set_fill(area, None);
    grid.set_height(area, None);
    grid.set_align(area, None);
    assert_eq!(write(&grid), PLAIN);
}

#[test]
fn aligning_under_a_merged_header_aligns_all_of_it() {
    let mut grid = load(PLAIN);
    grid.merge(grid.area((0, 0), (0, 1)).unwrap());
    grid.set_align(grid.area((1, 1), (1, 1)).unwrap(), Some(Align::Center));
    assert_eq!(
        (grid.align(0), grid.align(1), grid.align(2)),
        (Some(Align::Center), Some(Align::Center), None)
    );
    check(&grid);
}

#[test]
fn a_pipe_typed_into_a_cell_stays_in_it() {
    let mut grid = load(PLAIN);
    grid.cell_mut((1, 0)).unwrap().text = "x | y".into();
    let again = load(&write(&grid));
    assert_eq!(again.columns(), 3);
    check(&grid);
}

#[test]
fn long_runs_of_edits_keep_a_whole_grid() {
    let mut grid = load(PLAIN);
    let mut seed = 7u64;
    let mut roll = move |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % below.max(1)
    };
    for step in 0..600 {
        let a = grid.cells()[roll(grid.cells().len())].spot();
        let b = grid.cells()[roll(grid.cells().len())].spot();
        let area = grid.area(a, b).unwrap();
        match roll(7) {
            0 if grid.rows() < 7 => grid.insert_row(roll(grid.rows() + 1)),
            1 if grid.columns() < 7 => grid.insert_column(roll(grid.columns() + 1)),
            2 => {
                grid.delete_rows(area.top, area.top + 1);
            }
            3 => {
                grid.delete_columns(area.left, area.left + 1);
            }
            4 => {
                grid.merge(area);
            }
            5 => {
                grid.split(a);
            }
            _ => grid.set_fill(area, Some(TableFill::Blue)),
        }
        if let Some(cell) = grid.cells.first_mut() {
            cell.text = format!("s{step}");
        }
        check(&grid);
    }
}

const SIZED: &str = "| a | b | c |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n<!-- sealbook:table w=0:600,1:300,2:100 -->";

fn rounded(widths: Vec<f32>) -> Vec<i32> {
    widths.iter().map(|width| width.round() as i32).collect()
}

#[test]
fn each_width_stays_with_its_column() {
    let mut grid = load(SIZED);
    assert_eq!(grid.shares(), [600, 300, 100]);
    grid.insert_column(1);
    assert_eq!(grid.shares(), [600, 0, 300, 100]);
    check(&grid);
    assert!(grid.delete_columns(2, 3));
    assert!(write(&grid).ends_with("<!-- sealbook:table w=0:600,2:100 -->"));
    grid.set_shares(None);
    assert!(!write(&grid).contains("sealbook:table"));
}

#[test]
fn columns_are_sized_by_their_shares() {
    assert_eq!(
        rounded(fit_columns(&[600, 200, 200], 700.0)),
        [420, 140, 140]
    );
    assert_eq!(rounded(fit_columns(&[0, 0, 0, 0], 600.0)), [150; 4]);
    assert_eq!(rounded(fit_columns(&[300, 100, 0], 600.0)), [300, 100, 200]);
}

#[test]
fn narrow_columns_are_held_at_the_minimum_and_never_overflow() {
    assert_eq!(rounded(fit_columns(&[900, 50, 50], 330.0)), [202, 64, 64]);
    assert_eq!(
        rounded(fit_columns(&[500, 440, 30, 30], 400.0)),
        [145, 127, 64, 64]
    );
    assert_eq!(
        rounded(fit_columns(&[500, 1, 1, 1, 1, 1, 1, 1, 1, 1], 330.0)),
        [33; 10]
    );
}

#[test]
fn a_dragged_line_moves_only_its_neighbours() {
    let moved = |line, by| {
        let mut widths = vec![200.0; 3];
        move_line(&mut widths, line, by);
        rounded(widths)
    };
    assert_eq!(moved(1, 50.0), [250, 150, 200]);
    assert_eq!(moved(2, -500.0), [200, 64, 336]);
    assert_eq!(moved(1, 500.0), [336, 64, 200]);
    assert_eq!(moved(0, 50.0), [200; 3]);
    assert_eq!(moved(3, 50.0), [200; 3]);
    assert_eq!(shares_of(&[420.0, 140.0, 140.0]), [600, 200, 200]);
}
