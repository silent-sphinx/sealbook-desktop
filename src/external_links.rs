//! What a link leaving the app really opens, checked before the person is
//! asked, so the dialog can name the site and warn when its address is made to
//! look like another.

use unicode_script::{Script, UnicodeScript};
use unicode_security::{skeleton, RestrictionLevel, RestrictionLevelDetection};
use url::{Host, Url};

/// Past this the address is cut short in the dialog. The host is always shown
/// whole, so nothing that decides where the link goes is hidden.
const SHOWN_LIMIT: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Web,
    Email,
    Phone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalLink {
    pub kind: LinkKind,
    /// Exactly what is handed to the system.
    pub target: String,
    /// The site, email address or number, as it reads.
    pub host: String,
    /// The same, as the computer looks it up, when that reads differently.
    pub ascii_host: Option<String>,
    pub warnings: Vec<String>,
}

impl ExternalLink {
    /// The address for the dialog, cut short when very long.
    pub fn shown_target(&self) -> String {
        match self.target.char_indices().nth(SHOWN_LIMIT) {
            Some((at, _)) => format!("{}…", &self.target[..at]),
            None => self.target.clone(),
        }
    }
}

/// The link, if it is a web, email or phone link the app may hand on. Anything
/// else is None, whatever the screen that offered it already checked.
pub fn inspect(raw: &str) -> Option<ExternalLink> {
    let raw = raw.trim();
    let mut link = if let Some(address) = strip_scheme(raw, "mailto:") {
        email(raw, address)?
    } else if let Some(number) = strip_scheme(raw, "tel:") {
        phone(raw, number)?
    } else {
        web(raw)?
    };
    if raw.chars().any(is_hidden) {
        link.warnings.insert(
            0,
            "The link holds hidden characters, which can disguise where it goes.".into(),
        );
    }
    Some(link)
}

fn strip_scheme<'a>(raw: &'a str, scheme: &str) -> Option<&'a str> {
    let head = raw.get(..scheme.len())?;
    head.eq_ignore_ascii_case(scheme)
        .then(|| &raw[scheme.len()..])
}

fn web(raw: &str) -> Option<ExternalLink> {
    let url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let (host, ascii_host, mut warnings) = readable_host(&url)?;
    if !url.username().is_empty() || url.password().is_some() {
        warnings.push(format!(
            "The part before \"@\" is not the site. This link goes to {host}."
        ));
    }
    Some(ExternalLink {
        kind: LinkKind::Web,
        target: url.into(),
        host,
        ascii_host,
        warnings,
    })
}

fn email(raw: &str, address: &str) -> Option<ExternalLink> {
    let address = address.split('?').next().unwrap_or_default();
    let (local, domain) = address.rsplit_once('@')?;
    if local.is_empty() {
        return None;
    }
    // Read as a URL host, which also undoes percent-encoding, so a domain is
    // judged the way the mail app will look it up.
    let url = Url::parse(&format!("http://{domain}/")).ok()?;
    let (host, ascii_host, warnings) = readable_host(&url)?;
    Some(ExternalLink {
        kind: LinkKind::Email,
        target: raw.to_string(),
        host: format!("{local}@{host}"),
        ascii_host: ascii_host.map(|ascii| format!("{local}@{ascii}")),
        warnings,
    })
}

fn phone(raw: &str, number: &str) -> Option<ExternalLink> {
    let plain = |c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | '(' | ')' | ' ');
    if !number.chars().any(|c| c.is_ascii_digit()) || !number.chars().all(plain) {
        return None;
    }
    Some(ExternalLink {
        kind: LinkKind::Phone,
        target: raw.to_string(),
        host: number.to_string(),
        ascii_host: None,
        warnings: Vec::new(),
    })
}

/// The host as it reads, the form it is looked up by when that differs, and
/// what is suspicious about it.
fn readable_host(url: &Url) -> Option<(String, Option<String>, Vec<String>)> {
    let ascii = url.host_str()?.to_string();
    let Some(Host::Domain(domain)) = url.host() else {
        return Some((ascii, None, Vec::new()));
    };
    let (readable, decoded) = idna::domain_to_unicode(domain);
    if decoded.is_err() {
        let warning = "The site's name is encoded in a way that cannot be shown as letters.";
        return Some((ascii, None, vec![warning.into()]));
    }
    let warnings = lookalike_warnings(&readable);
    let ascii_host = (readable != ascii).then_some(ascii);
    Some((readable, ascii_host, warnings))
}

/// Warnings for a host whose letters stand in for others: by Unicode's list of
/// confusable characters (UTS #39), and by a mix of alphabets in one name.
fn lookalike_warnings(host: &str) -> Vec<String> {
    if host.is_ascii() {
        return Vec::new();
    }
    let lookalike: String = host
        .chars()
        .flat_map(|c| -> Vec<char> {
            if c.is_ascii() {
                vec![c]
            } else {
                skeleton(c.encode_utf8(&mut [0; 4])).collect()
            }
        })
        .collect();
    if lookalike.is_ascii() {
        return vec![format!(
            "It reads like {lookalike}, but some of its letters only look like those. \
             It may be imitating that site."
        )];
    }
    let mut warnings = Vec::new();
    for label in host.split('.').filter(|label| !label.is_ascii()) {
        let letters: String = label.chars().filter(|c| *c != '-').collect();
        match letters.as_str().detect_restriction_level() {
            RestrictionLevel::MinimallyRestrictive => warnings.push(format!(
                "\"{label}\" mixes {} letters, a way to imitate another name.",
                joined(&scripts(label))
            )),
            RestrictionLevel::Unrestricted => warnings.push(format!(
                "\"{label}\" uses characters that are not normally part of a name."
            )),
            _ => {}
        }
    }
    warnings
}

fn scripts(label: &str) -> Vec<&'static str> {
    let mut names = Vec::new();
    for c in label.chars() {
        let script = c.script();
        if matches!(script, Script::Common | Script::Inherited | Script::Unknown) {
            continue;
        }
        let name = script.full_name();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn joined(names: &[&str]) -> String {
    match names {
        [] => "different".into(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Characters that take no space or reorder what follows them (Unicode's
/// default-ignorable code points and the bidi controls), so a link can read as
/// something it is not.
fn is_hidden(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{34F}'
            | '\u{61C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warned(raw: &str) -> Vec<String> {
        inspect(raw).expect(raw).warnings
    }

    #[test]
    fn plain_links_are_opened_as_written_without_warnings() {
        let link = inspect(" https://example.com/handbook?x=1#top ").unwrap();
        assert_eq!(link.kind, LinkKind::Web);
        assert_eq!(link.target, "https://example.com/handbook?x=1#top");
        assert_eq!(link.host, "example.com");
        assert_eq!(link.ascii_host, None);
        assert!(link.warnings.is_empty());
    }

    #[test]
    fn only_web_email_and_phone_links_leave_the_app() {
        for raw in [
            "",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hi",
            "sealbook:note/abc",
            "ftp://example.com",
            "smb://server/share",
            "example.com",
            "mailto:",
            "mailto:@example.com",
            "tel:",
            "tel:call me",
        ] {
            assert_eq!(inspect(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn a_name_in_another_alphabet_is_shown_with_how_it_is_looked_up() {
        let link = inspect("https://пример.рф/").unwrap();
        assert_eq!(link.host, "пример.рф");
        assert_eq!(link.ascii_host.as_deref(), Some("xn--e1afmkfd.xn--p1ai"));
        assert!(link.warnings.is_empty(), "{:?}", link.warnings);

        let accented = inspect("https://café.example/").unwrap();
        assert_eq!(accented.host, "café.example");
        assert!(accented.warnings.is_empty(), "{:?}", accented.warnings);
    }

    #[test]
    fn letters_made_to_look_latin_are_named() {
        // Cyrillic а, р, р, ӏ, е.
        let link = inspect("https://\u{430}\u{440}\u{440}\u{4CF}\u{435}.com/").unwrap();
        assert_eq!(link.ascii_host.as_deref(), Some("xn--80ak6aa92e.com"));
        assert_eq!(link.warnings.len(), 1, "{:?}", link.warnings);
        assert!(
            link.warnings[0].contains("apple.com"),
            "{:?}",
            link.warnings
        );

        // Written already encoded, which reads no differently once decoded.
        let encoded = inspect("https://xn--80ak6aa92e.com/").unwrap();
        assert_eq!(encoded.host, "\u{430}\u{440}\u{440}\u{4CF}\u{435}.com");
        assert!(encoded.warnings[0].contains("apple.com"));

        // One Greek omicron among Latin letters.
        assert!(warned("https://g\u{3BF}ogle.com")[0].contains("google.com"));
        // Latin, but not ASCII: dotless i.
        assert!(warned("http://\u{131}bm.com")[0].contains("ibm.com"));
    }

    #[test]
    fn a_mix_of_alphabets_is_named_even_when_not_a_lookalike() {
        // Latin "shop" with Cyrillic "ж", which looks like no Latin letter.
        let warnings = warned("https://shop\u{436}.com");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("Latin and Cyrillic"), "{warnings:?}");
    }

    #[test]
    fn writing_systems_that_mix_by_nature_are_not_flagged() {
        // Kanji with hiragana, as Japanese is written.
        assert!(warned("https://日本語のテスト.jp/").is_empty());
    }

    #[test]
    fn a_name_before_the_at_sign_is_called_out() {
        let link = inspect("https://paypal.com@attacker.example/login").unwrap();
        assert_eq!(link.host, "attacker.example");
        assert_eq!(link.warnings.len(), 1);
        assert!(link.warnings[0].contains("goes to attacker.example"));
    }

    #[test]
    fn hidden_characters_are_called_out() {
        for raw in [
            "https://example.com/\u{202E}fdp.exe",
            "https://exa\u{AD}mple.com/",
            "https://example.com/\u{200B}",
        ] {
            let warnings = warned(raw);
            assert!(
                warnings[0].contains("hidden characters"),
                "{raw:?}: {warnings:?}"
            );
        }
    }

    #[test]
    fn email_domains_are_checked_like_sites() {
        let plain = inspect("mailto:o.marsh@example.ac.uk").unwrap();
        assert_eq!(plain.kind, LinkKind::Email);
        assert_eq!(plain.host, "o.marsh@example.ac.uk");
        assert!(plain.warnings.is_empty());

        // As a note's link markup leaves it: percent-encoded.
        let lookalike = inspect("mailto:help@ex%D0%B0mple.com?subject=hi").unwrap();
        assert_eq!(lookalike.host, "help@ex\u{430}mple.com");
        assert_eq!(
            lookalike.ascii_host.as_deref(),
            Some("help@xn--exmple-4nf.com")
        );
        assert!(lookalike.warnings[0].contains("example.com"));
        assert_eq!(lookalike.target, "mailto:help@ex%D0%B0mple.com?subject=hi");
    }

    #[test]
    fn phone_numbers_are_shown_as_they_are() {
        let link = inspect("tel:+447700900355").unwrap();
        assert_eq!(link.kind, LinkKind::Phone);
        assert_eq!(link.host, "+447700900355");
        assert!(link.warnings.is_empty());
    }

    #[test]
    fn long_addresses_are_cut_short_for_showing_only() {
        let raw = format!("https://example.com/{}", "a".repeat(2000));
        let link = inspect(&raw).unwrap();
        assert_eq!(link.target, raw);
        let shown = link.shown_target();
        assert_eq!(shown.chars().count(), SHOWN_LIMIT + 1);
        assert!(shown.ends_with('…'));
    }
}
