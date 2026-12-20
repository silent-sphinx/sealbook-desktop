//! What folder uploads could not take, kept until the person dismisses it so an
//! incomplete upload is not mistaken for a whole one.

use std::path::Path;

use crate::display::counted;

#[derive(Debug, Default)]
pub struct LeftOut {
    uploads: usize,
    /// The first folder that was uploaded in part.
    name: String,
    items: usize,
    /// One thing left out, and why.
    example: String,
}

impl LeftOut {
    /// Adds what the upload of the folder `name` left out, by path inside it.
    pub fn add(&mut self, name: &str, items: &[(impl AsRef<Path>, String)]) {
        let Some((path, reason)) = items.first() else {
            return;
        };
        if self.uploads == 0 {
            self.name = name.to_string();
            self.example = format!("\"{}\" ({reason})", path.as_ref().display());
        }
        self.uploads += 1;
        self.items += items.len();
    }

    /// Empty when nothing was left out.
    pub fn text(&self) -> String {
        let what = match self.uploads {
            0 => return String::new(),
            1 => format!("\"{}\" was", self.name),
            uploads => format!("{uploads} folders were"),
        };
        let (items, example) = (self.items, &self.example);
        if items == 1 {
            format!("{what} not fully uploaded. Left out: {example}.")
        } else {
            let items = counted(items, "item");
            format!("{what} not fully uploaded. Left out: {items}, such as {example}.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_names_the_folder_and_what_it_lacks_and_adds_up_several_uploads() {
        let item = |path: &str| (path.to_string(), "no access".to_string());
        let mut left_out = LeftOut::default();
        left_out.add("Whole", &[] as &[(String, String)]);
        assert_eq!(left_out.text(), "");

        left_out.add("Photos", &[item("2025/a.jpg")]);
        assert_eq!(
            left_out.text(),
            "\"Photos\" was not fully uploaded. Left out: \"2025/a.jpg\" (no access)."
        );

        left_out.add("Work", &[item("x"), item("y")]);
        assert_eq!(
            left_out.text(),
            "2 folders were not fully uploaded. Left out: 3 items, such as \"2025/a.jpg\" (no access)."
        );
    }
}
