//! The records the Overview and the search palette read.

use sealbook_core::{
    CoreAddressBook, CoreBookmark, CoreBookmarkCollection, CoreCalendar, CoreCalendarEvent,
    CoreChatConversation, CoreContact, CoreDriveFile, CoreDriveFolder, CoreNote, CoreNotebook,
    CoreTask, CoreTaskList,
};

/// The vault's records, with whatever is in the trash already left out.
#[derive(Default)]
pub struct LiveView<'a> {
    pub contacts: Vec<&'a CoreContact>,
    pub books: Vec<&'a CoreAddressBook>,
    pub calendars: Vec<&'a CoreCalendar>,
    pub events: Vec<&'a CoreCalendarEvent>,
    pub tasks: Vec<&'a CoreTask>,
    pub task_lists: Vec<&'a CoreTaskList>,
    pub notes: Vec<&'a CoreNote>,
    pub notebooks: Vec<&'a CoreNotebook>,
    pub bookmarks: Vec<&'a CoreBookmark>,
    pub collections: Vec<&'a CoreBookmarkCollection>,
    pub drive_files: Vec<&'a CoreDriveFile>,
    pub drive_folders: Vec<&'a CoreDriveFolder>,
    pub chats: Vec<&'a CoreChatConversation>,
}
