//! Between core's search kinds and rows and the screen's.

use sealbook_core::CoreSearchKind;

use super::model::{Marked, RowData};
use crate::{MarkedText, SearchKind, SearchRow};

pub fn kind(kind: CoreSearchKind) -> SearchKind {
    match kind {
        CoreSearchKind::Contact => SearchKind::Contact,
        CoreSearchKind::Event => SearchKind::Event,
        CoreSearchKind::Note => SearchKind::Note,
        CoreSearchKind::Bookmark => SearchKind::Bookmark,
        CoreSearchKind::Task => SearchKind::Task,
        CoreSearchKind::File => SearchKind::File,
        CoreSearchKind::Chat => SearchKind::Chat,
    }
}

pub fn core_kind(kind: SearchKind) -> CoreSearchKind {
    match kind {
        SearchKind::Contact => CoreSearchKind::Contact,
        SearchKind::Event => CoreSearchKind::Event,
        SearchKind::Note => CoreSearchKind::Note,
        SearchKind::Bookmark => CoreSearchKind::Bookmark,
        SearchKind::Task => CoreSearchKind::Task,
        SearchKind::File => CoreSearchKind::File,
        SearchKind::Chat => CoreSearchKind::Chat,
    }
}

fn marked(text: Marked) -> MarkedText {
    MarkedText {
        lead: text.lead.into(),
        hit: text.hit.into(),
        rest: text.rest.into(),
    }
}

pub fn row(data: RowData) -> SearchRow {
    SearchRow {
        kind: kind(data.kind),
        id: data.id.into(),
        heading: data.heading.into(),
        title: data.title.into(),
        marked_title: marked(data.marked_title),
        snippet: data.snippet.into(),
        marked_snippet: marked(data.marked_snippet),
        detail: data.detail.into(),
    }
}
