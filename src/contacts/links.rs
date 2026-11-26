//! Links a contact's emails and phone numbers open, by the web's rules
//! (`mailtoHref` and `telHref` in sealbook-web `src/lib/contact.ts`).

const NOT_IN_ADDRESS: &[char] = &['@', '?', '&', '#', '<', '>', ',', ';', '"', '%'];

/// A `mailto:` link for a plain address, or None for anything else, so a value
/// such as "ask at reception" is shown but not opened.
pub fn mailto_href(value: &str) -> Option<String> {
    let address = value.trim();
    let (local, domain) = address.split_once('@')?;
    let plain = |part: &str| {
        !part.is_empty()
            && !part
                .chars()
                .any(|c| c.is_whitespace() || NOT_IN_ADDRESS.contains(&c))
    };
    (plain(local) && plain(domain)).then(|| format!("mailto:{address}"))
}

/// A `tel:` link for a number written with the usual spaces, dashes, dots and
/// brackets, or None for anything else (an extension, a label, a URL).
pub fn tel_href(value: &str) -> Option<String> {
    let digits: String = value
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '.' | '-'))
        .collect();
    let bare = digits.strip_prefix('+').unwrap_or(&digits);
    (bare.len() >= 3 && bare.chars().all(|c| c.is_ascii_digit())).then(|| format!("tel:{digits}"))
}

/// Whether a link handed back by the UI is one these functions would make, so a
/// click can only ever open an email or a call.
pub fn is_contact_href(href: &str) -> bool {
    if let Some(address) = href.strip_prefix("mailto:") {
        return mailto_href(address).as_deref() == Some(href);
    }
    if let Some(number) = href.strip_prefix("tel:") {
        return tel_href(number).as_deref() == Some(href);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_addresses_become_mailto_links() {
        assert_eq!(
            mailto_href(" o.marsh@example.ac.uk ").as_deref(),
            Some("mailto:o.marsh@example.ac.uk")
        );
        for value in [
            "",
            "no-at-sign",
            "a@b@c",
            "@example.com",
            "me@",
            "two words@example.com",
            "me@example.com?subject=hi",
            "a,b@example.com",
        ] {
            assert_eq!(mailto_href(value), None, "{value:?}");
        }
    }

    #[test]
    fn written_numbers_become_tel_links() {
        assert_eq!(
            tel_href("+44 7700 900355").as_deref(),
            Some("tel:+447700900355")
        );
        assert_eq!(
            tel_href("(01632) 960-123").as_deref(),
            Some("tel:01632960123")
        );
        assert_eq!(tel_href("999").as_deref(), Some("tel:999"));
        for value in [
            "",
            "12",
            "+",
            "0161 496 0000 ext 4",
            "https://example.com",
            "++44 1",
        ] {
            assert_eq!(tel_href(value), None, "{value:?}");
        }
    }

    #[test]
    fn only_links_made_here_are_opened() {
        assert!(is_contact_href("mailto:o.marsh@example.ac.uk"));
        assert!(is_contact_href("tel:+447700900355"));
        assert!(!is_contact_href("tel:+44 7700 900355"));
        assert!(!is_contact_href("https://example.com"));
        assert!(!is_contact_href("file:///etc/passwd"));
        assert!(!is_contact_href("mailto:a@b?cc=c@d"));
        assert!(!is_contact_href(""));
    }
}
