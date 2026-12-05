//! A change to ONE event of a calendar object, made without rewriting the object (docs/design-caldav-carddav.md): the lines the change does not touch stay as they were **byte for byte** (the attendees, the alarms, the
//! properties of the program that made the event and its own folding), because an event that a phone made carries more than a form shows, and writing it again from the fields of a form would lose what the form
//! does not know.
//!
//! What can change: the title (`SUMMARY`), the place (`LOCATION`; empty removes it) and the time of an event whose time is in UTC or is a whole day (a time with a zone, or none, is not changed here: the person types a
//! time in their own zone and the event's zone is another thing the form does not show). An event that repeats (`RRULE`, `RDATE`, an override of an occurrence) is refused: a change to a series is not a change to one event.
//! `DTSTAMP` and `LAST-MODIFIED` are set to `now` and `SEQUENCE` goes up by one, as the standard asks of a changed event.

use crate::content::{self, Component};
use crate::ical;
use crate::recur::format_moment;

/// What to change; `None` leaves a field as it is.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Change {
    pub summary: Option<String>,
    /// `Some("")` removes the place.
    pub location: Option<String>,
    /// `(start, end, all_day)` in seconds since the epoch (UTC; a whole-day event: the UTC midnights of its first day and of the day after its last).
    pub time: Option<(i64, i64, bool)>,
}

/// A text value of iCalendar (RFC 5545 section 3.3.11): backslash, semicolon and comma escaped, a line end written as `\n`.
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// A content line folded at 75 octets (a fold is CRLF and a space), never inside a character.
fn fold(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 8);
    let mut octets = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if octets + n > 75 {
            out.push_str("\r\n ");
            octets = 1;
        }
        out.push(c);
        octets += n;
    }
    out
}

/// One content line of the text with the physical lines it was written on.
struct Logical {
    /// The name, upper case, without the group (`item1.` is dropped).
    name: String,
    /// The first physical line and its folds, with their line breaks, as they were written.
    raw: String,
}

fn logical_lines(text: &str) -> Vec<Logical> {
    let mut out: Vec<Logical> = Vec::new();
    for physical in text.split_inclusive('\n') {
        if physical.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.raw.push_str(physical);
                continue;
            }
        }
        let head = physical.trim_end_matches(['\r', '\n']);
        let name_part = head.split([':', ';']).next().unwrap_or("");
        out.push(Logical { name: name_part.rsplit('.').next().unwrap_or("").to_ascii_uppercase(), raw: physical.to_owned() });
    }
    out
}

fn the_event(root: &Component) -> Result<&Component, &'static str> {
    let events: Vec<&Component> = root.children.iter().filter(|c| c.name == "VEVENT").collect();
    match events.as_slice() {
        [one] if one.prop("RRULE").is_none() && one.prop("RDATE").is_none() && one.prop("RECURRENCE-ID").is_none() => Ok(one),
        [_] => Err("repeats"),
        [] => Err("no event"),
        _ => Err("repeats"),
    }
}

/// The text of the calendar object with `change` made to its event, or why it cannot be (`repeats`, `no event`, `zone`, `invalid`).
pub fn patch_event(text: &str, change: &Change, now: i64) -> Result<String, &'static str> {
    let root = content::parse(text).map_err(|_| "invalid")?;
    let event = the_event(&root)?;
    if let Some((start, end, all_day)) = change.time {
        let utc_or_day = event.prop("DTSTART").is_some_and(|p| p.value.ends_with('Z') || (p.param("VALUE") == Some("DATE") && p.param("TZID").is_none()));
        if !utc_or_day {
            return Err("zone");
        }
        let day = 86_400;
        if end <= start || start < 0 || end - start > 366 * day || (all_day && (start % day != 0 || end % day != 0)) {
            return Err("invalid");
        }
    }
    let sequence = event.prop("SEQUENCE").and_then(|p| p.value.trim().parse::<i64>().ok()).unwrap_or(0) + 1;

    let lines = logical_lines(text);
    let mut out = String::with_capacity(text.len() + 128);
    let mut depth = 0usize;
    let mut in_event = false;
    for l in &lines {
        let up = l.raw.trim_end_matches(['\r', '\n']).to_ascii_uppercase();
        if up.starts_with("BEGIN:") {
            depth += 1;
            if depth == 2 && up == "BEGIN:VEVENT" {
                in_event = true;
            }
        } else if up.starts_with("END:") {
            if depth == 2 && in_event {
                // The event ends here: what was asked for and had no line to replace is written before the END.
                let present = |n: &str| lines_of_event_have(&lines, n);
                if let Some(s) = &change.summary {
                    if !present("SUMMARY") {
                        out.push_str(&fold(&format!("SUMMARY:{}", escape_text(s))));
                        out.push_str("\r\n");
                    }
                }
                if let Some(loc) = &change.location {
                    if !present("LOCATION") && !loc.is_empty() {
                        out.push_str(&fold(&format!("LOCATION:{}", escape_text(loc))));
                        out.push_str("\r\n");
                    }
                }
                if !present("SEQUENCE") {
                    out.push_str(&format!("SEQUENCE:{sequence}\r\n"));
                }
                if !present("LAST-MODIFIED") {
                    out.push_str(&format!("LAST-MODIFIED:{}\r\n", format_moment(now, false)));
                }
                in_event = false;
            }
            depth = depth.saturating_sub(1);
        } else if in_event && depth == 2 {
            let replaced = match l.name.as_str() {
                "SUMMARY" => change.summary.as_ref().map(|s| Some(fold(&format!("SUMMARY:{}", escape_text(s))))),
                "LOCATION" => change.location.as_ref().map(|loc| (!loc.is_empty()).then(|| fold(&format!("LOCATION:{}", escape_text(loc))))),
                "DTSTAMP" => Some(Some(format!("DTSTAMP:{}", format_moment(now, false)))),
                "LAST-MODIFIED" => Some(Some(format!("LAST-MODIFIED:{}", format_moment(now, false)))),
                "SEQUENCE" => Some(Some(format!("SEQUENCE:{sequence}"))),
                "DTSTART" => change.time.map(|(s, _, all_day)| Some(time_line("DTSTART", s, all_day))),
                "DTEND" => change.time.map(|(_, e, all_day)| Some(time_line("DTEND", e, all_day))),
                "DURATION" => change.time.map(|_| None),
                _ => None,
            };
            match replaced {
                Some(Some(new)) => {
                    out.push_str(&new);
                    out.push_str("\r\n");
                }
                Some(None) => {}
                None => out.push_str(&l.raw),
            }
            continue;
        }
        out.push_str(&l.raw);
    }
    // An event that had no DTEND (a start only, or a duration) and a new time: the end is written after the start.
    let result = if change.time.is_some() && !lines_of_event_have(&lines, "DTEND") { add_dtend(&out, change) } else { out };
    // What comes back must still be a calendar object the server accepts, with the same UID.
    let read = ical::read(&result).map_err(|_| "invalid")?;
    if read.uid != ical::read(text).map_err(|_| "invalid")?.uid {
        return Err("invalid");
    }
    Ok(result)
}

fn time_line(name: &str, secs: i64, all_day: bool) -> String {
    if all_day {
        format!("{name};VALUE=DATE:{}", format_moment(secs, true))
    } else {
        format!("{name}:{}", format_moment(secs, false))
    }
}

/// Whether the event of the text has a content line of this name at its own level.
fn lines_of_event_have(lines: &[Logical], name: &str) -> bool {
    let (mut depth, mut in_event) = (0usize, false);
    for l in lines {
        let up = l.raw.trim_end_matches(['\r', '\n']).to_ascii_uppercase();
        if up.starts_with("BEGIN:") {
            depth += 1;
            if depth == 2 && up == "BEGIN:VEVENT" {
                in_event = true;
            }
        } else if up.starts_with("END:") {
            if depth == 2 {
                in_event = false;
            }
            depth = depth.saturating_sub(1);
        } else if in_event && depth == 2 && l.name == name {
            return true;
        }
    }
    false
}

fn add_dtend(text: &str, change: &Change) -> String {
    let Some((_, end, all_day)) = change.time else { return text.to_owned() };
    let mut out = String::with_capacity(text.len() + 32);
    let (mut in_event, mut after_start, mut done) = (false, false, false);
    for physical in text.split_inclusive('\n') {
        // After the whole DTSTART line of the event (with its folded rest); a time zone block has a DTSTART of its own.
        if after_start && !physical.starts_with([' ', '\t']) {
            out.push_str(&time_line("DTEND", end, all_day));
            out.push_str("\r\n");
            (after_start, done) = (false, true);
        }
        out.push_str(physical);
        let up = physical.to_ascii_uppercase();
        if up.starts_with("BEGIN:VEVENT") {
            in_event = true;
        }
        if in_event && !done && up.starts_with("DTSTART") {
            after_start = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn cal(event_lines: &str) -> String {
        format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//phone//EN\r\nBEGIN:VEVENT\r\nUID:ev-1\r\nDTSTAMP:20240101T000000Z\r\n{event_lines}END:VEVENT\r\nEND:VCALENDAR\r\n")
    }

    #[test]
    fn what_is_not_changed_stays_byte_for_byte_and_the_title_and_place_change() {
        let text = cal("DTSTART:20240305T100000Z\r\nDTEND:20240305T110000Z\r\nSUMMARY:Dentist\r\nLOCATION:Old place\r\nATTENDEE;CN=Ada:mailto:ada@example.org\r\nBEGIN:VALARM\r\nTRIGGER:-PT15M\r\nACTION:DISPLAY\r\nEND:VALARM\r\nX-APPLE-STRUCTURED-LOCATION;VALUE=URI:geo:1,2\r\n");
        let out = patch_event(&text, &Change { summary: Some("Dentist, 2nd; visit".into()), location: Some("New".into()), time: None }, NOW).unwrap();
        for kept in ["ATTENDEE;CN=Ada:mailto:ada@example.org\r\n", "BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nACTION:DISPLAY\r\nEND:VALARM\r\n", "X-APPLE-STRUCTURED-LOCATION;VALUE=URI:geo:1,2\r\n", "DTSTART:20240305T100000Z\r\n", "PRODID:-//phone//EN\r\n"] {
            assert!(out.contains(kept), "{kept:?} in {out}");
        }
        assert!(out.contains("SUMMARY:Dentist\\, 2nd\\; visit\r\n") && out.contains("LOCATION:New\r\n") && !out.contains("Old place"), "{out}");
        assert!(out.contains("SEQUENCE:1\r\n") && out.contains(&format!("DTSTAMP:{}\r\n", format_moment(NOW, false))), "{out}");
        assert!(out.contains(&format!("LAST-MODIFIED:{}\r\n", format_moment(NOW, false))));
        assert_eq!(ical::read(&out).unwrap().uid, "ev-1");
    }

    #[test]
    fn a_folded_title_is_replaced_whole_and_the_place_is_added_or_removed() {
        let text = cal("DTSTART:20240305T100000Z\r\nDTEND:20240305T110000Z\r\nSUMMARY:A very long title that the program that made\r\n  it folded onto a second line\r\nSEQUENCE:4\r\n");
        let out = patch_event(&text, &Change { summary: Some("Short".into()), location: Some("Room".into()), time: None }, NOW).unwrap();
        assert!(out.contains("SUMMARY:Short\r\n") && !out.contains("folded") && out.contains("LOCATION:Room\r\n") && out.contains("SEQUENCE:5\r\n"), "{out}");
        let gone = patch_event(&out, &Change { summary: None, location: Some(String::new()), time: None }, NOW).unwrap();
        assert!(!gone.contains("LOCATION"), "{gone}");
        // A long new title is folded at 75 octets and reads back whole.
        let long = "x".repeat(200);
        let folded = patch_event(&text, &Change { summary: Some(long.clone()), location: None, time: None }, NOW).unwrap();
        assert!(folded.lines().all(|l| l.len() <= 76), "{folded}");
        let read = content::parse(&folded).unwrap();
        assert_eq!(read.children[0].prop("SUMMARY").unwrap().value, long);
    }

    #[test]
    fn the_time_of_an_event_in_utc_or_of_a_whole_day_changes_and_a_duration_is_replaced_by_an_end() {
        let text = cal("DTSTART:20240305T100000Z\r\nDURATION:PT1H\r\nSUMMARY:X\r\n");
        let out = patch_event(&text, &Change { summary: None, location: None, time: Some((1_709_634_000, 1_709_637_600, false)) }, NOW).unwrap();
        assert!(out.contains("DTSTART:20240305T102000Z\r\n") && out.contains("DTEND:20240305T112000Z\r\n") && !out.contains("DURATION"), "{out}");
        let day = cal("DTSTART;VALUE=DATE:20240305\r\nDTEND;VALUE=DATE:20240306\r\nSUMMARY:X\r\n");
        let moved = patch_event(&day, &Change { summary: None, location: None, time: Some((19_788 * 86_400, 19_790 * 86_400, true)) }, NOW).unwrap();
        assert!(moved.contains("DTSTART;VALUE=DATE:20240306\r\n") && moved.contains("DTEND;VALUE=DATE:20240308\r\n"), "{moved}");
    }

    #[test]
    fn what_cannot_be_changed_here_is_refused_and_nothing_is_written() {
        let change = Change { summary: Some("x".into()), location: None, time: None };
        // A series, an override, a time with a zone (its time), a floating time, an object with no event, text that is not a calendar.
        assert_eq!(patch_event(&cal("DTSTART:20240305T100000Z\r\nRRULE:FREQ=DAILY\r\n"), &change, NOW), Err("repeats"));
        assert_eq!(patch_event(&cal("DTSTART:20240305T100000Z\r\nRDATE:20240306T100000Z\r\n"), &change, NOW), Err("repeats"));
        assert_eq!(patch_event(&cal("RECURRENCE-ID:20240305T100000Z\r\nDTSTART:20240305T100000Z\r\n"), &change, NOW), Err("repeats"));
        let time = Change { time: Some((1_709_634_000, 1_709_637_600, false)), ..Change::default() };
        assert_eq!(patch_event(&cal("DTSTART;TZID=Europe/Berlin:20240305T090000\r\nDTEND;TZID=Europe/Berlin:20240305T100000\r\n"), &time, NOW), Err("zone"));
        assert_eq!(patch_event(&cal("DTSTART:20240305T090000\r\n"), &time, NOW), Err("zone"));
        // ...but the title of such an event can change: the time stays as it was.
        let titled = patch_event(&cal("DTSTART;TZID=Europe/Berlin:20240305T090000\r\nDTEND;TZID=Europe/Berlin:20240305T100000\r\nSUMMARY:Old\r\n"), &change, NOW).unwrap();
        assert!(titled.contains("DTSTART;TZID=Europe/Berlin:20240305T090000\r\n") && titled.contains("SUMMARY:x\r\n"), "{titled}");
        assert_eq!(patch_event("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nEND:VCALENDAR\r\n", &change, NOW), Err("no event"));
        assert_eq!(patch_event("not a calendar", &change, NOW), Err("invalid"));
        // A time that is not a time.
        for bad in [(5, 5, false), (10, 5, false), (-1, 5, false), (5, 86_400 * 400, false), (5, 86_400 + 5, true)] {
            assert_eq!(patch_event(&cal("DTSTART:20240305T100000Z\r\n"), &Change { time: Some(bad), ..Change::default() }, NOW), Err("invalid"), "{bad:?}");
        }
    }
}
