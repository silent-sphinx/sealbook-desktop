//! Display rules shared with the other Sealbook clients, ported so the desktop app
//! shows the same initials, colours, subtitles and dates as sealbook-web.

/// Matches `UNNAMED_CONTACT_NAME` in sealbook-core.
pub const UNNAMED_CONTACT_NAME: &str = "Unnamed contact";

/// Tones for an address book that has no stored colour (sealbook-core `COLLECTION_TONES`).
const COLLECTION_TONES: [u32; 8] = [
    0x7aa2f7, 0x9ece6a, 0xbb9af7, 0xe0af68, 0x7dcfff, 0xf7768e, 0xff9e64, 0x73daca,
];

const MONTHS_EN_GB: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn from_hex(hex: u32) -> Self {
        Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
    }
}

pub fn display_name(name: &str) -> &str {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        UNNAMED_CONTACT_NAME
    } else {
        trimmed
    }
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

/// Background and text colours for an initials avatar: hsl(h 30% 25%) and hsl(h 40% 75%).
pub fn avatar_colours(name: &str) -> (Rgb, Rgb) {
    let hue = avatar_hue(name) as f64;
    (hsl_to_rgb(hue, 0.30, 0.25), hsl_to_rgb(hue, 0.40, 0.75))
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

/// The stored colour, or one derived from the id (sealbook-core `notebook_tone`).
pub fn address_book_tone(id: &str, colour: Option<u32>) -> Rgb {
    if let Some(colour) = colour {
        return Rgb::from_hex(colour);
    }
    let hash = id.encode_utf16().fold(0u32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(u32::from(unit))
    });
    Rgb::from_hex(COLLECTION_TONES[hash as usize % COLLECTION_TONES.len()])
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
    use super::*;

    #[test]
    fn initials_use_first_and_last_words() {
        assert_eq!(initials("Owen Marsh"), "OM");
        assert_eq!(initials("  ada   lovelace byron "), "AB");
        assert_eq!(initials("Cher"), "C");
        assert_eq!(initials("   "), "?");
        assert_eq!(initials("élodie roux"), "ÉR");
    }

    #[test]
    fn display_name_falls_back_when_blank() {
        assert_eq!(display_name("  Ada "), "Ada");
        assert_eq!(display_name(" "), UNNAMED_CONTACT_NAME);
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
        let (background, text) = avatar_colours("Owen Marsh");
        assert_eq!(background, Rgb(52, 45, 83));
        assert_eq!(text, Rgb(176, 166, 217));
    }

    #[test]
    fn address_book_tone_prefers_stored_colour() {
        assert_eq!(
            address_book_tone("a", Some(0x123456)),
            Rgb(0x12, 0x34, 0x56)
        );
    }

    #[test]
    fn address_book_tone_hashes_the_id_like_core() {
        // "a" = 97 -> 97 % 8 = 1; "ab" = 97 * 31 + 98 = 3105 -> 1; "b" = 98 -> 2.
        assert_eq!(address_book_tone("a", None), Rgb::from_hex(0x9ece6a));
        assert_eq!(address_book_tone("ab", None), Rgb::from_hex(0x9ece6a));
        assert_eq!(address_book_tone("b", None), Rgb::from_hex(0xbb9af7));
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
    fn timestamps_format_like_en_gb() {
        // 2026-09-29T15:21:00Z and 2026-10-20T19:45:00Z
        assert_eq!(format_timestamp(1_790_695_260), "29 Sept 2026, 15:21");
        assert_eq!(format_timestamp(1_792_525_500), "20 Oct 2026, 19:45");
        assert_eq!(format_timestamp(0), "1 Jan 1970, 00:00");
        assert_eq!(format_timestamp(951_782_400), "29 Feb 2000, 00:00");
    }
}
