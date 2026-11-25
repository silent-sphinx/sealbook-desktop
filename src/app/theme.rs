//! Light or dark is a device preference; the accent is an account setting.

use slint::language::ColorScheme;
use slint::{Color, ComponentHandle};

use super::accents::accent_pair;
use crate::{AppWindow, Palette, Theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn resolve(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

pub(super) fn colour(hex: u32) -> Color {
    Color::from_rgb_u8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// Whether the OS is in dark mode. Read once, before `apply` overrides the palette:
/// Slint cannot hand the system value back afterwards.
pub fn system_is_dark(ui: &AppWindow) -> bool {
    ui.global::<Palette>().get_color_scheme() == ColorScheme::Dark
}

pub fn apply(ui: &AppWindow, dark: bool, accent_key: &str) {
    let pair = accent_pair(accent_key, dark);
    let theme = ui.global::<Theme>();
    theme.set_dark(dark);
    theme.set_accent(colour(pair.base));
    theme.set_accent_dim(colour(pair.dim));
    // Scroll bars and other std-widgets follow the palette, not `Theme`.
    ui.global::<Palette>().set_color_scheme(if dark {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_resolve() {
        for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            assert_eq!(ThemeMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(ThemeMode::parse("auto"), None);
        assert!(ThemeMode::System.resolve(true));
        assert!(!ThemeMode::System.resolve(false));
        assert!(!ThemeMode::Light.resolve(true));
        assert!(ThemeMode::Dark.resolve(false));
    }
}
