//! The six account accents, as the shared fixture `design/tokens.json` defines them.
//! No Slint types here, so `tests/tokens.rs` can pin this file to the fixture.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentPair {
    pub base: u32,
    pub dim: u32,
}

pub const DEFAULT_ACCENT: &str = "blue";

/// Pastels for the dark surfaces.
pub const ACCENTS_DARK: [(&str, AccentPair); 6] = [
    (
        "blue",
        AccentPair {
            base: 0x7aa2f7,
            dim: 0x5a7fcf,
        },
    ),
    (
        "cyan",
        AccentPair {
            base: 0x7dcfff,
            dim: 0x58a3d4,
        },
    ),
    (
        "green",
        AccentPair {
            base: 0x9ece6a,
            dim: 0x78a44e,
        },
    ),
    (
        "amber",
        AccentPair {
            base: 0xe0af68,
            dim: 0xb4884b,
        },
    ),
    (
        "rose",
        AccentPair {
            base: 0xf0859b,
            dim: 0xc66076,
        },
    ),
    (
        "purple",
        AccentPair {
            base: 0xbb9af7,
            dim: 0x9377cf,
        },
    ),
];

/// Darker pairs that keep 4.5:1 against the light background.
pub const ACCENTS_LIGHT: [(&str, AccentPair); 6] = [
    (
        "blue",
        AccentPair {
            base: 0x3568c9,
            dim: 0x2a54a3,
        },
    ),
    (
        "cyan",
        AccentPair {
            base: 0x0a76a3,
            dim: 0x075f84,
        },
    ),
    (
        "green",
        AccentPair {
            base: 0x3f7d1f,
            dim: 0x32661a,
        },
    ),
    (
        "amber",
        AccentPair {
            base: 0x946000,
            dim: 0x7a4f00,
        },
    ),
    (
        "rose",
        AccentPair {
            base: 0xc2375a,
            dim: 0xa02a49,
        },
    ),
    (
        "purple",
        AccentPair {
            base: 0x7547c9,
            dim: 0x5e38a3,
        },
    ),
];

/// An unknown key (a newer client's accent) falls back to the default, as the web does.
pub fn accent_pair(key: &str, dark: bool) -> AccentPair {
    let table = if dark { &ACCENTS_DARK } else { &ACCENTS_LIGHT };
    let find = |wanted: &str| {
        table
            .iter()
            .find(|(name, _)| *name == wanted)
            .map(|(_, pair)| *pair)
    };
    find(key)
        .or_else(|| find(DEFAULT_ACCENT))
        .expect("the default accent is in the table")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_accent_falls_back_to_the_default() {
        assert_eq!(
            accent_pair("chartreuse", true),
            accent_pair(DEFAULT_ACCENT, true)
        );
        assert_ne!(accent_pair("blue", true), accent_pair("blue", false));
    }
}
