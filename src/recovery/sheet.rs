//! What the recovery file and the printed sheet say, the text file itself, and
//! reading the words back out of it. The sheet never names the account: a lost
//! copy should not tell its finder whose it is.

use std::fmt::Write;

use zeroize::Zeroizing;

pub const WORD_COUNT: usize = 24;

/// Words per row, in reading order, matching the app's grid.
pub const COLUMNS: usize = 4;

/// The default name in the save dialog. It says what the file is without naming the account.
pub const FILE_NAME: &str = "Sealbook recovery phrase.txt";

/// A real file is about 3 KB; anything far larger is not one.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

pub const TITLE: &str = "Sealbook recovery phrase";

pub const INTRO: &str = "These 24 words are the recovery phrase for a Sealbook account. Together with the account's username, they let whoever holds them reset the password and read everything in the account. Sealbook cannot let you back in without them, so keep them safe and private.";

pub const NO_USERNAME: &str = "The username is left off this sheet on purpose, so a lost copy does not say whose account it opens. Keep the username somewhere else.";

pub const WORDS_HEADING: &str = "Recovery words";

pub const USE_HEADING: &str = "How to use it";

pub const USE_TEXT: &str = "If you forget your password, choose \"Recover with phrase\" on the Sealbook sign-in screen and enter your server and username. Then type these words in order, or choose \"Import recovery file\" and pick the saved file. Recovering gives you a new phrase and this one stops working.";

pub const KEEP_HEADING: &str = "How to keep it safe";

pub const KEEP_POINTS: [&str; 4] = [
    "Best: keep a printed or handwritten copy somewhere private, such as a safe or a locked drawer, and delete any copy on a computer, emptying the trash too.",
    "If you keep it on a computer, put it in a password manager or on an encrypted drive that only you can open.",
    "Do not email it, send it in a message, photograph it, or keep it in a shared or cloud folder.",
    "Making a new phrase in Settings stops this one working. Destroy old copies when that happens.",
];

/// When the sheet was made, so the newest of several copies can be told apart.
pub fn created_line(date: jiff::civil::Date) -> String {
    format!("Created {}", date.strftime("%-d %B %Y"))
}

/// The recovery file: plain text that reads well in any editor and imports back.
pub fn text(words: &[&str], date: jiff::civil::Date) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(TEXT_CAPACITY));
    let rule = |out: &mut String, title: &str, mark: char| {
        out.push_str(title);
        out.push('\n');
        out.extend(std::iter::repeat_n(mark, title.len()));
        out.push_str("\n\n");
    };
    rule(&mut out, &TITLE.to_uppercase(), '=');
    out.push_str(&created_line(date));
    out.push_str("\n\n");
    push_wrapped(&mut out, INTRO, "", "");
    out.push('\n');
    push_wrapped(&mut out, NO_USERNAME, "", "");
    out.push('\n');

    rule(&mut out, &WORDS_HEADING.to_uppercase(), '-');
    let width = words.iter().map(|word| word.len()).max().unwrap_or(0) + 2;
    for row in words.chunks(COLUMNS).enumerate() {
        let (row, chunk) = row;
        out.push_str("  ");
        for (column, word) in chunk.iter().enumerate() {
            let number = row * COLUMNS + column + 1;
            // Written into the wiped buffer, not through a string of its own.
            let pad = if column + 1 == chunk.len() { 0 } else { width };
            let _ = write!(*out, "{number:>2}. {word:<pad$}");
        }
        out.push('\n');
    }
    out.push('\n');

    rule(&mut out, &USE_HEADING.to_uppercase(), '-');
    push_wrapped(&mut out, USE_TEXT, "", "");
    out.push('\n');

    rule(&mut out, &KEEP_HEADING.to_uppercase(), '-');
    for point in KEEP_POINTS {
        push_wrapped(&mut out, point, "- ", "  ");
    }
    out
}

/// More than the file comes to, so that it never grows and leaves the words behind.
const TEXT_CAPACITY: usize = 4096;

const WRAP: usize = 72;

fn push_wrapped(out: &mut String, text: &str, first: &str, rest: &str) {
    let mut line = String::from(first);
    let mut empty = true;
    for word in text.split_whitespace() {
        if !empty && line.len() + 1 + word.len() > WRAP {
            out.push_str(&line);
            out.push('\n');
            line = String::from(rest);
            empty = true;
        }
        if !empty {
            line.push(' ');
        }
        line.push_str(word);
        empty = false;
    }
    out.push_str(&line);
    out.push('\n');
}

#[derive(Debug, PartialEq, Eq)]
pub enum ImportError {
    /// Neither numbered words nor a bare list of the right length.
    NoPhrase,
    /// Numbered words, but some numbers are missing, repeated or out of range.
    Incomplete,
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoPhrase => "That file does not hold a Sealbook recovery phrase.",
            Self::Incomplete => {
                "That file is missing some of the 24 words, or has some twice. Check it and try again."
            }
        })
    }
}

/// The phrase in a recovery file, or in text pasted from one, as one
/// lower-case line. Numbered words ("7. golf") are put in number order and
/// everything around them is ignored; a bare list of 24 words is taken as it is.
pub fn words_from(text: &str) -> Result<Zeroizing<String>, ImportError> {
    let mut numbered: Vec<Option<&str>> = vec![None; WORD_COUNT];
    let mut found = false;
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for pair in tokens.windows(2) {
        let Some(number) = pair[0].strip_suffix('.').and_then(number) else {
            continue;
        };
        if !is_word(pair[1]) {
            continue;
        }
        found = true;
        let slot = number
            .checked_sub(1)
            .and_then(|index| numbered.get_mut(index))
            .ok_or(ImportError::Incomplete)?;
        if slot.replace(pair[1]).is_some() {
            return Err(ImportError::Incomplete);
        }
    }
    let words: Vec<&str> = if found {
        numbered
            .into_iter()
            .collect::<Option<_>>()
            .ok_or(ImportError::Incomplete)?
    } else if tokens.len() == WORD_COUNT && tokens.iter().all(|token| is_word(token)) {
        tokens
    } else {
        return Err(ImportError::NoPhrase);
    };
    let mut phrase = Zeroizing::new(words.join(" "));
    phrase.make_ascii_lowercase();
    Ok(phrase)
}

fn number(text: &str) -> Option<usize> {
    if text.is_empty() || text.len() > 2 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The phrase's words are lower-case English letters; capitals are let through
/// for someone who typed the file out by hand.
fn is_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// Reads a recovery file someone picked. The buffer is wiped once the words are out.
pub fn read_file(path: &std::path::Path) -> Result<Zeroizing<String>, String> {
    let size = std::fs::metadata(path)
        .map_err(|error| format!("Could not read that file: {error}"))?
        .len();
    if size > MAX_FILE_BYTES {
        return Err(ImportError::NoPhrase.to_string());
    }
    let bytes = Zeroizing::new(
        std::fs::read(path).map_err(|error| format!("Could not read that file: {error}"))?,
    );
    let text = std::str::from_utf8(&bytes).map_err(|_| ImportError::NoPhrase.to_string())?;
    words_from(text.trim_start_matches('\u{feff}')).map_err(|error| error.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub const PHRASE: &str = "abandon ability able about above absent absorb abstract absurd \
        abuse access accident account accuse achieve acid acoustic acquire across act action \
        actor actress actual";

    pub fn words() -> Vec<&'static str> {
        PHRASE.split_whitespace().collect()
    }

    pub fn date() -> jiff::civil::Date {
        jiff::civil::date(2026, 12, 15)
    }

    #[test]
    fn the_file_reads_back_as_the_same_phrase() {
        let file = text(&words(), date());
        assert_eq!(words_from(&file).unwrap().as_str(), words().join(" "));
    }

    #[test]
    fn the_file_lays_the_words_out_four_to_a_row() {
        let file = text(&words(), date());
        assert!(file.contains("\n   1. abandon    2. ability    3. able       4. about\n"));
        assert!(file.contains("\n  21. action    22. actor     23. actress   24. actual\n"));
        assert!(file.contains("Created 15 December 2026"));
        assert!(file.lines().all(|line| line.len() <= WRAP), "{}", *file);
    }

    #[test]
    fn the_file_is_plain_ascii_and_names_no_account() {
        let file = text(&words(), date());
        assert!(file.is_ascii());
        assert!(!file.contains("Username:"));
    }

    #[test]
    fn line_endings_capitals_and_a_byte_order_mark_still_import() {
        let file = text(&words(), date()).replace('\n', "\r\n").to_uppercase();
        let dir = scratch("bom");
        let path = dir.join("phrase.txt");
        std::fs::write(&path, format!("\u{feff}{file}")).unwrap();

        assert_eq!(read_file(&path).unwrap().as_str(), words().join(" "));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_bare_list_of_words_imports_in_order() {
        assert_eq!(
            words_from(&format!("  {PHRASE}\n")).unwrap().as_str(),
            words().join(" ")
        );
    }

    #[test]
    fn numbered_words_in_any_order_are_sorted() {
        let shuffled: String = words()
            .iter()
            .enumerate()
            .rev()
            .map(|(index, word)| format!("{}. {word}\n", index + 1))
            .collect();
        assert_eq!(words_from(&shuffled).unwrap().as_str(), words().join(" "));
    }

    #[test]
    fn a_missing_or_repeated_word_is_refused() {
        let file = text(&words(), date());
        assert_eq!(
            words_from(&file.replace("17. acoustic", "")).unwrap_err(),
            ImportError::Incomplete
        );
        assert_eq!(
            words_from(&format!("{}\n 3. again", *file)).unwrap_err(),
            ImportError::Incomplete
        );
        assert_eq!(
            words_from("25. extra").unwrap_err(),
            ImportError::Incomplete
        );
    }

    #[test]
    fn something_else_is_not_taken_for_a_phrase() {
        assert_eq!(words_from("").unwrap_err(), ImportError::NoPhrase);
        assert_eq!(
            words_from("dear diary, today").unwrap_err(),
            ImportError::NoPhrase
        );
        assert_eq!(
            words_from(&PHRASE.replace("act ", "")).unwrap_err(),
            ImportError::NoPhrase
        );
    }

    #[test]
    fn an_oversized_or_binary_file_is_refused() {
        let dir = scratch("odd");
        let big = dir.join("big.txt");
        std::fs::write(&big, vec![b'a'; MAX_FILE_BYTES as usize + 1]).unwrap();
        let binary = dir.join("binary.txt");
        std::fs::write(&binary, [0xff, 0xfe, 0x00, 0x80]).unwrap();

        assert!(read_file(&big).is_err());
        assert!(read_file(&binary).is_err());
        assert!(read_file(&dir.join("absent.txt")).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sealbook-sheet-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
