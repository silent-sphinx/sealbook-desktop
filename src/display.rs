//! Display rules shared with the other Sealbook clients, ported so the desktop app
//! shows the same initials, colours, subtitles and dates as sealbook-web.

use crate::contacts::edit::is_yearless_date;

const MONTHS_EN_GB: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn from_hex(hex: u32) -> Self {
        Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }

    /// `#rrggbb`, with or without the `#`. Nothing else is a colour, so each
    /// caller picks what a malformed one looks like.
    pub fn parse_hex(hex: &str) -> Option<Self> {
        let digits = hex.strip_prefix('#').unwrap_or(hex);
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(digits, 16).ok().map(Self::from_hex)
    }
}

/// Sorts names without regard to case, and by the size of the numbers in them, so
/// "photo 2" comes before "photo 10".
pub fn name_key(name: &str) -> Vec<(char, usize, String)> {
    let name = name.to_lowercase();
    let mut rest = name.as_str();
    let mut key = Vec::new();
    while let Some(first) = rest.chars().next() {
        if first.is_ascii_digit() {
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let number = rest[..end].trim_start_matches('0');
            // With no leading zeros, the longer number is the larger one.
            key.push(('0', number.len(), number.to_string()));
            rest = &rest[end..];
        } else {
            key.push((first, 0, String::new()));
            rest = &rest[first.len_utf8()..];
        }
    }
    key
}

/// "1 note" or "2 notes": the noun with a plural `s` unless there is exactly one.
pub fn counted(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// First letters of the first and last words, or the first character, or "?".
pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    let letters: String = match parts.as_slice() {
        [] => "?".to_string(),
        [only] => only.chars().take(1).collect(),
        [first, .., last] => first.chars().take(1).chain(last.chars().take(1)).collect(),
    };
    letters.to_uppercase()
}

/// Hue derived from a name exactly as sealbook-web's `ContactCard` computes it.
///
/// JavaScript's `<<` truncates to int32 but the subtraction around it does not, so
/// the running value can leave the int32 range. An i64 reproduces that for any
/// realistic name length; plain wrapping i32 arithmetic would not.
pub fn avatar_hue(name: &str) -> u32 {
    let mut hash: i64 = 0;
    for unit in name.encode_utf16() {
        let shifted = i64::from((hash as i32).wrapping_shl(5));
        hash = i64::from(unit) + (shifted - hash);
    }
    (hash.unsigned_abs() % 360) as u32
}

/// Background and text colours for an initials avatar. Dark is the web's
/// hsl(h 30% 25%) and hsl(h 40% 75%); light swaps the two lightnesses so the
/// initials keep their contrast on a pale ground.
pub fn avatar_colours(name: &str, dark: bool) -> (Rgb, Rgb) {
    let hue = avatar_hue(name) as f64;
    if dark {
        (hsl_to_rgb(hue, 0.30, 0.25), hsl_to_rgb(hue, 0.40, 0.75))
    } else {
        (hsl_to_rgb(hue, 0.40, 0.85), hsl_to_rgb(hue, 0.45, 0.28))
    }
}

/// The light theme's page background, which a tone has to stand out from.
pub const LIGHT_BACKGROUND: Rgb = Rgb(0xf4, 0xf4, 0xf2);
/// WCAG's minimum for graphics and large text; tones are outlines, fills and badges.
const MIN_TONE_CONTRAST: f64 = 3.0;

fn linear(channel: u8) -> f64 {
    let value = f64::from(channel) / 255.0;
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(Rgb(r, g, b): Rgb) -> f64 {
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (hi, lo) = (
        luminance(a).max(luminance(b)),
        luminance(a).min(luminance(b)),
    );
    (hi + 0.05) / (lo + 0.05)
}

/// A book's stored colour is a pastel picked for the dark theme. On the light
/// theme it is darkened toward black, keeping its hue, until it stands out from
/// the page; a colour that already does is left alone.
pub fn tone_on_surface(tone: Rgb, dark: bool) -> Rgb {
    if dark {
        return tone;
    }
    darkened_until(tone, LIGHT_BACKGROUND, MIN_TONE_CONTRAST)
}

/// `tone` darkened toward black in 5% steps, keeping its hue, until it has
/// `min` contrast with `against`; black if no step gets there.
pub fn darkened_until(tone: Rgb, against: Rgb, min: f64) -> Rgb {
    stepped_toward(tone, Rgb(0, 0, 0), against, min)
}

/// `tone` lightened toward white in 5% steps until it has `min` contrast with
/// `against`; white if no step gets there.
pub fn lightened_until(tone: Rgb, against: Rgb, min: f64) -> Rgb {
    stepped_toward(tone, Rgb(255, 255, 255), against, min)
}

fn stepped_toward(tone: Rgb, end: Rgb, against: Rgb, min: f64) -> Rgb {
    (0..=20)
        .map(|step| over(tone, end, f64::from(step) * 0.05))
        .find(|candidate| contrast(*candidate, against) >= min)
        .unwrap_or(end)
}

/// What `top` painted at `alpha` over `under` looks like.
pub fn over(under: Rgb, top: Rgb, alpha: f64) -> Rgb {
    let blend = |below: u8, above: u8| {
        (f64::from(below) * (1.0 - alpha) + f64::from(above) * alpha).round() as u8
    };
    Rgb(
        blend(under.0, top.0),
        blend(under.1, top.1),
        blend(under.2, top.2),
    )
}

fn hsl_to_rgb(hue: f64, saturation: f64, lightness: f64) -> Rgb {
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let sector = hue / 60.0;
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (r, g, b) = match sector as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = lightness - chroma / 2.0;
    let channel = |value: f64| ((value + m) * 255.0).round() as u8;
    Rgb(channel(r), channel(g), channel(b))
}

/// The muted second line of a contact row: first phone, else first email, else organisation.
pub fn subtitle<'a>(
    phones: impl IntoIterator<Item = &'a str>,
    emails: impl IntoIterator<Item = &'a str>,
    organisation: Option<&'a str>,
) -> String {
    let non_empty = |value: &&str| !value.trim().is_empty();
    phones
        .into_iter()
        .find(non_empty)
        .or_else(|| emails.into_iter().find(non_empty))
        .or(organisation.filter(non_empty))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// "29 Sept 2026, 15:21" from Unix seconds, in UTC. The web app formats in the
/// browser's locale and zone; en-GB is what the reference screenshot shows.
pub fn format_timestamp(unix_seconds: i64) -> String {
    let days = unix_seconds.div_euclid(86_400);
    let seconds_of_day = unix_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{day} {} {year}, {:02}:{:02}",
        MONTHS_EN_GB[(month - 1) as usize],
        seconds_of_day / 3600,
        seconds_of_day % 3600 / 60
    )
}

const MONTHS_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The numeric parts of a stored partial date (`YYYY`, `YYYY-MM`, `YYYY-MM-DD`),
/// also taking a month or day typed without its leading zero.
fn partial_date_parts(value: &str) -> Option<(u32, Option<u32>, Option<u32>)> {
    let mut parts = value.trim().split('-');
    let year = parts.next().filter(|year| year.len() == 4)?;
    let number = |part: &str| {
        (!part.is_empty() && part.len() <= 2 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    let year = year
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| year.parse().ok())??;
    let month = match parts.next() {
        Some(part) => Some(number(part)?),
        None => None,
    };
    let day = match parts.next() {
        Some(part) => Some(number(part)?),
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((year, month, day))
}

/// "25 November 2026", "November 2026" or "2026", as the web's
/// `formatPartialDate` shows a stored partial date in en-GB. Anything else is
/// shown as typed.
pub fn format_partial_date(value: &str) -> String {
    let text = value.trim();
    if is_yearless_date(text) {
        let (month, day) = (&text[2..4], &text[5..]);
        let month = month.parse::<usize>().unwrap_or(1);
        return format!(
            "{} {}",
            day.parse::<u32>().unwrap_or(1),
            MONTHS_LONG[month - 1]
        );
    }
    match partial_date_parts(text) {
        Some((year, None, _)) => year.to_string(),
        Some((year, Some(month @ 1..=12), None)) => {
            format!("{} {year}", MONTHS_LONG[month as usize - 1])
        }
        Some((year, Some(month @ 1..=12), Some(day @ 1..=31))) => {
            format!("{day} {} {year}", MONTHS_LONG[month as usize - 1])
        }
        _ => text.to_string(),
    }
}

/// `start` to `end` as one label; an open end reads as "Present".
pub fn format_date_range(start: &str, end: &str) -> String {
    let (from, to) = (format_partial_date(start), format_partial_date(end));
    match (from.is_empty(), to.is_empty()) {
        (false, false) => format!("{from} - {to}"),
        (false, true) => format!("{from} - Present"),
        _ => to,
    }
}

/// A chronological key for a partial date, so `2026-11` sorts with November
/// rather than after every full date. None when nothing datelike is there.
pub fn date_order(value: &str) -> Option<u32> {
    let (year, month, day) = partial_date_parts(value)?;
    Some(year * 10_000 + month.unwrap_or(0) * 100 + day.unwrap_or(0))
}

/// Howard Hinnant's days-to-civil algorithm, so no date crate is needed for mock data.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_sort_by_the_numbers_in_them() {
        let mut names = [
            "Photo 10.jpg",
            "photo 2.jpg",
            "Photo.jpg",
            "photo 002b.jpg",
            "album",
            "99999999999999999999999",
            "100000000000000000000000",
        ];
        names.sort_by_cached_key(|name| name_key(name));
        assert_eq!(
            names,
            [
                "99999999999999999999999",
                "100000000000000000000000",
                "album",
                "photo 2.jpg",
                "photo 002b.jpg",
                "Photo 10.jpg",
                "Photo.jpg",
            ]
        );
    }

    #[test]
    fn a_noun_is_pluralised_unless_there_is_one() {
        assert_eq!(counted(0, "note"), "0 notes");
        assert_eq!(counted(1, "note"), "1 note");
        assert_eq!(counted(2, "note"), "2 notes");
    }

    #[test]
    fn only_six_digit_hex_is_a_colour() {
        assert_eq!(Rgb::parse_hex("#7aa2f7"), Some(Rgb(0x7a, 0xa2, 0xf7)));
        assert_eq!(Rgb::parse_hex("7AA2F7"), Some(Rgb(0x7a, 0xa2, 0xf7)));
        for bad in ["", "#", "#fff", "#7aa2f7ff", "#+aa2f7", "#gggggg", "red"] {
            assert_eq!(Rgb::parse_hex(bad), None, "{bad:?}");
        }
    }

    use super::*;

    #[test]
    fn light_tones_are_darkened_until_they_stand_out_and_dark_ones_are_untouched() {
        let pastel = Rgb::from_hex(0x7aa2f7);
        assert_eq!(tone_on_surface(pastel, true), pastel);
        let light = tone_on_surface(pastel, false);
        assert!(contrast(light, LIGHT_BACKGROUND) >= MIN_TONE_CONTRAST);
        assert!(contrast(pastel, LIGHT_BACKGROUND) < MIN_TONE_CONTRAST);
        // Same hue family: blue stays the strongest channel.
        assert!(light.2 > light.0 && light.2 > light.1);
        // Already strong enough: unchanged. Pure white is darkened all the way to grey, never past black.
        let strong = Rgb(0x20, 0x40, 0x90);
        assert_eq!(tone_on_surface(strong, false), strong);
        assert!(
            contrast(tone_on_surface(Rgb(255, 255, 255), false), LIGHT_BACKGROUND)
                >= MIN_TONE_CONTRAST
        );
    }

    #[test]
    fn initials_use_first_and_last_words() {
        assert_eq!(initials("Owen Marsh"), "OM");
        assert_eq!(initials("  ada   lovelace byron "), "AB");
        assert_eq!(initials("Cher"), "C");
        assert_eq!(initials("   "), "?");
        assert_eq!(initials("élodie roux"), "ÉR");
    }

    #[test]
    fn avatar_hue_matches_the_web_formula() {
        // Expected values come from running sealbook-web's JavaScript loop in Node.
        assert_eq!(avatar_hue("Owen Marsh"), 252);
        assert_eq!(avatar_hue("Ada"), 142);
        assert_eq!(avatar_hue("Zoë Ward"), 190);
        // Leaves the int32 range in JavaScript, where wrapping i32 maths would differ.
        assert_eq!(avatar_hue("Francesca Nwosu-Bellamy"), 67);
    }

    #[test]
    fn avatar_colours_match_css_hsl() {
        let (background, text) = avatar_colours("Owen Marsh", true);
        assert_eq!(background, Rgb(52, 45, 83));
        assert_eq!(text, Rgb(176, 166, 217));
    }

    #[test]
    fn light_avatars_are_pale_with_dark_initials() {
        let (background, text) = avatar_colours("Owen Marsh", false);
        let lightness = |Rgb(r, g, b): Rgb| u32::from(r) + u32::from(g) + u32::from(b);
        assert!(lightness(background) > 600 && lightness(text) < 300);
    }

    #[test]
    fn subtitle_prefers_phone_then_email_then_organisation() {
        let org = Some("Example University");
        assert_eq!(
            subtitle(["+44 7700 900123"], ["a@example.org"], org),
            "+44 7700 900123"
        );
        assert_eq!(subtitle([" "], ["a@example.org"], org), "a@example.org");
        assert_eq!(subtitle([], [], org), "Example University");
        assert_eq!(subtitle([], [], None), "");
    }

    #[test]
    fn partial_dates_read_in_words_and_anything_else_is_left_alone() {
        assert_eq!(format_partial_date("2026-11-05"), "5 November 2026");
        assert_eq!(format_partial_date("2026-11"), "November 2026");
        assert_eq!(format_partial_date(" 2026 "), "2026");
        assert_eq!(format_partial_date("2026-13"), "2026-13");
        assert_eq!(format_partial_date("last spring"), "last spring");
        assert_eq!(format_partial_date("--11-25"), "25 November");
        assert_eq!(format_partial_date("--02-29"), "29 February");
        assert_eq!(format_partial_date("--13-25"), "--13-25");
        assert_eq!(format_partial_date(""), "");
    }

    #[test]
    fn ranges_run_to_the_present_when_open() {
        assert_eq!(format_date_range("2019-03", "2022"), "March 2019 - 2022");
        assert_eq!(format_date_range("2019", ""), "2019 - Present");
        assert_eq!(format_date_range("", "2022"), "2022");
        assert_eq!(format_date_range("", ""), "");
    }

    #[test]
    fn partial_dates_order_at_the_start_of_their_period() {
        assert!(date_order("2026-11") < date_order("2026-11-01"));
        assert!(date_order("2026-9-1") < date_order("2026-10"));
        assert_eq!(date_order("2026"), Some(20_260_000));
        assert_eq!(date_order("soon"), None);
    }

    #[test]
    fn timestamps_format_like_en_gb() {
        // 2026-09-29T15:21:00Z and 2026-10-20T19:45:00Z
        assert_eq!(format_timestamp(1_790_695_260), "29 Sept 2026, 15:21");
        assert_eq!(format_timestamp(1_792_525_500), "20 Oct 2026, 19:45");
        assert_eq!(format_timestamp(0), "1 Jan 1970, 00:00");
        assert_eq!(format_timestamp(951_782_400), "29 Feb 2000, 00:00");
    }
}
