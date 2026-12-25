//! Word notes: how to say names and hard words, written down once and used in every book.

use crate::reader::ReaderDoc;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

const FILE: &str = "word-notes.json";

/// How a word is looked up: without punctuation, "'s" and capitals. Works for every script.
pub fn key(word: &str) -> String {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric());
    let w = ["'s", "\u{2019}s", "'S", "\u{2019}S"].iter().find_map(|e| w.strip_suffix(e)).unwrap_or(w);
    w.to_lowercase()
}

/// The word as shown in a list: without the punctuation around it.
pub fn plain(word: &str) -> &str {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric());
    ["'s", "\u{2019}s", "'S", "\u{2019}S"].iter().find_map(|e| w.strip_suffix(e)).unwrap_or(w)
}

#[derive(Default, Debug, Clone, PartialEq)]
pub struct WordNotes {
    /// By `key`.
    say: BTreeMap<String, String>,
    /// Changes with every edit.
    pub gen: u64,
}

impl WordNotes {
    pub fn load(dir: &Path) -> Self {
        let file = dir.join(FILE);
        let read = std::fs::read(&file);
        let say = match read.as_ref().map(|b| serde_json::from_slice(b)) {
            Ok(Ok(say)) => say,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            // The next save would write over what may still be rescued by hand.
            _ => {
                let kept = (1..).map(|i| dir.join(format!("word-notes-damaged-{i}.json"))).find(|p| !p.exists());
                let _ = kept.map(|k| std::fs::rename(&file, k));
                BTreeMap::new()
            }
        };
        WordNotes { say, gen: 1 }
    }

    /// Write via temp file + rename.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_string_pretty(&self.say).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, dir.join(FILE))
    }

    pub fn get(&self, word: &str) -> Option<&str> {
        if self.say.is_empty() {
            return None;
        }
        self.say.get(&key(word)).map(String::as_str)
    }

    /// An empty note takes it away. True if something changed.
    pub fn set(&mut self, word: &str, say: &str) -> bool {
        let (k, say) = (key(word), say.trim());
        if k.is_empty() {
            return false;
        }
        let changed = if say.is_empty() { self.say.remove(&k).is_some() } else { self.say.insert(k, say.to_string()).as_deref() != Some(say) };
        self.gen += changed as u64;
        changed
    }
}

/// A word of the book worth a note.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub word: String,
    pub times: usize,
    /// Token index of the first place.
    pub first: usize,
    /// It has a note, written by the person: such words come first.
    pub noted: bool,
}

const MOST: usize = 400;

/// The words of `doc` that have a note, then its names, most used first. A name is a word that
/// has a capital inside a sentence and is never written without one.
pub fn entries(doc: &ReaderDoc, notes: &WordNotes) -> Vec<Entry> {
    let mut found: HashMap<String, Entry> = HashMap::new();
    let mut small: HashSet<String> = HashSet::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut before: Option<&crate::reader::WordToken> = None;
    for (i, t) in doc.tokens.iter().enumerate().filter(|(_, t)| !t.skip) {
        let prev = before.replace(t);
        let w = plain(&t.word);
        let Some(c) = w.chars().next() else { continue };
        let k = key(w);
        if c.is_lowercase() {
            small.insert(k.clone());
        }
        // Speech in quotes and what follows a colon also begin with a capital.
        let begins = prev.is_none_or(|p| p.sentence_id != t.sentence_id || p.word.ends_with([':', '\u{2014}', '.', '!', '?', '"', '\u{201d}']))
            || t.word.starts_with(['"', '\u{201c}', '\u{2018}', '\'', '(', '[']);
        let shouts = w.chars().count() > 1 && !w.chars().any(char::is_lowercase);
        if c.is_uppercase() && !begins && !shouts && w.chars().count() > 1 && !COMMON.contains(&k.as_str()) {
            names.insert(k.clone());
        }
        found.entry(k).and_modify(|e| e.times += 1).or_insert_with(|| Entry { word: w.to_string(), times: 1, first: i, noted: false });
    }
    let mut out: Vec<Entry> = found
        .into_iter()
        .filter_map(|(k, mut e)| {
            e.noted = notes.say.contains_key(&k);
            (e.noted || (names.contains(&k) && !small.contains(&k))).then_some(e)
        })
        .collect();
    out.sort_by(|a, b| b.noted.cmp(&a.noted).then(b.times.cmp(&a.times)).then(a.first.cmp(&b.first)));
    let noted = out.iter().filter(|e| e.noted).count();
    out.truncate(noted + MOST);
    out
}

/// Written with a capital, but no name anyone needs help with.
const COMMON: [&str; 46] = [
    "i'm", "i\u{2019}m", "i'll", "i\u{2019}ll", "i've", "i\u{2019}ve", "i'd", "i\u{2019}d", "mr", "mrs", "ms", "dr", "sir", "miss", "chapter", "part", "monday", "tuesday", "wednesday",
    "thursday", "friday", "saturday", "sunday", "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december", "god",
    "english", "american", "british", "french", "german", "spanish", "christmas", "ok", "tv", "the",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_file_is_kept() {
        let d = std::env::temp_dir().join(format!("av-notes-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(WordNotes::load(&d).say.len(), 0);
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "no file yet is no damage");
        std::fs::write(d.join(FILE), "{\"siobhan\": \"shi-VAWN\", \"x").unwrap();
        let mut n = WordNotes::load(&d);
        n.set("Niamh", "neev");
        n.save(&d).unwrap();
        assert!(std::fs::read_to_string(d.join("word-notes-damaged-1.json")).unwrap().contains("shi-VAWN"));
        assert_eq!(WordNotes::load(&d).get("Niamh"), Some("neev"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn notes_find_their_word_however_it_is_written() {
        let mut n = WordNotes::default();
        assert!(n.set("Kuiper", " KY-per "));
        assert!(!n.set("kuiper", "KY-per"));
        for w in ["Kuiper", "Kuiper\u{2019}s", "\u{201c}Kuiper,\u{201d}", "KUIPER"] {
            assert_eq!(n.get(w), Some("KY-per"), "{w}");
        }
        assert!(n.set("မြန်မာ", "myan-mar") && n.get("မြန်မာ").is_some());
        assert!(!n.set("...", "dots") && n.get("...").is_none());
        let dir = std::env::temp_dir().join(format!("av_words_{}", std::process::id()));
        n.save(&dir).unwrap();
        assert_eq!(WordNotes::load(&dir).get("kuiper"), Some("KY-per"));
        assert!(n.set("Kuiper", "") && n.get("Kuiper").is_none());
        let _ = std::fs::remove_dir_all(dir);
        assert!(WordNotes::load(Path::new("no such folder")).get("a").is_none());
    }

    #[test]
    fn names_are_found_and_sentence_starts_are_not() {
        let doc = ReaderDoc::from_text(
            "t",
            "Rain fell on Aldridge Court. Then Mercer spoke. \"Nobody told Mercer,\" said Tariq. The STORM came on Monday, and I'm told Mercer\u{2019}s hope went. They hope for Hope. Quietly the cipher broke.",
        );
        let mut n = WordNotes::default();
        n.set("cipher", "SY-fer");
        let e = entries(&doc, &n);
        let words: Vec<_> = e.iter().map(|e| (e.word.as_str(), e.times)).collect();
        assert_eq!(words, [("cipher", 1), ("Mercer", 3), ("Aldridge", 1), ("Court", 1), ("Tariq", 1)]);
        assert!(e[0].noted && !e[1].noted);
        assert!(entries(&ReaderDoc::from_text("", ""), &n).is_empty());
    }
}
