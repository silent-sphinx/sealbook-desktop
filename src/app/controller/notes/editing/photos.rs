//! Adding and resizing photos.

use super::*;
use crate::files;
use crate::images;
use crate::NoticeTone;

/// A photo's name as its alt text, without what would end the markdown early.
pub(super) fn alt_for(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '[' | ']' | '(' | ')') && !c.is_control())
        .collect()
}

/// For the debug driver: adds a picture to the open note by the route a picked
/// file takes.
#[cfg(debug_assertions)]
pub fn drive_attach_photo() {
    with_controller(|controller| {
        let Some(note) = controller.draft_mut().map(|draft| draft.id.clone()) else {
            println!("drive: no open note to attach to");
            return;
        };
        let mut png = std::io::Cursor::new(Vec::new());
        let picture = image::RgbImage::from_fn(320, 200, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 160])
        });
        if let Err(error) = picture.write_to(&mut png, image::ImageFormat::Png) {
            eprintln!("drive photo: {error}");
            return;
        }
        controller.attach_photo(note, None, "drive.png".into(), png.into_inner());
    });
}

impl Controller {
    pub(super) fn resize_photo(&mut self, photo: String, width: i32) {
        let Ok(width) = u32::try_from(width) else {
            return;
        };
        if let Some(draft) = self.draft_mut() {
            draft.widths.insert(photo, width.max(1));
            self.edited();
        }
    }

    /// Asks for a picture and puts it after the block `after`, or at the end.
    pub(super) fn pick_photo(&mut self, after: Option<u64>) {
        let Some(note) = self.draft_mut().map(|draft| draft.id.clone()) else {
            return;
        };
        if self.vault.is_none() {
            toast(
                &self.ui,
                "This is demo data, so photos can't be added.",
                NoticeTone::Info,
            );
            return;
        }
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title("Add a photo")
                .add_filter("Pictures", &["png", "jpg", "jpeg", "gif", "webp"])
                .pick_file()
                .await
            else {
                return;
            };
            let name = file.file_name();
            let path = file.path().to_path_buf();
            let read =
                images::off_thread(move || files::read_capped(&path, attachments::max_size()))
                    .await;
            let bytes = match read {
                Some(Ok(Some(bytes))) => bytes,
                Some(Ok(None)) => {
                    let message = attachments::oversized_message(&[name]).unwrap_or_default();
                    toast(&ui, &message, NoticeTone::Error);
                    return;
                }
                Some(Err(error)) => {
                    toast(
                        &ui,
                        &format!("Could not read \"{name}\": {error}"),
                        NoticeTone::Error,
                    );
                    return;
                }
                None => {
                    toast(
                        &ui,
                        &format!("Could not read \"{name}\"."),
                        NoticeTone::Error,
                    );
                    return;
                }
            };
            with_controller(|controller| controller.attach_photo(note, after, name, bytes));
        });
    }

    /// Uploads a picture and shows it in the note, if that is still open.
    pub(super) fn attach_photo(
        &mut self,
        note: String,
        after: Option<u64>,
        name: String,
        bytes: Vec<u8>,
    ) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let mime = attachments::mime_for(std::path::Path::new(&name));
        let ui = self.ui.clone();
        let _ = slint::spawn_local(async move {
            let prepared =
                crate::images::off_thread(move || (attachments::preview(&bytes), bytes)).await;
            let Some((Some(preview), bytes)) = prepared else {
                toast(
                    &ui,
                    &format!("\"{name}\" is too large, or is not a picture this app can read."),
                    NoticeTone::Error,
                );
                return;
            };
            toast(&ui, &format!("Uploading \"{name}\"..."), NoticeTone::Info);
            let uploaded = match vault.upload_attachment(bytes).await {
                Ok(Ok(uploaded)) => uploaded,
                Ok(Err(error)) => {
                    toast(
                        &ui,
                        &format!("Could not upload \"{name}\": {error}"),
                        NoticeTone::Error,
                    );
                    return;
                }
                Err(_) => return,
            };
            let entry = attachments::entry(&name, mime, &uploaded, Some(preview));
            with_controller(|controller| {
                let Some(draft) = controller.draft_mut().filter(|draft| draft.id == note) else {
                    toast(
                        &controller.ui,
                        "The note was closed before its photo arrived.",
                        NoticeTone::Error,
                    );
                    return;
                };
                let photo = entry.id.clone();
                draft.added.push(entry);
                draft.editor.insert_image(after, photo, alt_for(&name));
                controller.edited();
            });
        });
    }
}
