//! The recovery phrase on the system clipboard. It is kept out of clipboard
//! history where the platform allows, and taken back off after `KEEP`, at a
//! lock or at a quit, unless something else has been copied over it since.

use std::time::Duration;

use zeroize::Zeroizing;

/// Long enough to paste into a password manager.
pub(super) const KEEP: Duration = Duration::from_secs(60);

pub(super) trait Board {
    fn put_secret(&mut self, text: &str) -> Result<(), String>;
    fn text(&mut self) -> Option<Zeroizing<String>>;
    fn clear(&mut self) -> Result<(), String>;
}

/// The system clipboard. Opened on first use, so a session that never copies
/// the phrase never touches it, and kept open because on X11 and Wayland the
/// copy lasts only as long as its owner does.
struct SystemBoard(arboard::Clipboard);

impl Board for SystemBoard {
    fn put_secret(&mut self, text: &str) -> Result<(), String> {
        let set = self.0.set();
        #[cfg(target_os = "macos")]
        let set = arboard::SetExtApple::exclude_from_history(set);
        #[cfg(target_os = "windows")]
        let set = arboard::SetExtWindows::exclude_from_monitoring(set);
        #[cfg(all(unix, not(target_os = "macos")))]
        let set = arboard::SetExtLinux::exclude_from_history(set);
        set.text(text).map_err(|error| error.to_string())
    }

    fn text(&mut self) -> Option<Zeroizing<String>> {
        self.0.get_text().ok().map(Zeroizing::new)
    }

    fn clear(&mut self) -> Result<(), String> {
        self.0.clear().map_err(|error| error.to_string())
    }
}

#[derive(Default)]
pub(super) struct SecretClipboard {
    board: Option<Box<dyn Board>>,
    held: Option<Zeroizing<String>>,
}

impl SecretClipboard {
    #[cfg(test)]
    pub(super) fn with_board(board: Box<dyn Board>) -> Self {
        Self {
            board: Some(board),
            held: None,
        }
    }

    pub(super) fn copy(&mut self, text: &str) -> Result<(), String> {
        let board = match &mut self.board {
            Some(board) => board,
            None => {
                let opened = arboard::Clipboard::new().map_err(|error| error.to_string())?;
                self.board.insert(Box::new(SystemBoard(opened)))
            }
        };
        board.put_secret(text)?;
        self.held = Some(Zeroizing::new(text.to_owned()));
        Ok(())
    }

    /// Clears the clipboard if it still holds what was copied. Anything copied
    /// over it since is the person's own and stays.
    pub(super) fn forget(&mut self) {
        let (Some(held), Some(board)) = (self.held.take(), self.board.as_mut()) else {
            return;
        };
        if board.text().as_deref() != Some(&*held) {
            return;
        }
        if let Err(error) = board.clear() {
            eprintln!("could not clear the recovery phrase from the clipboard: {error}");
        }
    }
}

#[cfg(test)]
pub(super) mod fake {
    use std::cell::RefCell;
    use std::rc::Rc;

    use zeroize::Zeroizing;

    use super::Board;

    /// What the fake clipboard holds and whether it was asked to keep it out of history.
    #[derive(Default)]
    pub struct Contents {
        pub text: Option<String>,
        pub secret: bool,
    }

    pub struct FakeBoard(pub Rc<RefCell<Contents>>);

    impl Board for FakeBoard {
        fn put_secret(&mut self, text: &str) -> Result<(), String> {
            *self.0.borrow_mut() = Contents {
                text: Some(text.to_owned()),
                secret: true,
            };
            Ok(())
        }

        fn text(&mut self) -> Option<Zeroizing<String>> {
            self.0.borrow().text.clone().map(Zeroizing::new)
        }

        fn clear(&mut self) -> Result<(), String> {
            *self.0.borrow_mut() = Contents::default();
            Ok(())
        }
    }

    pub fn board() -> (Box<dyn Board>, Rc<RefCell<Contents>>) {
        let contents = Rc::new(RefCell::new(Contents::default()));
        (Box::new(FakeBoard(Rc::clone(&contents))), contents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_kept_out_of_history_and_forgetting_clears_it() {
        let (board, contents) = fake::board();
        let mut clipboard = SecretClipboard::with_board(board);

        clipboard.copy("alpha bravo").unwrap();
        assert_eq!(contents.borrow().text.as_deref(), Some("alpha bravo"));
        assert!(contents.borrow().secret);

        clipboard.forget();
        assert_eq!(contents.borrow().text, None);
    }

    #[test]
    fn something_copied_since_is_left_alone() {
        let (board, contents) = fake::board();
        let mut clipboard = SecretClipboard::with_board(board);
        clipboard.copy("alpha bravo").unwrap();

        contents.borrow_mut().text = Some("the person's own".into());
        clipboard.forget();

        assert_eq!(contents.borrow().text.as_deref(), Some("the person's own"));
    }

    #[test]
    fn forgetting_twice_or_before_any_copy_does_nothing() {
        let (board, contents) = fake::board();
        let mut clipboard = SecretClipboard::with_board(board);
        clipboard.forget();

        clipboard.copy("alpha bravo").unwrap();
        clipboard.forget();
        contents.borrow_mut().text = Some("alpha bravo".into());
        clipboard.forget();

        assert_eq!(
            contents.borrow().text.as_deref(),
            Some("alpha bravo"),
            "only the copy this made is taken back"
        );
    }
}
