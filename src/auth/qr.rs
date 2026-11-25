//! Draws a pairing code's QR text as an image. Scanners want dark modules on
//! white whatever the app's theme is, so the colours are fixed.

use qrcode::{Color, QrCode};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const QUIET_MODULES: usize = 4;
const PIXELS_PER_MODULE: usize = 6;

/// The modules row by row, with the quiet zone included, `true` where dark.
fn modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let inner = code.width();
    let side = inner + 2 * QUIET_MODULES;
    let mut grid = vec![false; side * side];
    for (index, colour) in code.to_colors().into_iter().enumerate() {
        let (x, y) = (index % inner, index / inner);
        grid[(y + QUIET_MODULES) * side + x + QUIET_MODULES] = colour == Color::Dark;
    }
    Some((side, grid))
}

pub fn image(text: &str) -> Option<Image> {
    let (side, grid) = modules(text)?;
    let size = side * PIXELS_PER_MODULE;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(size as u32, size as u32);
    let pixels = buffer.make_mut_slice();
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (index % size, index / size);
        let dark = grid[(y / PIXELS_PER_MODULE) * side + x / PIXELS_PER_MODULE];
        let level = if dark { 0 } else { 255 };
        *pixel = Rgba8Pixel::new(level, level, level, 255);
    }
    Some(Image::from_rgba8(buffer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quiet_zone_is_light_and_a_finder_corner_is_dark() {
        let (side, grid) = modules("sealbook:pair:example").unwrap();
        assert!(grid[..side * QUIET_MODULES].iter().all(|dark| !dark));
        assert!(grid[QUIET_MODULES * side + QUIET_MODULES]);
    }

    #[test]
    fn the_image_is_square_and_scaled() {
        let (side, _) = modules("sealbook:pair:example").unwrap();
        let image = image("sealbook:pair:example").unwrap();
        assert_eq!(image.size().width as usize, side * PIXELS_PER_MODULE);
        assert_eq!(image.size().width, image.size().height);
    }
}
