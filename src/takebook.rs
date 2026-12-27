//! Which recorded take holds which sentence of a book, so takes can be played back from the
//! script. Saved per book (keyed by a hash of the script text) as JSON next to the settings.
//!
//! Times are approximate: they come from where the voice follower was while recording, nudged
//! back a little because recognition lags speech. Script alignment can refine them later.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::reader::ReaderDoc;

/// One sentence inside one take file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    pub sentence: usize,
    /// Index into [`TakeBook::files`].
    pub file: usize,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TakeFile {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TakeBook {
    pub doc_hash: u64,
    pub files: Vec<TakeFile>,
    pub marks: Vec<Mark>,
    /// Sentence -> index into `marks` chosen as the keeper. Missing = the latest take.
    #[serde(default)]
    pub keepers: BTreeMap<usize, usize>,
    /// How sentences were counted when this was saved, see `RULE`.
    #[serde(default)]
    pub rule: u8,
}

/// 0 = every full stop ended a sentence, 1 = "Mr." and `"Stop!" he said.` do not.
const RULE: u8 = 1;

/// Seconds the follower trails the voice; marks start this much earlier.
pub const FOLLOW_LAG: f64 = 0.8;
/// Extra room kept at the end of a sentence.
pub const TAIL: f64 = 0.25;

/// FNV-1a over the script text: stable across builds, unlike `DefaultHasher`.
pub fn hash_text(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// The letters of a text without spaces and signs, and the sentence each byte is in.
fn letters(doc: &ReaderDoc) -> (String, Vec<usize>) {
    let (mut text, mut sentence) = (String::new(), Vec::new());
    for t in &doc.tokens {
        text.extend(t.word.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase));
        sentence.resize(text.len(), t.sentence_id);
    }
    (text, sentence)
}

/// For each sentence of `old`, the one of `new` that holds its words. Compares letters only, so
/// that words once glued together and lines once cut apart are still found.
fn same_sentences(old: &ReaderDoc, new: &ReaderDoc) -> Vec<Option<usize>> {
    let ((old, old_at), (new, new_at)) = (letters(old), letters(new));
    let mut now = vec![None; old_at.last().map_or(0, |s| s + 1)];
    let (mut from, mut pos, mut far) = (0usize, 0usize, 200);
    while from < old.len() {
        let id = old_at[from];
        let end = from + old_at[from..].partition_point(|&s| s <= id);
        let said = &old[from..end];
        // Short ones are only looked for close by: "Yes" is in many places.
        let near = if said.len() < 12 { 200 } else { 20_000 };
        let find = |what: &str, reach: usize| {
            let mut to = pos.saturating_add(reach).min(new.len());
            while !new.is_char_boundary(to) {
                to += 1;
            }
            new[pos..to].find(what).map(|p| pos + p)
        };
        let start = said.char_indices().nth(16).map_or(said, |(i, _)| &said[..i]);
        let mut hit = find(said, near).map(|p| (p, p + said.len())).or_else(|| (start.len() >= 12).then(|| find(start, near)).flatten().map(|p| (p, p + start.len())));
        if hit.is_none() && said.len() >= 30 && far > 0 {
            far -= 1;
            hit = find(said, usize::MAX).map(|p| (p, p + said.len()));
        }
        if let Some((p, after)) = hit {
            now[id] = Some(new_at[p]);
            pos = after;
        }
        from = end;
    }
    now
}

impl TakeBook {
    pub fn new(doc_hash: u64) -> Self {
        TakeBook { doc_hash, rule: RULE, ..Default::default() }
    }

    fn path_in(dir: &Path, doc_hash: u64) -> PathBuf {
        dir.join("takes").join(format!("{doc_hash:016x}.json"))
    }

    /// Load the book's take list from `dir`, dropping takes whose files are gone.
    pub fn load(dir: &Path, doc_hash: u64) -> Self {
        let p = Self::path_in(dir, doc_hash);
        let mut tb: TakeBook = std::fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .filter(|t: &TakeBook| t.doc_hash == doc_hash)
            .unwrap_or_else(|| TakeBook::new(doc_hash));
        tb.prune_missing();
        tb
    }

    /// Books saved by an older version: give the marks the sentence numbers of today. `now[i]` =
    /// the sentence that old sentence `i` is in. Two old ones in one, read one after the
    /// other, become one mark. True if something changed.
    pub fn renumber(&mut self, now: &[usize]) -> bool {
        if self.rule >= RULE {
            return false;
        }
        self.rule = RULE;
        self.move_marks(|old| Some(now.get(old).copied().unwrap_or(old)));
        true
    }

    /// Give the marks new sentence numbers; those of sentences that are gone are dropped.
    fn move_marks(&mut self, now: impl Fn(usize) -> Option<usize>) {
        let mut marks: Vec<Mark> = Vec::new();
        let mut moved = Vec::new();
        let mut last_old = usize::MAX;
        for m in std::mem::take(&mut self.marks) {
            let old = m.sentence;
            let Some(sentence) = now(old) else {
                moved.push(None);
                continue;
            };
            match marks.last_mut() {
                Some(p) if p.file == m.file && p.sentence == sentence && old == last_old.wrapping_add(1) => p.end = p.end.max(m.end),
                _ => marks.push(Mark { sentence, ..m }),
            }
            moved.push(Some(marks.len() - 1));
            last_old = old;
        }
        self.marks = marks;
        for (s, k) in std::mem::take(&mut self.keepers) {
            if let (Some(s), Some(&Some(k))) = (now(s), moved.get(k)) {
                self.keepers.entry(s).or_insert(k);
            }
        }
    }

    /// The takes of a book whose file an older version read differently (`old` = its text then).
    pub fn from_older_text(dir: &Path, old: &str, new: &ReaderDoc) -> Option<Self> {
        let mut tb = [hash_text(old), hash_text(&crate::reader::without_heading_marks(old))]
            .into_iter()
            .map(|h| TakeBook::load(dir, h))
            .find(|t| !t.files.is_empty())?;
        let old = ReaderDoc::from_text("", old);
        tb.renumber(&old.old_sentences());
        let now = same_sentences(&old, new);
        tb.move_marks(|s| now.get(s).copied().flatten());
        tb.doc_hash = hash_text(&new.raw_text);
        Some(tb)
    }

    /// Write via temp file + rename.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let p = Self::path_in(dir, self.doc_hash);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("json.tmp");
        let s = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, s)?;
        std::fs::rename(&tmp, &p)
    }

    fn prune_missing(&mut self) {
        // A damaged list must not point past the files it has.
        let n = self.files.len();
        let good = |m: &Mark| m.file < n && m.start >= 0.0 && m.end >= m.start;
        self.keepers.retain(|_, m| *m < self.marks.len());
        if !self.marks.iter().all(good) {
            let old = std::mem::take(&mut self.marks);
            let mut new_idx = vec![None; old.len()];
            for (i, m) in old.into_iter().enumerate() {
                if good(&m) {
                    new_idx[i] = Some(self.marks.len());
                    self.marks.push(m);
                }
            }
            self.keepers = self.keepers.iter().filter_map(|(s, &m)| Some((*s, new_idx.get(m).copied()??))).collect();
        }
        // Files on a drive that is not connected right now are kept: dropping them here would
        // lose the takes for good at the next save, even after the drive comes back.
        let drive_missing = |p: &Path| p.ancestors().last().is_some_and(|r| !r.as_os_str().is_empty() && !r.exists());
        let gone: Vec<bool> = self.files.iter().map(|f| !f.path.exists() && !drive_missing(&f.path)).collect();
        self.drop_files(&gone);
    }

    /// A new recording took the name of one that was deleted: what is known about the old one
    /// does not fit it. True if there was something.
    pub fn forget_file(&mut self, path: &Path) -> bool {
        let gone: Vec<bool> = self.files.iter().map(|f| f.path == path).collect();
        self.drop_files(&gone);
        gone.contains(&true)
    }

    fn drop_files(&mut self, gone: &[bool]) {
        if !gone.iter().any(|g| *g) {
            return;
        }
        let keeper_marks: BTreeMap<usize, Mark> = self
            .keepers
            .iter()
            .filter_map(|(s, &m)| self.marks.get(m).map(|mk| (*s, mk.clone())))
            .collect();
        let mut remap = vec![usize::MAX; self.files.len()];
        let mut files = Vec::new();
        for (i, f) in self.files.drain(..).enumerate() {
            if !gone[i] {
                remap[i] = files.len();
                files.push(f);
            }
        }
        self.files = files;
        self.marks.retain(|m| remap[m.file] != usize::MAX);
        for m in &mut self.marks {
            m.file = remap[m.file];
        }
        self.keepers.clear();
        for (s, km) in keeper_marks {
            if remap[km.file] == usize::MAX {
                continue;
            }
            let want = Mark { file: remap[km.file], ..km };
            if let Some(i) = self.marks.iter().position(|m| *m == want) {
                self.keepers.insert(s, i);
            }
        }
    }

    /// Add a finished take with its sentence marks `(sentence, start, end)` in seconds.
    pub fn add_take(&mut self, name: String, path: PathBuf, marks: &[(usize, f64, f64)]) {
        let file = self.files.len();
        self.files.push(TakeFile { name, path });
        for &(sentence, start, end) in marks {
            self.marks.push(Mark { sentence, file, start, end });
            // A new take of a sentence becomes its keeper until the user picks another.
            self.keepers.remove(&sentence);
        }
    }

    /// Every mark of a sentence, oldest first.
    pub fn takes_of(&self, sentence: usize) -> Vec<usize> {
        (0..self.marks.len()).filter(|&i| self.marks[i].sentence == sentence).collect()
    }

    /// The mark to play for a sentence: the chosen keeper, else the latest take.
    pub fn keeper(&self, sentence: usize) -> Option<usize> {
        if let Some(&k) = self.keepers.get(&sentence) {
            if self.marks.get(k).is_some_and(|m| m.sentence == sentence) {
                return Some(k);
            }
        }
        self.marks.iter().rposition(|m| m.sentence == sentence)
    }

    pub fn set_keeper(&mut self, sentence: usize, mark: usize) {
        self.keepers.insert(sentence, mark);
    }

    pub fn recorded_sentences(&self) -> impl Iterator<Item = usize> + '_ {
        self.marks.iter().map(|m| m.sentence)
    }

    pub fn segment(&self, mark: usize) -> Option<crate::playback::Segment> {
        let m = self.marks.get(mark)?;
        let f = self.files.get(m.file)?;
        Some(crate::playback::Segment::new(f.path.clone(), m.start, m.end, m.sentence))
    }
}

/// Turns "the follower entered sentence S at take time t" events into sentence marks.
#[derive(Default, Debug)]
pub struct MarkRecorder {
    open: Option<(usize, f64)>,
    /// Only the follower came to the open sentence: the page before it was read to its end and it
    /// turned over. Nothing, or no more than one word, of it has been read yet.
    waiting: bool,
    done: Vec<(usize, f64, f64)>,
}

impl MarkRecorder {
    /// Call while recording with the follower's sentence and the take's time. `at_start`: the
    /// follower is at the first word of a sentence that has more of them.
    pub fn observe(&mut self, sentence: usize, t: f64, at_start: bool) {
        match self.open {
            Some((s, _)) if s == sentence => self.waiting &= at_start,
            Some((s, start)) => {
                self.waiting = at_start;
                let end = (t - FOLLOW_LAG + TAIL).max(start + 0.2);
                self.done.push((s, start, end));
                self.open = Some((sentence, (t - FOLLOW_LAG).max(0.0)));
            }
            None => {
                // The first sentence of a take starts at the take's start.
                self.waiting = false;
                self.open = Some((sentence, 0.0));
            }
        }
    }

    /// Close the take at `t` seconds and return the marks.
    pub fn finish(&mut self, t: f64) -> Vec<(usize, f64, f64)> {
        if let Some((s, start)) = self.open.take() {
            match self.done.last_mut() {
                // Reading ended with the sentence before: its last word rings out to the end.
                Some(last) if self.waiting => last.2 = last.2.max(t.min(last.2 + FOLLOW_LAG)),
                _ => self.done.push((s, start, f64::max(t, start + 0.2))),
            }
        }
        std::mem::take(&mut self.done)
    }

    /// At a sentence nothing has been read of yet.
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    pub fn clear(&mut self) {
        self.waiting = false;
        self.open = None;
        self.done.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_of_older_books_follow_their_sentences() {
        let doc = crate::reader::ReaderDoc::from_text("t", "Then Mr. Smith left. \"Stop!\" he said. The end.");
        let now = doc.old_sentences();
        assert_eq!(now, [0, 0, 1, 1, 2]);
        let mut tb = TakeBook { doc_hash: 1, ..Default::default() };
        tb.add_take("a".into(), "a.wav".into(), &[(0, 0.0, 1.0), (1, 1.0, 2.0), (2, 2.0, 3.0), (3, 3.0, 4.0), (4, 4.0, 5.0)]);
        tb.add_take("b".into(), "b.wav".into(), &[(3, 0.0, 1.0)]);
        tb.set_keeper(2, 2);
        assert!(tb.renumber(&now));
        let got: Vec<_> = tb.marks.iter().map(|m| (m.file, m.sentence, m.start, m.end)).collect();
        assert_eq!(got, [(0, 0, 0.0, 2.0), (0, 1, 2.0, 4.0), (0, 2, 4.0, 5.0), (1, 1, 0.0, 1.0)]);
        assert_eq!(tb.keeper(1), Some(1));
        assert!(!tb.renumber(&now), "only once");
        assert!(!TakeBook::new(1).renumber(&now));
    }

    #[test]
    fn takes_stay_with_their_words_when_a_book_is_read_better() {
        let dir = std::env::temp_dir().join(format!("av_older_text_{}", std::process::id()));
        let old = "It was the best\nof times.\nYes.\nA footnote nobody reads aloud.\nThe endof the story.\nCaf&eacute; music played on into the night.";
        let new = ReaderDoc::from_text("t", "It was the best of times.\nYes.\nHere is a new line.\nThe end of the story.\nCaf\u{e9} music played on into the night.");
        let mut tb = TakeBook::new(hash_text(old));
        let wav = dir.join("a.wav");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&wav, b"x").unwrap();
        tb.add_take("a".into(), wav, &[(0, 0.0, 1.0), (1, 1.0, 2.0), (2, 2.0, 3.0), (3, 3.0, 4.0), (4, 4.0, 5.0)]);
        tb.set_keeper(4, 4);
        tb.save(&dir).unwrap();
        let got = TakeBook::from_older_text(&dir, old, &new).unwrap();
        let marks: Vec<_> = got.marks.iter().map(|m| (m.sentence, m.start, m.end)).collect();
        assert_eq!(marks, [(0, 0.0, 2.0), (1, 2.0, 3.0), (3, 4.0, 5.0)]);
        assert_eq!(got.keepers.get(&3), Some(&2));
        assert_eq!(got.doc_hash, hash_text(&new.raw_text));
        assert!(TakeBook::from_older_text(&dir, "another book", &new).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mark_recorder_splits_sentences_with_lag() {
        let mut r = MarkRecorder::default();
        r.observe(4, 0.1, true);
        r.observe(4, 2.0, false);
        r.observe(5, 3.0, true);
        r.observe(6, 6.0, true);
        r.observe(6, 7.0, false);
        let m = r.finish(8.0);
        assert_eq!(m.len(), 3);
        assert_eq!(m[0].0, 4);
        assert_eq!(m[0].1, 0.0);
        assert!((m[0].2 - (3.0 - FOLLOW_LAG + TAIL)).abs() < 1e-9);
        assert!((m[1].1 - (3.0 - FOLLOW_LAG)).abs() < 1e-9);
        assert_eq!(m[2], (6, 6.0 - FOLLOW_LAG, 8.0));
    }

    /// Reading one sentence again must not replace the good take of the next one with silence.
    #[test]
    fn stopping_after_a_sentence_leaves_the_next_one_alone() {
        let mut r = MarkRecorder::default();
        r.observe(4, 0.1, true);
        r.observe(4, 2.0, false);
        r.observe(5, 3.0, true);
        r.observe(5, 5.0, true);
        let m = r.finish(5.0);
        assert_eq!(m.len(), 1);
        assert!(m[0].0 == 4 && m[0].2 > 3.0 && m[0].2 < 3.5, "{m:?}");
        // A take of a single sentence, never followed, stays whole.
        r.observe(7, 0.0, true);
        assert_eq!(r.finish(4.0), [(7, 0.0, 4.0)]);
    }

    #[test]
    #[cfg(windows)]
    fn unplugged_drive_keeps_its_takes_and_bad_marks_are_dropped() {
        let Some(free) = ('D'..='Z').rev().map(|c| format!("{c}:\\")).find(|r| !Path::new(r).exists()) else { return };
        let mut tb = TakeBook::new(1);
        tb.add_take("ext".into(), Path::new(&free).join("takes").join("a.wav"), &[(3, 0.0, 1.0)]);
        tb.add_take("deleted".into(), std::env::temp_dir().join("av-no-such-take.wav"), &[(4, 0.0, 1.0)]);
        tb.marks.push(Mark { sentence: 9, file: 77, start: 0.0, end: 1.0 });
        tb.marks.push(Mark { sentence: 9, file: 0, start: 5.0, end: 1.0 });
        tb.keepers.insert(9, 99);
        tb.prune_missing();
        assert_eq!(tb.files.len(), 1);
        assert_eq!(tb.files[0].name, "ext");
        assert_eq!(tb.marks.len(), 1);
        assert!(tb.keepers.is_empty());
        assert_eq!(tb.marks[0].sentence, 3);
    }

    #[test]
    fn newest_take_is_keeper_until_chosen_and_save_round_trips() {
        let dir = std::env::temp_dir().join(format!("av_takebook_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let a = dir.join("a.wav");
        let b = dir.join("b.wav");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        let mut tb = TakeBook::new(hash_text("hello"));
        tb.add_take("Take 01".into(), a.clone(), &[(0, 0.0, 1.0), (1, 1.0, 2.0)]);
        tb.add_take("Take 02".into(), b.clone(), &[(1, 0.0, 1.5)]);
        assert_eq!(tb.keeper(1), Some(2));
        tb.set_keeper(1, 1);
        assert_eq!(tb.keeper(1), Some(1));
        assert_eq!(tb.takes_of(1), vec![1, 2]);
        tb.save(&dir).unwrap();
        let back = TakeBook::load(&dir, tb.doc_hash);
        assert_eq!(back, tb);
        // A deleted file drops its marks and keeps the other keeper.
        std::fs::remove_file(&b).unwrap();
        let back = TakeBook::load(&dir, tb.doc_hash);
        assert_eq!(back.files.len(), 1);
        assert_eq!(back.takes_of(1), vec![1]);
        assert_eq!(back.keeper(1), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reused_file_name_forgets_the_old_take() {
        let mut tb = TakeBook::new(1);
        tb.add_take("Take 01".into(), "a.wav".into(), &[(0, 0.0, 1.0), (1, 1.0, 2.0)]);
        tb.add_take("Take 02".into(), "b.wav".into(), &[(1, 0.0, 1.0)]);
        tb.set_keeper(1, 2);
        assert!(tb.forget_file(Path::new("a.wav")) && !tb.forget_file(Path::new("a.wav")));
        assert_eq!((tb.keeper(0), tb.keeper(1)), (None, Some(0)));
        assert_eq!(tb.files[tb.marks[0].file].path, PathBuf::from("b.wav"));
    }
}
