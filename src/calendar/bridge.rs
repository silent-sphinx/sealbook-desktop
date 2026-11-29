//! Puts a calendar [`Snapshot`] and the event dialog on the screen.

use slint::{Color, ComponentHandle, ModelRc, SharedString, VecModel};

use super::model::{
    Block, CalendarRow, Chip, DayColumn, DayEntry, MiniMonth, MonthCell, Snapshot, TaskChip,
};
use crate::app::keyed_model::KeyedModel;
use crate::app::trash_list::TrashRowData;
use crate::display::{contrast, tone_on_surface, Rgb};
use crate::{
    AppWindow, CalBlock, CalCell, CalChip, CalColumn, CalEntry, CalMiniCell, CalMiniMonth, CalTask,
    CalendarBridge, CalendarItem, MenuItem, TrashRow,
};

const DARK_BACKGROUND: Rgb = Rgb(0x16, 0x16, 0x16);
const DARK_TEXT: Rgb = Rgb(0xec, 0xec, 0xec);

pub fn rgb(hex: &str) -> Rgb {
    hex.strip_prefix('#')
        .filter(|digits| digits.len() == 6)
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .map(Rgb::from_hex)
        .unwrap_or(Rgb::from_hex(0x7aa2f7))
}

fn color(Rgb(r, g, b): Rgb) -> Color {
    Color::from_rgb_u8(r, g, b)
}

pub fn hex_color(hex: &str) -> Color {
    color(rgb(hex))
}

/// Text in a calendar's colour on its own tint: the colour where it stands out
/// from the page (as the web's `isLegibleOnDark`), darkened on the light theme.
fn ink(hex: &str, dark: bool) -> Color {
    let tone = rgb(hex);
    if dark {
        if contrast(tone, DARK_BACKGROUND) >= 4.5 {
            color(tone)
        } else {
            color(DARK_TEXT)
        }
    } else {
        color(tone_on_surface(tone, false))
    }
}

fn menu(labels: impl IntoIterator<Item = String>) -> ModelRc<MenuItem> {
    let items: Vec<MenuItem> = labels
        .into_iter()
        .map(|label| MenuItem {
            label: label.into(),
            danger: false,
            ..Default::default()
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

pub fn menu_items(labels: impl IntoIterator<Item = String>) -> ModelRc<MenuItem> {
    menu(labels)
}

fn chip(chip: &Chip, dark: bool) -> CalChip {
    CalChip {
        id: chip.id.as_str().into(),
        source_id: chip.source_id.as_str().into(),
        title: chip.title.as_str().into(),
        time: chip.time.as_str().into(),
        color: hex_color(&chip.color),
        ink: ink(&chip.color, dark),
        bar: chip.bar,
        starts: chip.starts,
        ends: chip.ends,
    }
}

fn chips(list: &[Chip], dark: bool) -> ModelRc<CalChip> {
    ModelRc::new(VecModel::from(
        list.iter().map(|c| chip(c, dark)).collect::<Vec<_>>(),
    ))
}

fn tasks(list: &[TaskChip]) -> ModelRc<CalTask> {
    ModelRc::new(VecModel::from(
        list.iter()
            .map(|task| CalTask {
                id: task.id.as_str().into(),
                title: task.title.as_str().into(),
                time: task.time.as_str().into(),
                overdue: task.overdue,
            })
            .collect::<Vec<_>>(),
    ))
}

fn cell(cell: &MonthCell, dark: bool) -> CalCell {
    CalCell {
        key: cell.key.as_str().into(),
        day: cell.day,
        in_month: cell.in_month,
        weekend: cell.weekend,
        today: cell.today,
        selected: cell.selected,
        rows: chips(&cell.rows, dark),
        more: cell.more as i32,
        tasks: tasks(&cell.tasks),
        more_tasks: cell.more_tasks as i32,
    }
}

fn block(block: &Block, dark: bool) -> CalBlock {
    CalBlock {
        id: block.id.as_str().into(),
        source_id: block.source_id.as_str().into(),
        title: block.title.as_str().into(),
        time: block.time.as_str().into(),
        color: hex_color(&block.color),
        ink: ink(&block.color, dark),
        start: block.start_minutes,
        end: block.end_minutes,
        lane: block.lane,
        lanes: block.lanes,
        compact: block.compact,
    }
}

fn column(column: &DayColumn, dark: bool) -> CalColumn {
    CalColumn {
        key: column.key.as_str().into(),
        weekday: column.weekday.as_str().into(),
        day: column.day,
        today: column.today,
        selected: column.selected,
        all_day: chips(&column.all_day, dark),
        tasks: tasks(&column.tasks),
        blocks: ModelRc::new(VecModel::from(
            column
                .blocks
                .iter()
                .map(|b| block(b, dark))
                .collect::<Vec<_>>(),
        )),
    }
}

fn mini(month: &MiniMonth) -> CalMiniMonth {
    CalMiniMonth {
        title: month.title.as_str().into(),
        current: month.current,
        cells: ModelRc::new(VecModel::from(
            month
                .cells
                .iter()
                .map(|c| CalMiniCell {
                    key: c.key.as_str().into(),
                    day: c.day,
                    today: c.today,
                    selected: c.selected,
                    marked: c.marked,
                })
                .collect::<Vec<_>>(),
        )),
    }
}

fn item(row: &CalendarRow) -> CalendarItem {
    CalendarItem {
        id: row.id.as_str().into(),
        name: row.name.as_str().into(),
        color: hex_color(&row.color),
        shown: row.shown,
        count: row.count as i32,
        favorite: row.favorite,
        archived: row.archived,
        is_default: row.is_default,
    }
}

pub fn entries(list: &[DayEntry]) -> ModelRc<CalEntry> {
    ModelRc::new(VecModel::from(
        list.iter()
            .map(|entry| CalEntry {
                id: entry.id.as_str().into(),
                source_id: entry.source_id.as_str().into(),
                title: entry.title.as_str().into(),
                time: entry.time.as_str().into(),
                color: hex_color(&entry.color),
            })
            .collect::<Vec<_>>(),
    ))
}

pub fn strings(list: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        list.iter()
            .map(|s| SharedString::from(s.as_str()))
            .collect::<Vec<_>>(),
    ))
}

/// The calendar screen's models. The sidebar is keyed so an inline rename
/// keeps its field while a sync lands; the grids are rebuilt whole.
pub struct CalendarView {
    favourites: KeyedModel<CalendarItem, SharedString>,
    calendars: KeyedModel<CalendarItem, SharedString>,
    archived: KeyedModel<CalendarItem, SharedString>,
    trash: KeyedModel<TrashRow, SharedString>,
    last: Option<(Snapshot, bool)>,
}

impl CalendarView {
    pub fn new(ui: &AppWindow) -> Self {
        let view = Self {
            favourites: KeyedModel::new(|row| row.id.clone()),
            calendars: KeyedModel::new(|row| row.id.clone()),
            archived: KeyedModel::new(|row| row.id.clone()),
            trash: KeyedModel::new(|row| row.id.clone()),
            last: None,
        };
        let bridge = ui.global::<CalendarBridge>();
        bridge.set_favourites(view.favourites.model());
        bridge.set_calendars(view.calendars.model());
        bridge.set_archived(view.archived.model());
        bridge.set_trash(view.trash.model());
        view
    }

    pub fn show(&mut self, ui: &AppWindow, mode: i32, snapshot: &Snapshot, dark: bool) {
        let bridge = ui.global::<CalendarBridge>();
        bridge.set_mode(mode);
        bridge.set_heading(snapshot.heading.as_str().into());
        bridge.set_now_minutes(snapshot.now_minutes);
        bridge.set_all_shown(snapshot.all_shown);
        self.favourites
            .apply(snapshot.favourites.iter().map(item).collect());
        self.calendars
            .apply(snapshot.calendars.iter().map(item).collect());
        self.archived
            .apply(snapshot.archived.iter().map(item).collect());

        // The grids only change when what they draw does: a tick of the clock
        // must not rebuild 42 cells.
        let unchanged = self.last.as_ref().is_some_and(|(last, last_dark)| {
            *last_dark == dark
                && last.month == snapshot.month
                && last.columns == snapshot.columns
                && last.year == snapshot.year
                && last.weekday_labels == snapshot.weekday_labels
        });
        if unchanged {
            return;
        }
        let scroll_moved = self.last.as_ref().is_none_or(|(last, _)| {
            last.scroll_minutes != snapshot.scroll_minutes
                || last.columns.first().map(|c| &c.key) != snapshot.columns.first().map(|c| &c.key)
                || last.columns.len() != snapshot.columns.len()
        });
        bridge.set_weekday_labels(strings(&snapshot.weekday_labels));
        bridge.set_month(ModelRc::new(VecModel::from(
            snapshot
                .month
                .iter()
                .map(|c| cell(c, dark))
                .collect::<Vec<_>>(),
        )));
        bridge.set_columns(ModelRc::new(VecModel::from(
            snapshot
                .columns
                .iter()
                .map(|c| column(c, dark))
                .collect::<Vec<_>>(),
        )));
        bridge.set_all_day_rows(snapshot.all_day_rows as i32);
        bridge.set_year(ModelRc::new(VecModel::from(
            snapshot.year.iter().map(mini).collect::<Vec<_>>(),
        )));
        if scroll_moved {
            bridge.set_scroll_minutes(snapshot.scroll_minutes);
            bridge.set_scroll_revision(bridge.get_scroll_revision() + 1);
        }
        self.last = Some((snapshot.clone(), dark));
    }

    pub fn show_trash(&mut self, ui: &AppWindow, rows: &[TrashRowData]) {
        self.trash.apply(rows.iter().map(Into::into).collect());
        ui.global::<CalendarBridge>()
            .set_trash_count(rows.len() as i32);
    }

    /// Forgets the last snapshot, so the next show redraws everything.
    pub fn reset(&mut self) {
        self.last = None;
    }
}
