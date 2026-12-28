//! Writing decrypted text to a file the person picks.

use std::rc::{Rc, Weak};

use super::Controller;

/// The unlocked session an export began in. The save dialog can stay open for
/// as long as anyone likes, and locking does not close it.
pub(super) struct Session(Weak<()>);

impl Session {
    pub(super) fn is_open(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl Controller {
    pub(super) fn session(&self) -> Session {
        Session(Rc::downgrade(&self.session))
    }

    /// Stops every export that is still waiting for a place to go.
    pub(super) fn end_session(&mut self) {
        self.session = Rc::default();
    }
}

/// Writes `text` to `file`, unless the app has locked since `session` began,
/// even if it is unlocked again by now.
pub(super) async fn write_export(
    session: &Session,
    file: &rfd::FileHandle,
    text: &str,
) -> Result<(), String> {
    if !session.is_open() {
        return Err("the app was locked before the file was saved".into());
    }
    file.write(text.as_bytes())
        .await
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use sealbook_vault::VaultEvent;

    use super::super::lock_tests::{bare_controller, headless_window};
    use super::*;

    /// What is in the file after `session` tries to export into it.
    fn exported(session: &Session) -> (Result<(), String>, String) {
        let path = std::env::temp_dir().join(format!("sealbook-export-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "before").unwrap();
        let result = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(write_export(session, &path.clone().into(), "secret"));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        (result, text)
    }

    #[test]
    fn an_export_is_written_while_the_app_stays_unlocked() {
        let (_screen, ui) = headless_window();
        let controller = bare_controller(&ui);
        assert_eq!(exported(&controller.session()), (Ok(()), "secret".into()));
    }

    #[test]
    fn an_export_left_at_the_save_dialog_writes_nothing_after_a_lock() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let session = controller.session();

        controller.on_vault_event(VaultEvent::Locked);

        let (result, text) = exported(&session);
        assert!(result.is_err());
        assert_eq!(text, "before");
        assert!(exported(&controller.session()).0.is_ok());
    }

    /// The vault takes a moment to answer that it has locked.
    #[test]
    fn asking_for_a_lock_is_enough_to_stop_an_export() {
        let (_screen, ui) = headless_window();
        let mut controller = bare_controller(&ui);
        let session = controller.session();

        controller.lock();

        assert!(exported(&session).0.is_err());
    }
}
