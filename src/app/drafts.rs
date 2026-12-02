//! Forms left open when the vault locks or the app quits. They are sealed in the
//! account's folder by the vault and offered back at the next unlock, once.
//! Notes are not here: they save as they are typed.

use serde::{Deserialize, Serialize};

use crate::bookmarks::model::Form as BookmarkForm;
use crate::calendar::model::Editing as EventForm;
use crate::contacts::edit::Editing as ContactForm;
use crate::tasks::form::Editing as TaskForm;
use sealbook_core::CoreContactDraft;

#[derive(Default, Serialize, Deserialize)]
pub struct Drafts {
    #[serde(default)]
    pub contact: Option<ContactDraft>,
    #[serde(default)]
    pub task: Option<TaskForm>,
    #[serde(default)]
    pub event: Option<EventForm>,
    #[serde(default)]
    pub bookmark: Option<BookmarkDraft>,
}

/// The bookmark pane's fields. An empty `id` is a bookmark not made yet.
#[derive(Serialize, Deserialize)]
pub struct BookmarkDraft {
    pub id: String,
    pub form: BookmarkForm,
}

#[derive(Serialize, Deserialize)]
pub struct ContactDraft {
    pub id: String,
    pub is_new: bool,
    pub draft: CoreContactDraft,
}

impl Drafts {
    pub fn is_empty(&self) -> bool {
        self.contact.is_none()
            && self.task.is_none()
            && self.event.is_none()
            && self.bookmark.is_none()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Nothing usable in what was kept, such as a record from a newer build,
    /// reads as no drafts.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }
}

impl ContactDraft {
    pub fn of(editing: &ContactForm) -> Self {
        Self {
            id: editing.id.clone(),
            is_new: editing.is_new,
            draft: editing.draft.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_kept_comes_back() {
        let kept = Drafts {
            contact: Some(ContactDraft {
                id: "c".into(),
                is_new: true,
                draft: CoreContactDraft {
                    name: "Ada".into(),
                    ..Default::default()
                },
            }),
            task: Some(TaskForm::new(crate::tasks::form::Values {
                title: "Pay rent".into(),
                ..Default::default()
            })),
            event: Some(EventForm::default()),
            bookmark: Some(BookmarkDraft {
                id: String::new(),
                form: BookmarkForm {
                    url: "https://example.com".into(),
                    ..Default::default()
                },
            }),
        };
        let back = Drafts::from_bytes(&kept.to_bytes());
        assert_eq!(back.contact.unwrap().draft.name, "Ada");
        assert_eq!(back.task.unwrap().values.title, "Pay rent");
        assert!(back.event.is_some());
        assert_eq!(back.bookmark.unwrap().form.url, "https://example.com");
    }

    #[test]
    fn damage_and_nothing_read_as_no_drafts() {
        assert!(Drafts::from_bytes(b"").is_empty());
        assert!(Drafts::from_bytes(b"{not json").is_empty());
        assert!(Drafts::from_bytes(b"{}").is_empty());
    }
}
