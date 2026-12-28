//! The vault writes behind note actions.

use super::*;

/// A note's write, refused if it would not fit a vault object.
pub(super) fn note_write(
    ctx: &EditContext<'_>,
    id: &str,
    draft: &CoreNoteDraft,
) -> Result<PendingWrite, CoreError> {
    let write = ctx.editor.note(id, draft)?;
    if !model::payload_fits(&write.payload) {
        return Err(CoreError::malformed(
            "This note is too large to store (the limit is 8 MB).",
        ));
    }
    Ok(write)
}

/// The write that copies note `id` as `copy_id`, or none if it has since gone.
pub(super) fn duplicate_writes(
    ctx: &EditContext<'_>,
    id: &str,
    copy_id: &str,
) -> Result<Vec<PendingWrite>, CoreError> {
    ctx.model
        .notes()
        .filter(|note| note.id == id)
        .map(|note| note_write(ctx, copy_id, &model::duplicate_of(note)))
        .collect()
}

/// The writes that move `picked`, and everything inside them, to `target`.
pub(super) fn move_writes(
    ctx: &EditContext<'_>,
    picked: &[String],
    target: &str,
) -> Result<Vec<PendingWrite>, CoreError> {
    let hidden = trash::hidden(ctx.model);
    let notes: Vec<&CoreNote> = ctx
        .model
        .notes()
        .filter(|note| !hidden.contains(&note.id))
        .collect();
    let moving: HashSet<String> = model::with_subtrees(&notes, picked).into_iter().collect();
    notes
        .iter()
        // A note from a newer build is left where it is rather than rewritten.
        .filter(|note| moving.contains(&note.id) && note.readable && note.notebook_id != target)
        .map(|note| {
            let mut draft = model::draft_of(note);
            draft.notebook_id = target.to_string();
            note_write(ctx, &note.id, &draft)
        })
        .collect()
}

/// The writes that make `edit` to `ids`, each from the note as stored now.
pub(super) fn tag_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
    edit: &TagEdit,
) -> Result<Vec<PendingWrite>, CoreError> {
    ctx.model
        .notes()
        // A note from a newer build is left as it is rather than rewritten.
        .filter(|note| ids.contains(&note.id) && note.readable)
        .filter_map(|note| Some((&note.id, model::retagged(note, edit)?)))
        .map(|(id, draft)| note_write(ctx, id, &draft))
        .collect()
}

pub(super) fn trash_writes(
    ctx: &EditContext<'_>,
    ids: &[String],
) -> Result<Vec<PendingWrite>, CoreError> {
    let mut writes = Vec::new();
    for id in ids {
        writes.extend(trash::trash(&ctx.editor, ctx.model, id, ctx.now)?);
    }
    Ok(writes)
}
