//! The read-only "Messages" folder Drive shows: one folder per conversation
//! holding its files. Nothing of it is stored; it is laid over the drive's own
//! folders and files.

use std::collections::{HashMap, HashSet};

use sealbook_core::{
    chat_media_root_id, CoreChatMediaFolder, CoreDriveFile, CoreDriveFolder, CHAT_MEDIA_FOLDER_NAME,
};

use super::model::{visible, FileRef};

#[derive(Default)]
pub struct VirtualDrive {
    pub folders: Vec<CoreDriveFolder>,
    pub files: Vec<CoreDriveFile>,
    /// Every id above, none of which can be changed.
    pub ids: HashSet<String>,
    /// The conversation a folder or file belongs to.
    conversations: HashMap<String, String>,
    /// By conversation, then by stored file.
    refs: HashMap<String, HashMap<String, FileRef>>,
}

fn folder(id: &str, name: &str, parent_id: Option<String>) -> CoreDriveFolder {
    CoreDriveFolder {
        id: id.to_string(),
        name: name.to_string(),
        parent_id,
        color: None,
        created_at: None,
        updated_at: None,
        trashed_at: None,
        readable: true,
        raw: String::new(),
    }
}

impl VirtualDrive {
    pub fn new(tree: Vec<CoreChatMediaFolder>) -> Self {
        let mut drive = Self::default();
        if tree.is_empty() {
            return drive;
        }
        let root = chat_media_root_id();
        drive
            .folders
            .push(folder(&root, CHAT_MEDIA_FOLDER_NAME, None));
        for chat in tree {
            drive
                .folders
                .push(folder(&chat.id, &visible(&chat.name), Some(root.clone())));
            drive
                .conversations
                .insert(chat.id.clone(), chat.conversation_id.clone());
            let refs = drive.refs.entry(chat.conversation_id.clone()).or_default();
            for file in chat.files {
                let name = visible(&file.media.file.filename);
                refs.insert(
                    file.media.file.id.clone(),
                    FileRef {
                        id: file.id.clone(),
                        name: name.clone(),
                        image: file.media.file.mime_type.starts_with("image/"),
                    },
                );
                drive
                    .conversations
                    .insert(file.id.clone(), chat.conversation_id.clone());
                drive.files.push(CoreDriveFile {
                    id: file.id,
                    name,
                    folder_id: chat.id.clone(),
                    file: Some(file.media.file),
                    preview: file.media.preview,
                    modified_at: None,
                    created_at: None,
                    updated_at: None,
                    trashed_at: None,
                    readable: true,
                    raw: String::new(),
                });
            }
        }
        drive.ids = drive
            .folders
            .iter()
            .map(|folder| folder.id.clone())
            .chain(drive.files.iter().map(|file| file.id.clone()))
            .collect();
        drive
    }

    pub fn conversation_of(&self, id: &str) -> Option<&str> {
        self.conversations.get(id).map(String::as_str)
    }

    /// The files of a conversation, by the id its messages use.
    pub fn files_of(&self, conversation: &str) -> Option<&HashMap<String, FileRef>> {
        self.refs.get(conversation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealbook_core::{CoreChatMedia, CoreChatMediaFile, CoreNoteAttachment};

    #[test]
    fn each_conversation_is_a_folder_under_one_read_only_root() {
        assert!(VirtualDrive::new(Vec::new()).folders.is_empty());
        let drive = VirtualDrive::new(vec![CoreChatMediaFolder {
            id: "folder".into(),
            conversation_id: "chat".into(),
            name: "Anna".into(),
            files: vec![CoreChatMediaFile {
                id: "shown".into(),
                media: CoreChatMedia {
                    file: CoreNoteAttachment {
                        id: "stored".into(),
                        filename: "a.jpg".into(),
                        mime_type: "image/jpeg".into(),
                        ..Default::default()
                    },
                    preview: None,
                },
            }],
        }]);
        assert_eq!(drive.folders[0].name, "Messages");
        assert_eq!(drive.folders[1].parent_id, Some(chat_media_root_id()));
        assert_eq!(drive.files[0].folder_id, "folder");
        assert_eq!(drive.ids.len(), 3);
        assert_eq!(drive.conversation_of("shown"), Some("chat"));
        assert!(drive.files_of("chat").unwrap()["stored"].image);
    }
}
