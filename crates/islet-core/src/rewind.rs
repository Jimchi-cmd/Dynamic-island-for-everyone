//! Rewind: what the island showed in the last hour (messages, songs, copied
//! and shared text, directions, calls, photos from the phone), newest first,
//! so a notice that came and went can be found again and acted on. Kept in
//! memory only: never written to disk, and gone when Islet quits.

use std::collections::VecDeque;

/// How long an entry is kept (seconds).
pub const KEEP_SECS: f64 = 3600.0;
/// The most entries kept.
pub const MAX: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Message,
    Song,
    Copied,
    Directions,
    Call,
    Photo,
}

/// What a tap on an entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Answer the phone's message (its id).
    Reply(String),
    /// Put the text on the clipboard.
    Copy(String),
    /// Open the file.
    Open(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// When it showed (the app clock).
    pub at: f64,
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    pub act: Act,
}

#[derive(Debug, Default)]
pub struct Rewind {
    entries: VecDeque<Entry>,
}

impl Rewind {
    /// Remember something the island showed. The same thing again (a
    /// song's update, the same step of directions) isn't a new entry.
    pub fn add(&mut self, kind: Kind, title: &str, detail: &str, act: Act, t: f64) {
        let title = title.trim();
        if title.is_empty() {
            return;
        }
        self.forget_old(t);
        if self.entries.iter().take(3).any(|e| e.kind == kind && e.title == title && e.detail == detail.trim()) {
            return;
        }
        self.entries.push_front(Entry { at: t, kind, title: title.into(), detail: detail.trim().into(), act });
        self.entries.truncate(MAX);
    }

    /// Drop what is more than an hour old.
    pub fn forget_old(&mut self, t: f64) {
        while self.entries.back().is_some_and(|e| t - e.at > KEEP_SECS) {
            self.entries.pop_back();
        }
    }

    /// Newest first (call `forget_old` now and then).
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&Entry> {
        self.entries.get(i)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// How long ago, short: "now", "4 min", "1 h".
pub fn ago(secs: f64) -> String {
    let m = (secs.max(0.0) / 60.0).floor() as i64;
    match m {
        0 => crate::i18n::t("now").to_string(),
        1..=59 => crate::i18n::tf("{} min", &[&m]),
        _ => crate::i18n::tf("{} h", &[&(m / 60)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_hour_newest_first_without_repeats() {
        let mut r = Rewind::default();
        r.add(Kind::Song, "Midnight Drive", "The Example Band", Act::Copy("x".into()), 0.0);
        r.add(Kind::Song, "Midnight Drive", "The Example Band", Act::Copy("x".into()), 30.0);
        r.add(Kind::Message, "Sam", "Lunch?", Act::Reply("n1".into()), 60.0);
        r.add(Kind::Message, "", "nothing to show", Act::Copy("y".into()), 61.0);
        let titles: Vec<_> = r.entries().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["Sam", "Midnight Drive"]);
        assert_eq!(r.get(0).map(|e| &e.act), Some(&Act::Reply("n1".into())));
        // An hour on, the song is gone.
        r.forget_old(3601.0);
        assert_eq!(r.len(), 1);
        for i in 0..60 {
            r.add(Kind::Copied, &format!("copy {i}"), "", Act::Copy(i.to_string()), 3700.0 + f64::from(i));
        }
        assert_eq!(r.len(), MAX);
        assert_eq!(ago(10.0), "now");
        assert_eq!(ago(4.0 * 60.0 + 5.0), "4 min");
        assert_eq!(ago(3700.0), "1 h");
    }
}
