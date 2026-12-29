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

fn channels(hex: u32) -> [f64; 3] {
    [16, 8, 0].map(|shift| f64::from((hex >> shift) & 0xff))
}

fn over(tint: [f64; 3], alpha: f64, base: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| base[i] * (1.0 - alpha) + tint[i] * alpha)
}

fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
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
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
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
            let washed = over(tint, peak, bg);
            let ratio = contrast(pick("mute"), washed);
            assert!(
                ratio >= 4.5,
                "{name} (dark: {dark}) leaves mute at {ratio:.2}:1"
            );
        }
    }
}

/// The number that follows `marker` in the theme, up to the closing bracket.
fn factor(source: &str, marker: &str) -> f64 {
    source
        .split_once(marker)
        .and_then(|(_, rest)| rest.split_once(')')?.0.parse().ok())
        .unwrap_or_else(|| panic!("a number follows {marker}"))
}

/// Every pairing of a text colour and a background it is used on. Rows are
/// solid, so only the open page has the backdrop glow to allow for.
#[test]
fn text_is_readable_on_every_background_it_is_used_on() {
    let theme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint")).unwrap();
    assert!(theme.contains("accent-ink: dark ? accent : accent-dim;"));
    let selected = factor(&theme, "selected-row: accent.mix(bg, ");
    let hovered = factor(&theme, "row-hover: text.mix(bg, ");
    let strong = factor(&theme, "mute-strong: text.mix(mute, ");
    let soft = factor(&theme, "accent-soft: accent.with-alpha(");
    let faint = factor(&theme, "accent-faint: accent.with-alpha(");
    let card_tint = factor(&theme, "panel-tint: panel.with-alpha(");
    // The top gradient and the disc over it, as `glow.slint` stacks them.
    let glow = 1.0 - (1.0 - 0.045) * (1.0 - 0.055);

    let palette = theme_palette();
    let mut low = Vec::new();
    for (dark, table) in [
        (true, &accents::ACCENTS_DARK),
        (false, &accents::ACCENTS_LIGHT),
    ] {
        let pick = |name: &str| {
            let (on_dark, on_light) = palette
                .get(name)
                .unwrap_or_else(|| panic!("theme.slint declares {name}"));
            channels(if dark { *on_dark } else { *on_light })
        };
        for (name, pair) in table {
            let accent = channels(pair.base);
            let ink = channels(if dark { pair.base } else { pair.dim });
            let (bg, popover, surface) = (pick("bg"), pick("popover"), pick("surface"));
            // The open page, and a card on it.
            let washed = over(accent, glow, bg);
            let page = [washed, over(pick("panel"), card_tint, washed)];
            let rows = [over(accent, selected, bg), over(pick("text"), hovered, bg)];
            let mute_strong = over(pick("text"), strong, pick("mute"));
            let mut check = |what: &str, text: [f64; 3], background: [f64; 3]| {
                let ratio = contrast(text, background);
                if ratio < 4.5 {
                    low.push(format!("{name} (dark: {dark}) {what} at {ratio:.2}:1"));
                }
            };

            for row in rows {
                check("mute on a row", pick("mute"), row);
                check("accent-ink on a row", ink, row);
                check("danger-ink on a row", pick("danger_ink"), row);
            }
            for card in [popover, surface] {
                check("mute on a dialog or menu", pick("mute"), card);
            }
            for under in [page[0], page[1], popover] {
                for text in ["danger_ink", "success", "warning", "info"] {
                    check(text, pick(text), under);
                }
                check("accent-ink", ink, under);
                check("accent-ink on accent-soft", ink, over(accent, soft, under));
                check(
                    "accent-ink on accent-faint",
                    ink,
                    over(accent, faint, under),
                );
                check(
                    "mute-strong on accent-soft",
                    mute_strong,
                    over(accent, soft, under),
                );
                check(
                    "mute-strong on accent-faint",
                    mute_strong,
                    over(accent, faint, under),
                );
            }
            // A status colour on a wash of itself: callouts, chips and banners.
            for under in [bg, pick("panel"), popover] {
                for (text, wash) in [
                    ("danger_ink", "danger"),
                    ("danger_ink", "danger_ink"),
                    ("success", "success"),
                    ("warning", "warning"),
                    ("info", "info"),
                ] {
                    for alpha in [0.1, 0.12, 0.16] {
                        if wash == "success" && alpha > 0.12 {
                            continue;
                        }
                        check(text, pick(text), over(pick(wash), alpha, under));
                    }
                }
            }
        }
    }
    low.sort();
    low.dedup();
    assert!(low.is_empty(), "{low:#?}");
}

/// The Overview adds a disc of its own behind the greeting and the search scopes.
#[test]
fn text_is_readable_on_the_overviews_own_glow() {
    let theme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint")).unwrap();
    let strong = factor(&theme, "mute-strong: text.mix(mute, ");
    let soft = factor(&theme, "accent-soft: accent.with-alpha(");
    let hero = factor(&theme, "accent-glow: accent.with-alpha(");
    let glow = 1.0 - (1.0 - 0.045) * (1.0 - 0.055) * (1.0 - hero);

    let palette = theme_palette();
    let mut low = Vec::new();
    for (dark, table) in [
        (true, &accents::ACCENTS_DARK),
        (false, &accents::ACCENTS_LIGHT),
    ] {
        let pick = |name: &str| {
            let (on_dark, on_light) = palette[name];
            channels(if dark { on_dark } else { on_light })
        };
        for (name, pair) in table {
            let accent = channels(pair.base);
            let ink = channels(if dark { pair.base } else { pair.dim });
            let page = over(accent, glow, pick("bg"));
            let chip = over(accent, soft, pick("popover"));
            let mute_strong = over(pick("text"), strong, pick("mute"));
            for (what, text, under) in [
                ("mute-strong", mute_strong, page),
                ("danger-ink", pick("danger_ink"), page),
                ("accent-ink on a chosen scope", ink, chip),
                ("mute-strong on a chosen scope", mute_strong, chip),
            ] {
                let ratio = contrast(text, under);
                if ratio < 4.5 {
                    low.push(format!("{name} (dark: {dark}) {what} at {ratio:.2}:1"));
                }
            }
        }
    }
    assert!(low.is_empty(), "{low:#?}");
}

/// The plain accent and red fall short as text on a tint, so text takes the ink.
#[test]
fn text_uses_the_ink_colours() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut files = Vec::new();
    slint_files(&ui, &mut files);
    let plain = |line: &str, token: &str| {
        line.match_indices(token).any(|(at, _)| {
            !line[at + token.len()..].starts_with(|c: char| c == '-' || c.is_ascii_alphabetic())
        })
    };
    let mut found = Vec::new();
    for path in &files {
        let source = fs::read_to_string(path).expect("a readable .slint file");
        for (number, line) in source.lines().enumerate() {
            let line = line.trim();
            let text = [
                "color:",
                "default-color:",
                "link-color:",
                "property <color> ink:",
            ]
            .iter()
            .any(|start| line.starts_with(start));
            // The hero's headline is large, and a gradient.
            if text
                && !line.contains("@linear-gradient")
                && (plain(line, "Theme.accent") || plain(line, "Theme.danger"))
            {
                found.push(format!("{}:{}", path.display(), number + 1));
            }
        }
    }
    assert!(found.is_empty(), "use accent-ink or danger-ink: {found:#?}");
}

/// A sent message has to stand off the page, and its time and link have to stay
/// readable on the tint that does it.
#[test]
fn a_sent_bubble_is_visible_and_its_text_readable() {
    let theme = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint")).unwrap();
    let chat = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/ui/components/chat-items.slint"
    ))
    .unwrap();
    let number = |source: &str, marker: &str| -> f64 {
        source
            .split_once(marker)
            .and_then(|(_, rest)| rest.split_once(')')?.0.parse().ok())
            .unwrap_or_else(|| panic!("a number follows {marker}"))
    };
    let (dark_alpha, light_alpha) = theme
        .split_once("bubble-own: accent.with-alpha(dark ? ")
        .and_then(|(_, rest)| rest.split_once(')')?.0.split_once(" : "))
        .expect("bubble-own is a tint of the accent in each theme");
    let time_alpha = number(&chat, "root.message.own ? Theme.text.with-alpha(");
    let picked_alpha = number(&theme, "accent-line: accent.with-alpha(");
    let row_mix = number(&theme, "selected-row: accent.mix(bg, ");
    assert!(chat.contains("background: root.message.picked ? Theme.accent-line"));

    let palette = theme_palette();
    for (dark, alpha, table) in [
        (true, dark_alpha, &accents::ACCENTS_DARK),
        (false, light_alpha, &accents::ACCENTS_LIGHT),
    ] {
        let alpha: f64 = alpha.parse().expect("an alpha");
        let pick = |name: &str| {
            let (on_dark, on_light) = palette[name];
            channels(if dark { on_dark } else { on_light })
        };
        for (name, pair) in table {
            let bubble = over(channels(pair.base), alpha, pick("bg"));
            let time = contrast(over(pick("text"), time_alpha, bubble), bubble);
            let link = contrast(channels(if dark { pair.base } else { pair.dim }), bubble);
            assert!(time >= 4.5, "{name} (dark: {dark}) time at {time:.2}:1");
            assert!(link >= 4.5, "{name} (dark: {dark}) link at {link:.2}:1");
            let row = over(channels(pair.base), row_mix, pick("bg"));
            let picked = over(channels(pair.base), picked_alpha, row);
            let text = contrast(pick("text"), picked);
            assert!(text >= 4.5, "{name} (dark: {dark}) picked at {text:.2}:1");
            let change = contrast(picked, bubble);
            assert!(
                change >= 1.2,
                "{name} (dark: {dark}) picked by {change:.2}:1"
            );
            if !dark {
                let edge = contrast(bubble, pick("bg"));
                assert!(edge >= 1.3, "{name} bubble at {edge:.2}:1 on the page");
            }
        }
    }
}

fn slint_files(dir: &std::path::Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("the ui folder is readable") {
        let path = entry.expect("a folder entry").path();
        if path.is_dir() {
            slint_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "slint") {
            found.push(path);
        }
    }
}

/// A settings page asks for the account password in the prompt, and only once an action needs it.
/// The one page with password fields of its own is where a new password is chosen.
#[test]
fn settings_pages_leave_the_password_to_the_prompt() {
    let mut files = Vec::new();
    slint_files(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/screens/settings"),
        &mut files,
    );
    files.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/components/calendar-data-dialog.slint"),
    );
    let mut labels = Vec::new();
    for path in &files {
        let source = fs::read_to_string(path).expect("a readable .slint file");
        assert!(!source.contains("password: true"), "{}", path.display());
        let lines: Vec<&str> = source.lines().map(str::trim).collect();
        for pair in lines.windows(2) {
            if pair[0].ends_with("PasswordField {") {
                labels.push(pair[1].to_string());
            }
        }
    }
    labels.sort();
    assert_eq!(
        labels,
        [
            "label: \"Confirm new password\";",
            "label: \"New password\";"
        ]
    );
}

/// Corners come from the `radius-*` tokens, or from the element's own size for circles and pills.
#[test]
fn no_corner_radius_is_typed_in_as_a_number() {
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut files = Vec::new();
    slint_files(&ui, &mut files);
    let theme = ui.join("theme.slint");
    let mut typed = Vec::new();
    for path in files.iter().filter(|path| **path != theme) {
        let source = fs::read_to_string(path).expect("a readable .slint file");
        for (number, line) in source.lines().enumerate() {
            let value = line
                .split_once("radius:")
                .map(|(_, value)| value.trim_start());
            if value.is_some_and(|value| value.starts_with(|c: char| c.is_ascii_digit())) {
                typed.push(format!("{}:{}", path.display(), number + 1));
            }
        }
    }
    assert!(typed.is_empty(), "use a radius token: {typed:#?}");
}
