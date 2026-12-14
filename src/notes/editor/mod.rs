//! The block editor behind the note page. One block at a time is a text input,
//! holding that block's markdown; the rest are drawn formatted. Everything here
//! is plain data, so editing is tested without a window.

pub mod autosave;
pub mod doc;
pub mod highlight;
pub mod history;
pub mod marks;
pub mod ops;
pub mod rules;
pub mod runs;
pub mod shown;
pub mod table;
