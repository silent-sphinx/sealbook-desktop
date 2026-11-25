//! Fictional address books and contacts. The shapes are a trimmed copy of
//! sealbook-core's `CoreAddressBook` and `CoreContact`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    Work,
    Home,
    Mobile,
}

impl ChannelKind {
    pub fn label(self) -> &'static str {
        match self {
            ChannelKind::Work => "Work",
            ChannelKind::Home => "Home",
            ChannelKind::Mobile => "Mobile",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Channel {
    pub kind: ChannelKind,
    pub value: &'static str,
}

#[derive(Clone, Debug)]
pub struct Work {
    pub organisation: &'static str,
    pub title: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Photo {
    Amber,
    Teal,
    Rose,
    Slate,
}

impl Photo {
    pub fn svg(self) -> &'static [u8] {
        match self {
            Photo::Amber => include_bytes!("../assets/avatars/photo-amber.svg"),
            Photo::Teal => include_bytes!("../assets/avatars/photo-teal.svg"),
            Photo::Rose => include_bytes!("../assets/avatars/photo-rose.svg"),
            Photo::Slate => include_bytes!("../assets/avatars/photo-slate.svg"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AddressBook {
    pub id: &'static str,
    pub name: &'static str,
    pub colour: Option<u32>,
    pub archived: bool,
}

#[derive(Clone, Debug)]
pub struct Contact {
    pub id: &'static str,
    pub name: &'static str,
    pub emails: Vec<Channel>,
    pub phones: Vec<Channel>,
    pub work: Option<Work>,
    pub photo: Option<Photo>,
    pub address_book_id: &'static str,
    pub archived: bool,
    pub trashed: bool,
    pub family: Vec<&'static str>,
    pub friends: Vec<&'static str>,
    pub colleagues: Vec<&'static str>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub const SELECTED_BOOK_ID: &str = "example-university";
pub const SELECTED_CONTACT_ID: &str = "owen-marsh";

pub fn address_books() -> Vec<AddressBook> {
    let book = |id, name, colour, archived| AddressBook {
        id,
        name,
        colour: Some(colour),
        archived,
    };
    vec![
        book("personal", "Personal", 0x9ece6a, false),
        book("family", "Family", 0x7aa2f7, false),
        book("local-council", "Local Council", 0xbb9af7, false),
        book("book-club", "Book Club", 0xf7768e, false),
        book("example-university", "Example University", 0x7aa2f7, true),
        book("riverside-academy", "Riverside Academy", 0xf7768e, true),
    ]
}

const UNIVERSITY: &str = "Example University";
const CREATED: i64 = 1_790_695_260; // 29 Sept 2026, 15:21 UTC
const MODIFIED: i64 = 1_792_525_500; // 20 Oct 2026, 19:45 UTC

fn contact(id: &'static str, name: &'static str, book: &'static str) -> Contact {
    Contact {
        id,
        name,
        emails: Vec::new(),
        phones: Vec::new(),
        work: None,
        photo: None,
        address_book_id: book,
        archived: false,
        trashed: false,
        family: Vec::new(),
        friends: Vec::new(),
        colleagues: Vec::new(),
        created_at: CREATED,
        updated_at: CREATED,
    }
}

fn email(kind: ChannelKind, value: &'static str) -> Vec<Channel> {
    vec![Channel { kind, value }]
}

fn phone(value: &'static str) -> Vec<Channel> {
    vec![Channel {
        kind: ChannelKind::Mobile,
        value,
    }]
}

fn university_role(title: &'static str) -> Option<Work> {
    Some(Work {
        organisation: UNIVERSITY,
        title,
    })
}

pub fn contacts() -> Vec<Contact> {
    let uni = SELECTED_BOOK_ID;
    vec![
        Contact {
            phones: phone("+44 7700 900481"),
            photo: Some(Photo::Amber),
            ..contact("amelia-rowe", "Amelia Rowe", uni)
        },
        Contact {
            emails: email(ChannelKind::Work, "f.nwachukwu@example.ac.uk"),
            work: university_role("Research Fellow"),
            colleagues: vec!["owen-marsh"],
            ..contact("felix-nwachukwu", "Felix Nwachukwu", uni)
        },
        Contact {
            emails: email(ChannelKind::Home, "hannah.holt@example.com"),
            photo: Some(Photo::Rose),
            ..contact("hannah-holt", "Hannah Holt", uni)
        },
        Contact {
            phones: phone("+44 7700 900932"),
            ..contact("harriet-kay-bell", "Harriet Kay Bell", uni)
        },
        Contact {
            emails: email(ChannelKind::Work, "o.marsh@example.ac.uk"),
            work: university_role("Cyber Security Lecturer"),
            photo: Some(Photo::Slate),
            colleagues: vec!["felix-nwachukwu", "zachary-reed"],
            updated_at: MODIFIED,
            ..contact(SELECTED_CONTACT_ID, "Owen Marsh", uni)
        },
        Contact {
            emails: email(ChannelKind::Home, "jonah.ellis@example.net"),
            ..contact("jonah-ellis", "Jonah Ellis", uni)
        },
        Contact {
            emails: email(ChannelKind::Home, "jess.hale@example.com"),
            ..contact("jessica-hale", "Jessica Hale", uni)
        },
        Contact {
            work: university_role("Student"),
            ..contact("maya-turner-wells", "Maya Turner-Wells", uni)
        },
        Contact {
            phones: phone("+44 7700 900616"),
            photo: Some(Photo::Teal),
            ..contact("mira-doyle", "Mira Doyle", uni)
        },
        Contact {
            emails: email(ChannelKind::Home, "oscar.whitley@example.net"),
            ..contact("oscar-whitley", "Oscar Whitley", uni)
        },
        Contact {
            emails: email(ChannelKind::Work, "z.reed@example.ac.uk"),
            work: university_role("Senior Lecturer"),
            colleagues: vec!["owen-marsh"],
            ..contact("zachary-reed", "Zachary Reed", uni)
        },
        Contact {
            phones: phone("+44 7700 900127"),
            emails: email(ChannelKind::Home, "sam.carter@example.com"),
            friends: vec!["priya-shah"],
            ..contact("sam-carter", "Sam Carter", "personal")
        },
        Contact {
            emails: email(ChannelKind::Home, "priya.shah@example.org"),
            friends: vec!["sam-carter"],
            ..contact("priya-shah", "Priya Shah", "personal")
        },
        Contact {
            phones: phone("+44 7700 900355"),
            family: vec!["tom-lane"],
            ..contact("ruth-lane", "Ruth Lane", "family")
        },
        Contact {
            phones: phone("+44 7700 900356"),
            family: vec!["ruth-lane"],
            ..contact("tom-lane", "Tom Lane", "family")
        },
        Contact {
            emails: email(ChannelKind::Work, "planning@example.gov.uk"),
            work: Some(Work {
                organisation: "Example Borough Council",
                title: "Planning Officer",
            }),
            ..contact("lena-brooks", "Lena Brooks", "local-council")
        },
        Contact {
            emails: email(ChannelKind::Home, "nina.ford@example.net"),
            ..contact("nina-ford", "Nina Ford", "book-club")
        },
        Contact {
            work: Some(Work {
                organisation: "Riverside Academy",
                title: "Head of Science",
            }),
            ..contact("david-osei", "David Osei", "riverside-academy")
        },
        Contact {
            emails: email(ChannelKind::Home, "kit.morgan@example.com"),
            archived: true,
            ..contact("kit-morgan", "Kit Morgan", "personal")
        },
        Contact {
            phones: phone("+44 7700 900204"),
            archived: true,
            ..contact("leo-grant", "Leo Grant", "book-club")
        },
        Contact {
            emails: email(ChannelKind::Home, "old.address@example.com"),
            trashed: true,
            ..contact("chris-pike", "Chris Pike", "personal")
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_and_links_resolve() {
        let contacts = contacts();
        let ids: HashSet<_> = contacts.iter().map(|contact| contact.id).collect();
        assert_eq!(ids.len(), contacts.len());
        let books: HashSet<_> = address_books().iter().map(|book| book.id).collect();
        for contact in &contacts {
            assert!(books.contains(contact.address_book_id), "{}", contact.id);
            for linked in contact
                .family
                .iter()
                .chain(&contact.friends)
                .chain(&contact.colleagues)
            {
                assert!(
                    ids.contains(linked),
                    "{} links to missing {linked}",
                    contact.id
                );
            }
        }
        assert!(ids.contains(SELECTED_CONTACT_ID));
        assert!(books.contains(SELECTED_BOOK_ID));
    }
}
