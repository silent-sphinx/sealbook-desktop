//! Calendar import and export: ICS through core, and the JSON backup the web
//! writes. A port of the web's `ics.ts` and `CalendarImportExportSection.tsx`.

use sealbook_core::{
    event_parse, ics_parse, ics_write, CoreCalendarEvent, CoreCalendarEventDraft,
    CoreIcsExportEvent,
};
use sealbook_vault::calendar::{event_draft, local_input_to_utc};
use serde_json::{Map, Value};

pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_EVENTS: usize = 1_000;
pub const EXTENSIONS: [&str; 3] = ["ics", "ical", "json"];

#[derive(Clone, Debug, Default)]
pub struct Import {
    pub format: &'static str,
    /// Without a calendar: the host sets the one chosen.
    pub events: Vec<CoreCalendarEventDraft>,
    /// Entries that could not be used.
    pub skipped: usize,
    /// Events whose repeat rule cannot be expressed; they import once.
    pub dropped_rules: u32,
}

/// A time core left as local wall-clock text, as the instant it names in `zone`.
/// A date or an instant is already final.
fn resolved(value: &str, zone: &str) -> Option<String> {
    if !value.contains('T') || value.ends_with('Z') {
        return Some(value.to_string());
    }
    local_input_to_utc(value, zone).map(|instant| instant.replace(".000Z", "Z"))
}

fn from_ics(text: &str, timezone: &str) -> Import {
    let parsed = ics_parse(text);
    let mut skipped = parsed.skipped.len();
    let events = parsed
        .events
        .into_iter()
        .filter_map(|event| {
            let zone = event
                .start_zone
                .clone()
                .unwrap_or_else(|| timezone.to_string());
            let start = resolved(&event.start, &zone);
            let end = match &event.end {
                Some(end) => resolved(end, event.end_zone.as_deref().unwrap_or(timezone)).map(Some),
                None => Some(None),
            };
            let (Some(start), Some(end)) = (start, end) else {
                skipped += 1;
                return None;
            };
            Some(CoreCalendarEventDraft {
                title: event.title,
                start,
                end,
                notes: event.notes,
                location: event.location,
                participants: event.participants,
                timezone: Some(zone),
                recurrence: event.recurrence,
                ..CoreCalendarEventDraft::default()
            })
        })
        .collect();
    Import {
        format: "ICS",
        events,
        skipped,
        dropped_rules: parsed.dropped_rules,
    }
}

/// One backup entry: an event object, or a wrapper with a `payload` string.
fn backup_event(entry: &Value, timezone: &str) -> Option<CoreCalendarEventDraft> {
    let record = entry.as_object()?;
    let mut payload: Map<String, Value> = match record.get("payload") {
        Some(Value::String(text)) => serde_json::from_str(text).ok()?,
        _ => record.clone(),
    };
    if !payload.get("title").is_some_and(Value::is_string)
        || !payload.get("start").is_some_and(Value::is_string)
    {
        return None;
    }
    // The web's backup is its view of each event, which carries these beside
    // the payload's own keys; none of them belongs in a stored event.
    for key in [
        "id",
        "raw",
        "readable",
        "trashedAt",
        "unreadableRecurrence",
        "unreadableAlerts",
    ] {
        payload.remove(key);
    }
    let parsed = event_parse("imported", &Value::Object(payload).to_string());
    if !parsed.readable {
        return None;
    }
    let mut draft = event_draft(parsed);
    draft.raw = None;
    draft.timezone.get_or_insert_with(|| timezone.to_string());
    Some(draft)
}

fn from_json(text: &str, timezone: &str) -> Result<Import, String> {
    let parsed: Value =
        serde_json::from_str(text).map_err(|error| format!("Failed to parse file: {error}"))?;
    let entries = match parsed {
        Value::Array(entries) => entries,
        other => vec![other],
    };
    let events: Vec<CoreCalendarEventDraft> = entries
        .iter()
        .filter_map(|entry| backup_event(entry, timezone))
        .collect();
    Ok(Import {
        format: "JSON",
        skipped: entries.len() - events.len(),
        events,
        dropped_rules: 0,
    })
}

/// Reads a chosen file, or says why it cannot be imported.
pub fn read_import(file_name: &str, bytes: &[u8], timezone: &str) -> Result<Import, String> {
    let extension = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase());
    if !extension.is_some_and(|e| EXTENSIONS.contains(&e.as_str())) {
        return Err("Choose an .ics, .ical or .json file.".into());
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err("Calendar files must be 5 MB or smaller.".into());
    }
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Err(format!("File \"{file_name}\" is empty."));
    }
    let import = if text.trim_start().starts_with(['[', '{']) {
        from_json(text, timezone)?
    } else {
        from_ics(text, timezone)
    };
    if import.events.is_empty() {
        return Err(if import.skipped > 0 {
            format!(
                "No calendar events in \"{file_name}\" could be used: {} could not be read.",
                import.skipped
            )
        } else {
            format!("No calendar events could be parsed from \"{file_name}\". Ensure it is a valid .ics or .json file.")
        });
    }
    if import.events.len() > MAX_EVENTS {
        return Err("Calendar files may contain at most 1,000 events.".into());
    }
    Ok(import)
}

pub fn export_ics(events: &[&CoreCalendarEvent], calendar_name: &str, now: &str) -> String {
    let entries: Vec<CoreIcsExportEvent> = events
        .iter()
        .map(|event| CoreIcsExportEvent {
            id: event.id.clone(),
            event: event_draft((*event).clone()),
        })
        .collect();
    ics_write(&entries, calendar_name, now)
}

/// Each stored payload with its id, so nothing Sealbook keeps is lost.
pub fn export_json(events: &[&CoreCalendarEvent]) -> String {
    let entries: Vec<Value> = events
        .iter()
        .map(|event| {
            let mut object: Map<String, Value> =
                serde_json::from_str(&event.raw).unwrap_or_default();
            object.insert("id".into(), Value::String(event.id.clone()));
            Value::Object(object)
        })
        .collect();
    serde_json::to_string_pretty(&entries).unwrap_or_default()
}

/// `<calendar>-2026-11-26.ics`.
pub fn export_file_name(calendar_name: &str, day: &str, extension: &str) -> String {
    let mut slug = String::new();
    for c in calendar_name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "calendar" } else { slug };
    format!("{slug}-{day}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealbook_core::event_write;

    const SAMPLE: &[u8] =
        include_bytes!("../../../sealbook/crates/sealbook-protocol/fixtures/imports/calendar.ics");

    #[test]
    fn the_shared_ics_sample_imports_with_zones_resolved() {
        let import = read_import("calendar.ics", SAMPLE, "UTC").unwrap();
        assert_eq!(import.format, "ICS");
        assert_eq!(import.events.len(), 7);
        assert!(import.skipped > 0);
        let lunch = import
            .events
            .iter()
            .find(|e| e.title == "Lunch, with Ada")
            .unwrap();
        // 12:30 in London in October is 11:30 UTC.
        assert_eq!(lunch.start, "2026-10-02T11:30:00Z");
        assert_eq!(lunch.timezone.as_deref(), Some("Europe/London"));
        let holiday = import.events.iter().find(|e| e.title == "Holiday").unwrap();
        assert_eq!(
            (holiday.start.as_str(), holiday.end.as_deref()),
            ("2026-12-24", Some("2026-12-27"))
        );
    }

    /// The fields a write adds (stamps, schema version, calendar) are not read
    /// from the file, so the fixture leaves them out, as the web's test does.
    #[test]
    fn the_shared_ics_sample_is_stored_as_every_client_stores_it() {
        let expected: Value = serde_json::from_str(include_str!(
            "../../../sealbook/crates/sealbook-protocol/fixtures/imports/expected.json"
        ))
        .unwrap();
        let import = read_import("calendar.ics", SAMPLE, "Europe/London").unwrap();
        let stored: Vec<Value> = import
            .events
            .iter()
            .map(|draft| {
                let raw = event_write(draft, "2026-11-05T00:00:00Z").unwrap();
                let mut event: Map<String, Value> =
                    serde_json::from_str(&raw.replace(".000Z", "Z")).unwrap();
                for key in ["created", "updated", "createdAt", "updatedAt", "calendarId"] {
                    event.remove(key);
                }
                event.insert("version".into(), "1.0".into());
                Value::Object(event)
            })
            .collect();
        assert_eq!(Value::Array(stored), expected["ics"]["events"]);
        assert_eq!(import.skipped, 1);
    }

    #[test]
    fn refuses_wrong_types_empty_eventless_and_oversized_files() {
        let refusal = |name: &str, bytes: &[u8]| read_import(name, bytes, "UTC").unwrap_err();
        assert_eq!(
            refusal("a.txt", SAMPLE),
            "Choose an .ics, .ical or .json file."
        );
        assert_eq!(refusal("a.ics", b"  "), "File \"a.ics\" is empty.");
        assert!(refusal("a.ics", b"BEGIN:VCALENDAR\nEND:VCALENDAR")
            .starts_with("No calendar events could be parsed"));
        assert!(refusal("a.json", br#"[{"title":"x"}]"#).contains("1 could not be read"));
        assert_eq!(
            refusal("a.ics", &vec![b'a'; MAX_FILE_BYTES + 1]),
            "Calendar files must be 5 MB or smaller."
        );
        assert!(read_import("A.ICAL", SAMPLE, "UTC").is_ok());
    }

    #[test]
    fn refuses_more_than_a_thousand_events() {
        let entry = r#"{"title":"x","start":"2026-01-01"}"#;
        let body = format!("[{}]", vec![entry; MAX_EVENTS + 1].join(","));
        assert_eq!(
            read_import("a.json", body.as_bytes(), "UTC").unwrap_err(),
            "Calendar files may contain at most 1,000 events."
        );
    }

    #[test]
    fn a_json_backup_round_trips_rules_and_reminders() {
        let stored = event_parse(
            "e1",
            r#"{"version":"1.0.0","title":"Gym","start":"2026-11-05","recurrence":{"frequency":"weekly","weekdays":[4]},"alerts":[{"minutesBefore":900}]}"#,
        );
        let text = export_json(&[&stored]);
        assert!(text.contains("\"id\": \"e1\""));
        let import = read_import("b.json", text.as_bytes(), "UTC").unwrap();
        let draft = &import.events[0];
        assert_eq!(draft.recurrence, stored.recurrence);
        assert_eq!(draft.alerts, stored.alerts);
        let written = event_write(draft, "2026-11-05T00:00:00Z").unwrap();
        assert!(!written.contains("\"id\""));
    }

    #[test]
    fn the_webs_view_model_backup_keeps_its_extra_keys_out_of_storage() {
        let text = br#"[{"id":"x","title":"T","start":"2026-11-05","readable":true,"raw":"{}","calendarId":"c"}]"#;
        let draft = &read_import("w.json", text, "UTC").unwrap().events[0];
        let written = event_write(draft, "2026-11-05T00:00:00Z").unwrap();
        for key in ["\"raw\"", "\"readable\"", "\"id\""] {
            assert!(!written.contains(key), "{key} in {written}");
        }
    }

    #[test]
    fn ics_export_reads_back() {
        let import = read_import("calendar.ics", SAMPLE, "UTC").unwrap();
        let stored: Vec<CoreCalendarEvent> = import
            .events
            .iter()
            .enumerate()
            .map(|(i, draft)| {
                let raw = event_write(draft, "2026-11-05T00:00:00Z").unwrap();
                event_parse(&format!("e{i}"), &raw)
            })
            .collect();
        let refs: Vec<&CoreCalendarEvent> = stored.iter().collect();
        let text = export_ics(&refs, "Work", "2026-11-05T00:00:00Z");
        let again = read_import("out.ics", text.as_bytes(), "UTC").unwrap();
        assert_eq!(again.events.len(), stored.len());
    }

    #[test]
    fn names_the_export_after_the_calendar() {
        assert_eq!(
            export_file_name("My Work!", "2026-11-26", "ics"),
            "my-work-2026-11-26.ics"
        );
        assert_eq!(
            export_file_name("???", "2026-11-26", "json"),
            "calendar-2026-11-26.json"
        );
    }
}
