pub mod bridge;
pub mod model;
pub mod virtual_drive;

#[cfg(test)]
mod model_tests;

use std::sync::Arc;

use sealbook_vault::transfers::DrivePreview;
use sealbook_vault::VaultHandle;

/// Lets imports store a small picture beside each image, as Drive uploads do.
pub fn install_thumbnailer(vault: &VaultHandle) {
    vault.set_thumbnailer(Arc::new(|_, bytes| {
        let (bytes, width, height) = crate::drive::thumbnail::make(bytes)?;
        Some(DrivePreview {
            bytes,
            mime_type: "image/jpeg".into(),
            width,
            height,
        })
    }));
}
