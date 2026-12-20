//! What a screen's trash view lists, and the rules for deleting from it for good.

use std::collections::HashSet;

use sealbook_core::{CoreError, PendingWrite, TrashRoot};
use sealbook_vault::{trash, EditContext};

#[derive(Clone, Debug, PartialEq)]
pub struct TrashRowData {
    pub id: String,
    pub title: String,
    pub detail: String,
}

impl From<&TrashRowData> for crate::TrashRow {
    fn from(row: &TrashRowData) -> Self {
        Self {
            id: row.id.as_str().into(),
            title: row.title.as_str().into(),
            detail: row.detail.as_str().into(),
            is_container: false,
        }
    }
}

/// When the item goes and how much went with it.
pub fn detail(days_left: Option<i64>, contained: u32) -> String {
    let mut parts = Vec::new();
    match days_left {
        Some(1) => parts.push("Deleted for good in 1 day".to_string()),
        Some(days) => parts.push(format!("Deleted for good in {days} days")),
        None => {}
    }
    match contained {
        0 => {}
        1 => parts.push("1 item inside".to_string()),
        count => parts.push(format!("{count} items inside")),
    }
    parts.join("  \u{b7}  ")
}

/// What a screen asks before deleting for good: title, body and confirm label.
pub fn forever_prompt(everything: bool) -> (&'static str, &'static str, &'static str) {
    if everything {
        (
            "Empty the trash?",
            "Everything in it is deleted forever, on every device. This cannot be undone.",
            "Empty trash",
        )
    } else {
        (
            "Delete forever?",
            "This cannot be undone. Anything inside it is deleted too.",
            "Delete forever",
        )
    }
}

/// A row for each root `title` names, in the order given. Roots belonging to
/// another screen are the ones it returns `None` for.
pub fn rows(
    roots: &[TrashRoot],
    title: impl Fn(&TrashRoot) -> Option<String>,
) -> Vec<TrashRowData> {
    roots
        .iter()
        .filter_map(|root| {
            Some(TrashRowData {
                id: root.id.clone(),
                title: title(root)?,
                detail: detail(root.days_left, root.contained),
            })
        })
        .collect()
}

/// The `ids` that `hidden` still holds.
fn still_trashed(ids: &[String], hidden: &HashSet<String>) -> Vec<String> {
    ids.iter()
        .filter(|id| hidden.contains(*id))
        .cloned()
        .collect()
}

/// The write that takes `id` out of the trash, if it is still there to take.
pub fn restore_writes(ctx: &EditContext<'_>, id: &str) -> Result<Vec<PendingWrite>, CoreError> {
    restore_all_writes(ctx, &[id.to_string()])
}

/// Like `restore_writes`, for several.
pub fn restore_all_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
) -> Result<Vec<PendingWrite>, CoreError> {
    still_trashed(ids, &trash::hidden(ctx.model))
        .iter()
        .filter_map(|id| trash::restore(&ctx.editor, ctx.model, id).transpose())
        .collect()
}

/// The deletes for `ids`, leaving out any another device restored while the
/// confirmation was open.
pub fn purge_writes(ctx: &EditContext<'_>, ids: &[String]) -> Vec<PendingWrite> {
    let ids = still_trashed(ids, &trash::hidden(ctx.model));
    trash::purge(&ctx.editor, ctx.model, &ids)
}

/// Like `purge_writes`, for contacts: it also takes the deleted contact out of
/// the cards that link to it.
pub fn purge_unlinking_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
) -> Result<Vec<PendingWrite>, CoreError> {
    let ids = still_trashed(ids, &trash::hidden(ctx.model));
    trash::purge_unlinking(&ctx.editor, ctx.model, &ids)
}

#[cfg(test)]
mod tests {
    use sealbook_core::CorePayloadKind;

    use super::*;

    fn root(id: &str, kind: CorePayloadKind) -> TrashRoot {
        TrashRoot {
            id: id.into(),
            kind,
            trashed_at: "2026-11-27T10:00:00Z".into(),
            days_left: Some(29),
            contained: 2,
        }
    }

    #[test]
    fn rows_keep_only_what_the_screen_names() {
        let roots = [
            root("a", CorePayloadKind::Task),
            root("b", CorePayloadKind::Note),
        ];
        let rows = rows(&roots, |root| {
            (root.kind == CorePayloadKind::Task).then(|| "Mine".to_string())
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "a");
        assert_eq!(
            rows[0].detail,
            "Deleted for good in 29 days  \u{b7}  2 items inside"
        );
    }

    #[test]
    fn an_item_restored_elsewhere_is_not_purged() {
        let hidden = HashSet::from(["a".to_string()]);
        let ids = ["a".to_string(), "b".to_string()];
        assert_eq!(still_trashed(&ids, &hidden), ["a"]);
    }
}
