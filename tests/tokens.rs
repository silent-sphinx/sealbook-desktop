//! Pins the desktop palette to the shared fixture, as web, Android and Firefox pin theirs.
//! The fixture lives in the sealbook repo next to this one.

#[path = "../src/app/accents.rs"]
mod accents;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn fixture() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../sealbook/crates/sealbook-protocol/fixtures/design/tokens.json");
    let text = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "the shared fixture {} must be readable: {error}",
            path.display()
        )
    });
    serde_json::from_str(&text).expect("tokens.json parses")
}

fn hex(value: &Value) -> u32 {
    let text = value
        .as_str()
        .expect("a hex string")
        .trim_start_matches('#');
    u32::from_str_radix(text, 16).expect("six hex digits")
}

/// `name -> (dark, light)` from the `dark ? #x : #y` lines of `ui/theme.slint`.
fn theme_palette() -> BTreeMap<String, (u32, u32)> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint");
    let source = fs::read_to_string(path).expect("theme.slint is readable");
    let mut palette = BTreeMap::new();
    for line in source.lines() {
        let Some(rest) = line.trim().strip_prefix("out property <color> ") else {
            continue;
        };
        let Some((name, value)) = rest.split_once(": dark ? #") else {
            continue;
        };
        let Some((dark, light)) = value.trim_end_matches(';').split_once(" : #") else {
            continue;
        };
        let parse = |text: &str| u32::from_str_radix(text, 16).ok();
        if let (Some(dark), Some(light)) = (parse(dark), parse(light)) {
            palette.insert(name.replace('-', "_"), (dark, light));
        }
    }
    palette
}

#[test]
fn theme_slint_matches_the_surface_colours() {
    let tokens = fixture();
    let palette = theme_palette();
    for name in [
        "bg",
        "panel",
        "surface",
        "elevated",
        "line",
        "line_light",
        "text",
        "mute",
        "danger",
    ] {
        let (dark, light) = palette
            .get(name)
            .unwrap_or_else(|| panic!("theme.slint declares {name}"));
        assert_eq!(*dark, hex(&tokens["colors"][name]), "dark {name}");
        assert_eq!(*light, hex(&tokens["colors_light"][name]), "light {name}");
    }
}

#[test]
fn white_text_on_the_light_accents_is_the_fixture_on_accent() {
    let tokens = fixture();
    assert_eq!(hex(&tokens["colors_light"]["on_accent"]), 0xffffff);
    let source =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint")).unwrap();
    assert!(source.contains("on-accent: dark ? bg : #ffffff;"));
}

#[test]
fn accent_tables_match_the_fixture() {
    let tokens = fixture();
    assert_eq!(
        accents::DEFAULT_ACCENT,
        tokens["default_accent"].as_str().unwrap()
    );
    for (key, table) in [
        ("accents", &accents::ACCENTS_DARK),
        ("accents_light", &accents::ACCENTS_LIGHT),
    ] {
        let expected = tokens[key].as_object().expect("an object of accents");
        assert_eq!(expected.len(), table.len(), "{key} has the same accents");
        for (name, pair) in table {
            assert_eq!(
                pair.base,
                hex(&expected[*name]["base"]),
                "{key} {name} base"
            );
            assert_eq!(pair.dim, hex(&expected[*name]["dim"]), "{key} {name} dim");
        }
    }
}

#[test]
fn slint_defaults_are_the_default_dark_accent() {
    let source =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint")).unwrap();
    let pair = accents::accent_pair(accents::DEFAULT_ACCENT, true);
    assert!(source.contains(&format!("accent: #{:06x};", pair.base)));
    assert!(source.contains(&format!("accent-dim: #{:06x};", pair.dim)));
}

/// Secondary text sits straight on the backdrop, so `mute` has to stay readable
/// where the glow is strongest: the top gradient under the first disc.
#[test]
fn mute_is_readable_where_the_backdrop_glow_is_strongest() {
    let source = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/ui/components/glow.slint"
    ))
    .expect("glow.slint is readable");
    let alphas: Vec<f64> = source
        .split("with-alpha(")
        .skip(1)
        .filter_map(|rest| rest.split_once(')')?.0.parse().ok())
        .filter(|alpha| *alpha > 0.0)
        .collect();
    assert_eq!(alphas.len(), 4, "the top gradient and three discs");
    let peak = 1.0 - (1.0 - alphas[0]) * (1.0 - alphas[1]);

    let luminance = |channels: [f64; 3]| {
        let [r, g, b] = channels.map(|channel| {
            let value = channel / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let channels = |hex: u32| [16, 8, 0].map(|shift| f64::from((hex >> shift) & 0xff));

    let palette = theme_palette();
    for (dark, table) in [
        (true, &accents::ACCENTS_DARK),
        (false, &accents::ACCENTS_LIGHT),
    ] {
        let pick = |name: &str| {
            let (on_dark, on_light) = palette[name];
            channels(if dark { on_dark } else { on_light })
        };
        for (name, pair) in table {
            let (bg, tint) = (pick("bg"), channels(pair.base));
            let washed = [0, 1, 2].map(|i| bg[i] * (1.0 - peak) + tint[i] * peak);
            let (a, b) = (luminance(pick("mute")), luminance(washed));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(
                ratio >= 4.5,
                "{name} (dark: {dark}) leaves mute at {ratio:.2}:1"
            );
        }
    }
}
