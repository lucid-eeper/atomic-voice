//! Universal document loader, clean page pagination, and live spoken-word
//! script alignment for audiobooks, narration, and voiceover reels.

use crossbeam_channel::{bounded, Receiver};
use flate2::read::{DeflateDecoder, ZlibDecoder};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[path = "reader_old.rs"]
mod old;

pub const EXAMPLES: &[(&str, &str, &str)] = &[
    (
        "MYSTERY",
        "The Clockmaker's Ledger — Chapter 1",
        "Rain tapped a steady rhythm against the tall leaded windows of Aldridge Court as Inspector Mercer turned the brass key in the workshop lock. Inside, thirty pendulum clocks ticked out of phase, filling the narrow room with a restless metallic chorus.\n\n\
        \"Nobody enters after midnight,\" the apprentice whispered from the doorway, holding a flickering lantern above the threshold. \"Master Vance kept the ledger chained to his workbench for forty years, and tonight the iron clasp is broken.\"\n\n\
        Mercer stepped past the velvet rope and knelt beside the oak desk. On the blotter lay three torn pages, a silver pocket watch stopped at eleven-forty, and a faint smudge of cobalt ink still damp along the margin. Someone had been searching for the missing cipher long before the storm rolled in from the harbor.\n\n\
        He lifted the watch toward the lamplight and noticed the tiny engraving inside the lid: three initials, a date from twenty winters ago, and a warning etched so lightly only a trained eye would catch it. Tomorrow morning, every train leaving the North Station would be watched.",
    ),
    (
        "SCI-FI",
        "Beyond the Kuiper Drift — Chapter 1",
        "Orbiting forty astronomical units from a shrinking pale sun, Relay Station Meridian hummed like a sleeping animal. Commander Sato floated along the observation spine, watching ice crystals drift past the reinforced viewport in slow, silent arcs.\n\n\
        \"Telemetry just woke up on Array Seven,\" called Tariq from the comms bay, his voice crackling through the helmet bone-conduction link. \"It is not cosmic background noise this time. Something out past the Oort boundary is repeating our prime-number handshake back to us.\"\n\n\
        Sato pulled herself down the aluminum handrail and anchored her boots to the deck grid. Across the amber phosphor display, a clean rhythmic pulse climbed out of the static floor—three short bursts, a deliberate pause, and then a harmonic chord no natural pulsar had ever produced.\n\n\
        Outside the hull, the thrusters fired a micro-correction burst, nudging the dish three degrees toward the dark. If the signal held steady for ninety more seconds, Meridian would be the first human outpost to answer.",
    ),
    (
        "NON-FICTION",
        "The Architecture of Human Voice",
        "Every spoken sentence begins long before a single sound wave leaves your lips. A quiet column of air rises from the diaphragm, presses gently against twin folds of muscle inside the larynx, and bursts into a bright spectrum of harmonic overtones.\n\n\
        From there, the throat, tongue, and soft palate act like a living acoustic studio. Raising the tongue by two millimeters shifts a vowel from warm chest resonance into crisp forward presence; relaxing the jaw opens space for low frequencies that carry authority without forcing volume.\n\n\
        When narrating long-form audiobooks, consistency matters far more than theatrical power. Keep a steady hand-width distance from the microphone capsule, angle slightly off-axis to tame sharp plosives, and let punctuation guide your natural breathing pauses.\n\n\
        Listen carefully to the room between phrases. Clean silence gives every word weight, clarity, and unmistakable human warmth.",
    ),
    (
        "VO REEL",
        "Commercial & Character Audition Reel",
        "[TRAILER — LOW & MEASURED]\n\
        In a city built on forgotten frequencies, one signal survived the blackout. This autumn, every whisper has a price.\n\n\
        [DOCUMENTARY — WARM & CURIOUS]\n\
        Beneath three hundred feet of glacial ice, engineers discovered an ancient river system still flowing in complete darkness—untouched for ten thousand years.\n\n\
        [CHARACTER — GRAVELY CAPTAIN]\n\
        Check the pressure seals and stow your gear! When that storm wall hits the ridge, we won't get a second chance to bring the airship home.\n\n\
        [COMMERCIAL — FRIENDLY & NATURAL]\n\
        Morning coffee shouldn't feel like a compromise. Slow-roasted in small batches, delivered fresh to your door before the alarm even rings.",
    ),
];

pub const DEFAULT_SAMPLE_TITLE: &str = EXAMPLES[0].1;
pub const DEFAULT_SAMPLE_TEXT: &str = EXAMPLES[0].2;

#[derive(Clone, Debug)]
pub struct WordToken {
    pub word: String,
    pub norm: String,
    pub para_end: bool,
    pub sentence_id: usize,
    pub page_idx: usize,
    /// Not read aloud (Read/Skip: running header, page number, footnote…). Follow and the
    /// sentence lists pass over it; it is still shown, dimmed.
    pub skip: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PageSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct ChapterSpan {
    pub title: String,
    pub start_word: usize,
    pub end_word: usize,
    pub start_page: usize,
    pub end_page: usize,
    /// First sentence id in this chapter (sentence ids increase monotonically).
    pub first_sentence: usize,
    /// Number of sentences in this chapter.
    pub sentence_total: usize,
}

#[derive(Clone, Debug)]
pub struct ReaderDoc {
    pub title: String,
    pub raw_text: String,
    pub tokens: Vec<WordToken>,
    pub pages: Vec<PageSpan>,
    pub chapters: Vec<ChapterSpan>,
    /// Chapters as found in the text, before skipped headings were merged away.
    base_chapters: Vec<ChapterSpan>,
}

/// Text of a heading marked as in Markdown ("## The Harbour"); `None` for other lines.
fn marked_heading(para: &str) -> Option<&str> {
    let rest = para.trim_start_matches('#');
    let level = para.len() - rest.len();
    ((1..=6).contains(&level) && rest.starts_with(char::is_whitespace)).then(|| rest.trim()).filter(|r| !r.is_empty())
}

/// "3", "XII", "Twenty-One", "First" and the like.
fn is_number_word(w: &str) -> bool {
    const WORDS: &[&str] = &[
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen",
        "sixteen", "seventeen", "eighteen", "nineteen", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety", "hundred",
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth", "tenth",
    ];
    let w = w.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    !w.is_empty()
        && (w.chars().all(|c| c.is_ascii_digit())
            || w.chars().all(|c| "ivxlcdm".contains(c))
            || w.split('-').all(|p| WORDS.contains(&p)))
}

fn is_chapter_heading(para: &str) -> bool {
    let t = para.trim();
    if t.is_empty() || t.len() > 80 {
        return false;
    }
    if marked_heading(t).is_some() || (t.starts_with('[') && t.ends_with(']')) {
        return true;
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    // What follows starts a title, not the rest of a sentence.
    let title = |w: Option<&&str>| w.is_none_or(|w| !w.starts_with(char::is_lowercase));
    let first = words[0].trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    match first.as_str() {
        "chapter" | "part" | "book" if words.len() > 1 && is_number_word(words[1]) => {
            let more = words[2..].iter().take_while(|w| is_number_word(w)).count();
            title(words.get(2 + more))
        }
        // "Chapter the Last", but not "Part of him wanted to leave."
        "chapter" => words.len() > 1 && words.len() <= 8 && !t.ends_with(['.', '!', '?', ',']),
        "prologue" | "epilogue" | "introduction" | "foreword" | "preface" | "afterword" | "acknowledgements" | "acknowledgments" | "dedication" => {
            words.len() == 1 || (words.len() <= 8 && words[1..].iter().all(|w| title(Some(w)) || w.len() <= 3))
        }
        _ => false,
    }
}

impl ReaderDoc {
    pub fn from_text(title: impl Into<String>, text: impl Into<String>) -> Self {
        let title = title.into();
        let raw_text = text.into().replace("\r\n", "\n").replace('\r', "\n");
        let mut tokens = Vec::new();
        let mut sentence_id = 0usize;
        let mut heading_starts: Vec<(String, usize)> = Vec::new();

        let paragraphs: Vec<&str> = raw_text
            .split('\n')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();

        for para in paragraphs {
            if is_chapter_heading(para) {
                heading_starts.push((marked_heading(para).unwrap_or(para).to_string(), tokens.len()));
            }
            // The # of a heading is not read aloud.
            let words: Vec<&str> = marked_heading(para).unwrap_or(para).split_whitespace().collect();
            for (idx, w) in words.iter().enumerate() {
                let para_end = idx + 1 == words.len();
                tokens.push(WordToken {
                    word: (*w).to_string(),
                    norm: normalize_word(w),
                    para_end,
                    sentence_id,
                    page_idx: 0,
                    skip: false,
                });
                if para_end || ends_sentence(w, words[idx + 1]) {
                    sentence_id += 1;
                }
            }
        }

        let mut pages = Vec::new();
        if !tokens.is_empty() {
            let mut start = 0usize;
            for i in 0..tokens.len() {
                let count = i - start + 1;
                let t = &tokens[i];
                let should_break = (t.para_end && count >= 95)
                    || (tokens.get(i + 1).is_none_or(|n| n.sentence_id != t.sentence_id) && count >= 135)
                    || count >= 165
                    || i + 1 == tokens.len();
                if should_break {
                    let page_idx = pages.len();
                    for tok in &mut tokens[start..=i] {
                        tok.page_idx = page_idx;
                    }
                    pages.push(PageSpan { start, end: i + 1 });
                    start = i + 1;
                }
            }
        }

        let mut chapters = Vec::new();
        if !tokens.is_empty() {
            if heading_starts.is_empty() {
                chapters.push(ChapterSpan {
                    title: title.clone(),
                    start_word: 0,
                    end_word: tokens.len(),
                    start_page: 0,
                    end_page: pages.len().saturating_sub(1),
                    first_sentence: 0,
                    sentence_total: 0,
                });
            } else {
                // A title page or opening before the first heading is a part of its own.
                if heading_starts[0].1 > 0 {
                    heading_starts.insert(0, ("Opening".into(), 0));
                }
                for (hi, (htitle, hstart)) in heading_starts.iter().enumerate() {
                    let start_word = *hstart;
                    let end_word = heading_starts
                        .get(hi + 1)
                        .map(|(_, s)| *s)
                        .unwrap_or(tokens.len());
                    if start_word < end_word && start_word < tokens.len() {
                        let start_page = tokens[start_word].page_idx;
                        let end_page = tokens[end_word - 1].page_idx;
                        chapters.push(ChapterSpan {
                            title: htitle.clone(),
                            start_word,
                            end_word,
                            start_page,
                            end_page,
                            first_sentence: 0,
                            sentence_total: 0,
                        });
                    }
                }
            }
        }

        for ch in &mut chapters {
            let first = tokens[ch.start_word].sentence_id;
            let last = tokens[ch.end_word - 1].sentence_id;
            ch.first_sentence = first;
            ch.sentence_total = last - first + 1;
        }

        ReaderDoc {
            title,
            raw_text,
            tokens,
            pages,
            base_chapters: chapters.clone(),
            chapters,
        }
    }

    /// For each sentence as counted up to version 0.2.32, the sentence it is in now.
    pub fn old_sentences(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut start = true;
        for t in &self.tokens {
            if start {
                out.push(t.sentence_id);
            }
            start = t.para_end || ends_sentence_old(&t.word);
        }
        out
    }

    pub fn page_count(&self) -> usize {
        self.pages.len().max(1)
    }

    pub fn page_tokens(&self, page: usize) -> &[WordToken] {
        if let Some(span) = self.pages.get(page) {
            &self.tokens[span.start..span.end]
        } else {
            &[]
        }
    }

    pub fn page_offset(&self, page: usize) -> usize {
        self.pages.get(page).map_or(0, |s| s.start)
    }

    pub fn sentence_start(&self, sentence_id: usize) -> Option<usize> {
        // Sentence ids are non-decreasing across tokens, so binary search instead of a scan.
        let i = self.tokens.partition_point(|t| t.sentence_id < sentence_id);
        (self.tokens.get(i)?.sentence_id == sentence_id).then_some(i)
    }

    /// Index of the chapter containing `sentence_id`, if any.
    pub fn chapter_of_sentence(&self, sentence_id: usize) -> Option<usize> {
        let i = self.chapters.partition_point(|c| c.first_sentence <= sentence_id);
        let ci = i.checked_sub(1)?;
        let c = &self.chapters[ci];
        (sentence_id < c.first_sentence + c.sentence_total).then_some(ci)
    }

    /// `(sentence_id, first_word_index)` for each sentence that starts or continues on `page`
    /// (skipped words left out, so a skipped header or page number is no sentence).
    pub fn page_sentences(&self, page: usize) -> Vec<(usize, usize)> {
        let off = self.page_offset(page);
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (i, tok) in self.page_tokens(page).iter().enumerate() {
            if tok.skip {
                continue;
            }
            if out.last().is_none_or(|(sid, _)| *sid != tok.sentence_id) {
                out.push((tok.sentence_id, off + i));
            }
        }
        out
    }

    /// Mark words that are not read aloud (one flag per token; shorter = the rest are read).
    /// A chapter whose heading is skipped (a running header that looks like one) is merged
    /// into the chapter before it. Returns true when the chapter list changed.
    pub fn apply_skip(&mut self, skip: &[bool]) -> bool {
        for (i, t) in self.tokens.iter_mut().enumerate() {
            t.skip = skip.get(i).copied().unwrap_or(false);
        }
        let before = self.chapters.len();
        let mut merged: Vec<ChapterSpan> = Vec::with_capacity(before);
        for ch in self.base_chapters.iter().cloned() {
            let heading_skipped = self.tokens.get(ch.start_word).is_some_and(|t| t.skip);
            match merged.last_mut() {
                Some(prev) if heading_skipped => {
                    prev.end_word = ch.end_word;
                    prev.end_page = ch.end_page;
                }
                _ => merged.push(ch),
            }
        }
        for ch in &mut merged {
            let first = self.tokens[ch.start_word].sentence_id;
            let last = self.tokens[ch.end_word - 1].sentence_id;
            ch.first_sentence = first;
            ch.sentence_total = last - first + 1;
        }
        let changed = merged.len() != before || merged.iter().zip(&self.chapters).any(|(a, b)| a.start_word != b.start_word);
        self.chapters = merged;
        changed
    }

    /// The first word at or after `i` that is read aloud (`i` itself when none is).
    pub fn next_readable(&self, i: usize) -> usize {
        (i..self.tokens.len()).find(|&k| !self.tokens[k].skip).unwrap_or(i)
    }

    pub fn sentence_first_word(&self, sentence_id: usize) -> Option<usize> {
        self.sentence_start(sentence_id)
    }

    pub fn sentence_count(&self) -> usize {
        self.tokens.last().map_or(0, |t| t.sentence_id + 1)
    }

    pub fn vocabulary_words(&self) -> Vec<String> {
        self.tokens
            .iter()
            .filter(|t| !t.norm.is_empty())
            .map(|t| t.norm.clone())
            .collect()
    }
}

/// Up to version 0.2.32 every word with a full stop ended a sentence, "Mr." too. Only used to
/// carry the takes of older books over (`ReaderDoc::old_sentences`).
fn ends_sentence_old(word: &str) -> bool {
    let trimmed = word.trim_end_matches(['"', '\'', ')', ']', '”', '’']);
    trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') || trimmed.ends_with('…')
}

/// `word` is the last of its sentence and `next` starts a new one.
fn ends_sentence(word: &str, next: &str) -> bool {
    if !ends_sentence_old(word) {
        return false;
    }
    let next = next.trim_start_matches(|c: char| !c.is_alphanumeric());
    // "Stop!" he said. / at 9 a.m. on Monday / and then… nothing
    if next.starts_with(char::is_lowercase) {
        return false;
    }
    let w = word.trim_start_matches(|c: char| !c.is_alphanumeric());
    let Some(w) = w.strip_suffix('.') else { return true };
    // Initials: J. R. Smith. But "It was I." is a sentence.
    if w.chars().count() == 1 && w != "I" && w.chars().all(char::is_uppercase) {
        return false;
    }
    match w.to_ascii_lowercase().as_str() {
        "mr" | "mrs" | "ms" | "mx" | "dr" | "prof" | "st" | "rev" | "hon" | "gen" | "col" | "capt" | "lt" | "sgt" | "maj" | "cmdr" | "gov" | "sen"
        | "rep" | "messrs" | "mme" | "mlle" | "mt" | "vs" | "e.g" | "i.e" | "cf" => false,
        // No. 5, p. 12, Fig. 3, vol. 2
        "no" | "nos" | "p" | "pp" | "fig" | "vol" | "ch" => !next.starts_with(|c: char| c.is_ascii_digit()),
        _ => true,
    }
}

pub fn normalize_word(w: &str) -> String {
    let mut out = String::with_capacity(w.len());
    for c in w.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !c.is_ascii() {
            out.push_str(plain_letters(c));
        }
    }
    out
}

/// Accented letters as the recognizer writes them ("café" is heard as "cafe").
fn plain_letters(c: char) -> &'static str {
    match c {
        'à'..='å' | 'À'..='Å' | 'ā' | 'Ā' => "a",
        'æ' | 'Æ' => "ae",
        'ç' | 'Ç' | 'č' | 'Č' => "c",
        'è'..='ë' | 'È'..='Ë' | 'ē' | 'Ē' => "e",
        'ì'..='ï' | 'Ì'..='Ï' | 'ī' | 'Ī' => "i",
        'ñ' | 'Ñ' => "n",
        'ò'..='ö' | 'Ò'..='Ö' | 'ø' | 'Ø' | 'ō' | 'Ō' => "o",
        'œ' | 'Œ' => "oe",
        'ù'..='ü' | 'Ù'..='Ü' | 'ū' | 'Ū' => "u",
        'ý' | 'ÿ' | 'Ý' => "y",
        'š' | 'Š' => "s",
        'ž' | 'Ž' => "z",
        'ß' => "ss",
        _ => "",
    }
}

fn phonetic_stem(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev = '\0';
    let replaced = s.replace("ph", "f").replace("ck", "k").replace("qu", "kw");
    for ch in replaced.chars() {
        let c = match ch {
            'c' => 'k',
            'z' => 's',
            other => other,
        };
        if c != prev {
            out.push(c);
            prev = c;
        }
    }
    if out.len() > 3 && out.ends_with('e') {
        out.pop();
    }
    out
}

pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.is_empty() {
        return bb.len();
    }
    if bb.is_empty() {
        return ab.len();
    }
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut cur = vec![0usize; bb.len() + 1];
    for (i, &ca) in ab.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &cb) in bb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (cur[j] + 1).min(prev[j + 1] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[bb.len()]
}

pub fn words_match(spoken: &str, target: &str) -> bool {
    if spoken.is_empty() || target.is_empty() {
        return false;
    }
    if spoken == target {
        return true;
    }
    if spoken.len() >= 3 && target.len() >= 3 && phonetic_stem(spoken) == phonetic_stem(target) {
        return true;
    }
    if target.len() >= 4 && spoken.len() >= 3 {
        let max_d = if target.len() >= 7 { 2 } else { 1 };
        return levenshtein(spoken, target) <= max_d;
    }
    false
}

// ---------------------------------------------------------------------------
// Live Spoken-Word Script Alignment Follower (No Timer Scrolling)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct VoiceFollower {
    pub cursor: usize,
    pub current_page: usize,
    pub speaking: bool,
    pub last_heard: String,
    pub match_flash: f32,
    speech_hold: f32,
    last_utt_id: u64,
    last_utt_words: Vec<String>,
}

impl VoiceFollower {
    pub fn clamp_to_doc(&mut self, doc: &ReaderDoc) {
        if doc.tokens.is_empty() {
            self.cursor = 0;
            self.current_page = 0;
            return;
        }
        if self.cursor >= doc.tokens.len() {
            self.cursor = doc.tokens.len() - 1;
        }
        self.current_page = doc.tokens[self.cursor].page_idx;
    }

    pub fn jump_to(&mut self, doc: &ReaderDoc, word_idx: usize) {
        if doc.tokens.is_empty() {
            self.cursor = 0;
            self.current_page = 0;
            return;
        }
        self.cursor = word_idx.min(doc.tokens.len() - 1);
        self.current_page = doc.tokens[self.cursor].page_idx;
    }

    pub fn set_page(&mut self, doc: &ReaderDoc, page: usize) {
        if doc.pages.is_empty() {
            self.current_page = 0;
            self.cursor = 0;
            return;
        }
        let p = page.min(doc.pages.len() - 1);
        self.current_page = p;
        self.cursor = doc.pages[p].start;
    }

    pub fn retake_sentence(&mut self, doc: &ReaderDoc) {
        if doc.tokens.is_empty() {
            return;
        }
        self.clamp_to_doc(doc);
        let sid = doc.tokens[self.cursor].sentence_id;
        let start = doc.sentence_start(sid).unwrap_or(0);
        if self.cursor <= start + 2 && sid > 0 {
            if let Some(prev_start) = doc.sentence_start(sid - 1) {
                self.jump_to(doc, prev_start);
                return;
            }
        }
        self.jump_to(doc, start);
    }

    /// Update only mic-speaking LED and match highlight flash (never moves cursor on a timer).
    pub fn tick(&mut self, dt: f32, voice_db: f32) {
        if voice_db > -47.0 {
            self.speech_hold = 0.22;
        } else {
            self.speech_hold = (self.speech_hold - dt).max(0.0);
        }
        self.speaking = self.speech_hold > 0.0;
        self.match_flash = (self.match_flash - dt).max(0.0);
    }

    /// Align recognized spoken words against `doc.tokens` around `self.cursor`.
    pub fn ingest_speech(
        &mut self,
        doc: &ReaderDoc,
        utterance_id: u64,
        is_final: bool,
        transcript: &str,
    ) -> bool {
        if doc.tokens.is_empty() {
            return false;
        }
        self.clamp_to_doc(doc);

        let raw_words: Vec<&str> = transcript.split_whitespace().collect();
        if !raw_words.is_empty() {
            let start = raw_words.len().saturating_sub(9);
            self.last_heard = raw_words[start..].join(" ");
        }

        let spoken: Vec<String> = raw_words
            .iter()
            .map(|w| normalize_word(w))
            .filter(|w| !w.is_empty())
            .collect();
        if spoken.is_empty() {
            return false;
        }

        let common_prefix = if self.last_utt_id == utterance_id {
            self.last_utt_words
                .iter()
                .zip(spoken.iter())
                .take_while(|(a, b)| a == b)
                .count()
        } else {
            0
        };
        let tail = &spoken[common_prefix..];

        let mut moved = false;
        for w in tail {
            // Check immediate next word first (+1), then current (0), then +2/+3 for distinctive
            // words. Offsets count words that are read aloud: skipped text and lone punctuation
            // (a dash between spaces) are stepped over.
            let mut ahead = [self.cursor; 4];
            let mut k = self.cursor;
            for slot in ahead.iter_mut().skip(1) {
                k += 1;
                while k < doc.tokens.len() && (doc.tokens[k].skip || doc.tokens[k].norm.is_empty()) {
                    k += 1;
                }
                *slot = k;
            }
            let mut matched_idx = None;
            let candidates: &[usize] = if w.len() >= 3 { &[1, 0, 2, 3] } else { &[1, 0] };
            for &off in candidates {
                let idx = ahead[off];
                if idx < doc.tokens.len() && !doc.tokens[idx].skip && words_match(w, &doc.tokens[idx].norm) {
                    matched_idx = Some(idx);
                    break;
                }
            }
            if let Some(k) = matched_idx {
                self.advance_to_matched(doc, k);
                moved = true;
            }
        }

        // Multi-word phrase re-lock if the reader skipped ahead or retook a nearby sentence
        if !moved && spoken.len() >= 2 {
            let win_lo = self.cursor.saturating_sub(18);
            let win_hi = (self.cursor + 45).min(doc.tokens.len());
            // Match against the words read aloud only, then map back to token indices.
            let idx: Vec<usize> = (win_lo..win_hi).filter(|&i| !doc.tokens[i].skip && !doc.tokens[i].norm.is_empty()).collect();
            let window: Vec<WordToken> = idx.iter().map(|&i| doc.tokens[i].clone()).collect();
            let rel = idx.partition_point(|&i| i < self.cursor);
            if let Some(target_end) = find_phrase_match(&window, &spoken, rel) {
                self.advance_to_matched(doc, idx[target_end]);
                moved = true;
            }
        }

        self.last_utt_id = utterance_id;
        if is_final {
            self.last_utt_words.clear();
        } else {
            self.last_utt_words = spoken;
        }
        moved
    }

    fn advance_to_matched(&mut self, doc: &ReaderDoc, k: usize) {
        let cur_page = doc.tokens[k].page_idx;
        // If speaker just said the final word on the current page, turn page immediately
        // (to the next word read aloud, past a skipped page number or header).
        let next = doc.next_readable(k + 1);
        if next < doc.tokens.len() && next > k && doc.tokens[next].page_idx != cur_page {
            self.cursor = next;
            self.current_page = doc.tokens[next].page_idx;
        } else {
            self.cursor = k;
            self.current_page = cur_page;
        }
        self.match_flash = 0.55;
    }
}

fn find_phrase_match(window: &[WordToken], spoken: &[String], rel_cursor: usize) -> Option<usize> {
    // Try 3-word suffix first, then 2-word suffix with at least one >=4-char distinctive word
    for phrase_len in [3usize, 2usize] {
        if spoken.len() < phrase_len || window.len() < phrase_len {
            continue;
        }
        let phrase = &spoken[spoken.len() - phrase_len..];
        if phrase_len == 2 && phrase.iter().all(|w| w.len() < 4) {
            continue;
        }
        let mut best: Option<(usize, usize)> = None; // (distance_from_cursor, end_idx)
        for i in 0..=window.len() - phrase_len {
            if (0..phrase_len).all(|j| words_match(&phrase[j], &window[i + j].norm)) {
                let end_idx = i + phrase_len - 1;
                let dist = end_idx.abs_diff(rel_cursor);
                if best.is_none_or(|(bd, _)| dist < bd) {
                    best = Some((dist, end_idx));
                }
            }
        }
        if let Some((_, end_idx)) = best {
            return Some(end_idx);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Native File Dialog (Windows comdlg32)
// ---------------------------------------------------------------------------

const BOOK_FILTER: &str = "Books & Scripts (*.txt;*.md;*.epub;*.docx;*.odt;*.pdf;*.rtf;*.html;*.srt;*.vtt)\0*.txt;*.md;*.markdown;*.epub;*.docx;*.odt;*.pdf;*.rtf;*.html;*.htm;*.xhtml;*.srt;*.vtt\0All Files (*.*)\0*.*\0\0";
const AUDIO_FILTER: &str = "Audio (*.wav;*.flac;*.mp3;*.m4a;*.m4b;*.ogg;*.aiff)\0*.wav;*.wave;*.flac;*.mp3;*.m4a;*.m4b;*.mp4;*.aac;*.ogg;*.oga;*.aif;*.aiff\0All Files (*.*)\0*.*\0\0";

pub fn spawn_open_dialog() -> Receiver<Option<PathBuf>> {
    spawn_dialog(BOOK_FILTER, "Open Book or Script for Studio Reader")
}

/// File picker for the EDIT workspace.
pub fn spawn_open_audio_dialog() -> Receiver<Option<PathBuf>> {
    spawn_dialog(AUDIO_FILTER, "Open Audio to Edit")
}

#[cfg(windows)]
fn spawn_dialog(filter: &'static str, title: &'static str) -> Receiver<Option<PathBuf>> {
    let (tx, rx) = bounded(1);
    if crate::hands::off() {
        return rx;
    }
    std::thread::Builder::new()
        .name("voice-file-picker".into())
        .spawn(move || {
            let res = open_file_dialog_win32(filter, title);
            let _ = tx.send(res);
        })
        .ok();
    rx
}

#[cfg(not(windows))]
fn spawn_dialog(_filter: &'static str, _title: &'static str) -> Receiver<Option<PathBuf>> {
    let (tx, rx) = bounded(1);
    let _ = tx.send(None);
    rx
}

#[cfg(windows)]
fn open_file_dialog_win32(filter: &str, title: &str) -> Option<PathBuf> {
    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: usize,
        h_instance: usize,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_custom_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: usize,
        lpfn_hook: usize,
        lp_template_name: *const u16,
        pv_reserved: usize,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    let filter: Vec<u16> = filter.encode_utf16().collect();
    let title: Vec<u16> = format!("{title}\0").encode_utf16().collect();
    let mut file_buf = vec![0u16; 32768];

    let mut ofn = OpenFileNameW {
        l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
        hwnd_owner: 0,
        h_instance: 0,
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: std::ptr::null_mut(),
        n_max_custom_filter: 0,
        n_filter_index: 1,
        lpstr_file: file_buf.as_mut_ptr(),
        n_max_file: file_buf.len() as u32,
        lpstr_file_title: std::ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: std::ptr::null(),
        lpstr_title: title.as_ptr(),
        flags: OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: std::ptr::null(),
        l_cust_data: 0,
        lpfn_hook: 0,
        lp_template_name: std::ptr::null(),
        pv_reserved: 0,
        dw_reserved: 0,
        flags_ex: 0,
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path_str = String::from_utf16_lossy(&file_buf[..end]);
    if path_str.is_empty() {
        None
    } else {
        Some(PathBuf::from(path_str))
    }
}

// ---------------------------------------------------------------------------
// Universal Document Extractors
// ---------------------------------------------------------------------------

fn lower_ext(path: &Path) -> String {
    path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The text this file gave up to version 0.3.0, to find its takes.
pub fn text_before(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    std::panic::catch_unwind(|| old::text(&bytes, &lower_ext(path))).ok()?
}

/// Text files often break every line at the same width. There a line's end is no sentence's end:
/// joins them again when nearly every line ends where the next word had no room.
fn unwrap_lines(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    let long: Vec<usize> = lines.iter().map(|l| l.chars().count()).collect();
    let mut sorted: Vec<usize> = long.iter().copied().filter(|&n| n > 0).collect();
    sorted.sort_unstable();
    let width = sorted.get(sorted.len() * 98 / 100).copied().unwrap_or(0);
    if !(40..=110).contains(&width) {
        return text;
    }
    // Did the line break only because it was full?
    let full = |i: usize| {
        let next = lines.get(i + 1).and_then(|l| l.split_whitespace().next()).map_or(0, |w| w.chars().count());
        long[i] + 1 + next > width
    };
    let inner: Vec<usize> = (0..lines.len().saturating_sub(1)).filter(|&i| long[i] > 0 && long[i + 1] > 0).collect();
    if inner.len() < 4 || inner.iter().filter(|&&i| full(i)).count() * 10 < inner.len() * 8 {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    for (i, l) in lines.iter().enumerate() {
        let joined = i > 0 && inner.binary_search(&(i - 1)).is_ok() && full(i - 1) && marked_heading(lines[i - 1]).is_none();
        if joined {
            // "well-" + "known", "and then--" + "nothing"
            if !out.ends_with(['-', '\u{2014}']) {
                out.push(' ');
            }
            out.push_str(l.trim_start());
        } else {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(l);
        }
    }
    out
}

pub fn load_file(path: &Path) -> Result<(String, String), String> {
    // This runs in the window's own thread: whatever is wrong with a file, the app stays open.
    std::panic::catch_unwind(|| read_file(path)).unwrap_or_else(|_| Err(format!("{} is damaged and could not be read", path.display())))
}

fn read_file(path: &Path) -> Result<(String, String), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let ext = lower_ext(path);
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let text = match ext.as_str() {
        "epub" => extract_epub(&bytes)?,
        "docx" => extract_docx(&bytes)?,
        "odt" => extract_odt(&bytes)?,
        "pdf" => extract_pdf(&bytes)?,
        "rtf" => extract_rtf(&decode_bytes_text(&bytes)),
        "html" | "htm" | "xhtml" => extract_html(&decode_bytes_text(&bytes)),
        "srt" | "vtt" => extract_subtitles(&decode_bytes_text(&bytes)),
        "md" | "markdown" => clean_markdown(&unwrap_lines(&decode_bytes_text(&bytes))),
        _ => unwrap_lines(&decode_bytes_text(&bytes)),
    };

    let cleaned = normalize_prose(&text);
    if cleaned.split_whitespace().next().is_none() {
        return Err(format!("No readable text found in {}", path.display()));
    }
    Ok((title, cleaned))
}

fn decode_bytes_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>().0.iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(body) {
        Ok(s) => s.to_string(),
        Err(_) => body.iter().map(|&b| cp1252(b)).collect(),
    }
}

/// Windows-1252, the usual encoding of older Windows text and RTF files. Unlike Latin-1 it has
/// curly quotes, dashes and the ellipsis at 0x80..0x9F.
fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', ' ', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', ' ', 'Ž', ' ', //
        ' ', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', ' ', 'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9F => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

fn normalize_prose(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;
    // Soft hyphens and zero-width marks are not part of the words.
    let text = text.replace("\r\n", "\n").replace('\r', "\n").replace(['\u{ad}', '\u{200b}', '\u{2060}', '\u{feff}'], "");
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            blank_run += 1;
            if blank_run == 1 && !out.is_empty() {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(line);
        }
    }
    out
}

/// The text as Markdown books were kept up to version 0.2.32, to find their takes.
pub fn without_heading_marks(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').map(|l| if l.starts_with('#') { l.trim_start_matches('#').trim_start() } else { l }).collect();
    lines.join("\n")
}

fn clean_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.replace("\r\n", "\n").lines() {
        let trimmed = line.trim();
        // Headings keep their mark: it makes them chapters.
        let cleaned = trimmed.replace("**", "").replace("__", "").replace('`', "");
        out.push_str(&cleaned);
        out.push('\n');
    }
    out
}

fn extract_subtitles(text: &str) -> String {
    let mut out = String::new();
    for raw in text.replace("\r\n", "\n").lines() {
        let t = raw.trim();
        if t.is_empty()
            || t.eq_ignore_ascii_case("WEBVTT")
            || t.contains("-->")
            || t.chars().all(|c| c.is_ascii_digit())
        {
            if t.is_empty() && !out.ends_with("\n\n") && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        out.push_str(&strip_inline_tags(t));
        out.push('\n');
    }
    out
}

fn strip_inline_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&out)
}

fn extract_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut skip_tag: Option<&'static str> = None;
    let mut pre = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if skip_tag.is_none() && html[i..].starts_with("<!--") {
                i = html[i + 4..].find("-->").map_or(bytes.len(), |p| i + 4 + p + 3);
                continue;
            }
            let end = bytes[i + 1..]
                .iter()
                .position(|&b| b == b'>')
                .map(|p| i + 1 + p)
                .unwrap_or(bytes.len());
            let raw_tag = &html[i + 1..end];
            i = end + 1;
            let closed = raw_tag.ends_with('/');
            // The name is enough, and a tag can hold a whole picture.
            let name = raw_tag.trim_start();
            let closing = name.starts_with('/');
            let name = name.trim_start_matches('/').trim_start();
            let name = &name[..name.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(name.len())];
            let name = if name.len() <= 12 { name.to_ascii_lowercase() } else { String::new() };
            if let Some(until) = skip_tag {
                if closing && name == until {
                    skip_tag = None;
                }
                continue;
            }
            match name.as_str() {
                "head" if !closing && !closed => skip_tag = Some("head"),
                // What is inside can hold any sign, so only the closing tag counts.
                "script" | "style" if !closing && !closed => {
                    let end = format!("</{name}");
                    i = (i..bytes.len()).find(|&k| bytes[k] == b'<' && bytes.get(k..k + end.len()).is_some_and(|t| t.eq_ignore_ascii_case(end.as_bytes()))).unwrap_or(bytes.len());
                }
                "pre" => {
                    pre = if closing { pre.saturating_sub(1) } else { pre + 1 };
                    new_line(&mut out);
                }
                "p" | "div" | "br" | "hr" | "li" | "ul" | "ol" | "dl" | "dt" | "dd" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "table"
                | "section" | "article" | "header" | "footer" | "aside" | "figure" | "figcaption" | "title" => new_line(&mut out),
                // Cells of a table are not one word.
                "td" | "th" => out.push(' '),
                _ => {}
            }
            continue;
        }
        let next_lt = bytes[i..].iter().position(|&b| b == b'<').map(|p| i + p).unwrap_or(bytes.len());
        if skip_tag.is_none() {
            let chunk = &html[i..next_lt];
            // Where the file has a line break, the page has a space.
            let chunk = if pre == 0 { chunk.replace(['\n', '\r', '\t'], " ") } else { chunk.to_string() };
            out.push_str(&decode_html_entities(&chunk));
        }
        i = next_lt;
    }
    out
}

fn new_line(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// The character `&name;` or `&#123;` stands for (`name` without the marks).
fn entity(name: &str) -> Option<char> {
    let number = |n: u32| match n {
        // Old Windows pages: &#146; is meant as a curly quote.
        0x80..=0x9F => Some(cp1252(n as u8)),
        0 => None,
        _ => char::from_u32(n),
    };
    if let Some(n) = name.strip_prefix('#') {
        return match n.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok().and_then(number),
            None => n.parse().ok().and_then(number),
        };
    }
    if name == "apos" {
        return Some('\'');
    }
    let at = ENTITIES.binary_search_by_key(&name, |e| e.0).ok()?;
    char::from_u32(ENTITIES[at].1)
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let semi = rest.as_bytes().iter().take(13).position(|&b| b == b';');
        match semi.and_then(|semi| Some((semi, entity(&rest[..semi])?))) {
            Some((semi, c)) => {
                out.push(if c == '\u{a0}' { ' ' } else { c });
                rest = &rest[semi + 1..];
            }
            None => out.push('&'),
        }
    }
    out.push_str(rest);
    out
}

/// The named characters of HTML 4, sorted.
#[rustfmt::skip]
const ENTITIES: [(&str, u32); 252] = [
    ("AElig", 0xc6), ("Aacute", 0xc1), ("Acirc", 0xc2), ("Agrave", 0xc0), ("Alpha", 0x391), ("Aring", 0xc5), ("Atilde", 0xc3), ("Auml", 0xc4),
    ("Beta", 0x392), ("Ccedil", 0xc7), ("Chi", 0x3a7), ("Dagger", 0x2021), ("Delta", 0x394), ("ETH", 0xd0), ("Eacute", 0xc9), ("Ecirc", 0xca),
    ("Egrave", 0xc8), ("Epsilon", 0x395), ("Eta", 0x397), ("Euml", 0xcb), ("Gamma", 0x393), ("Iacute", 0xcd), ("Icirc", 0xce), ("Igrave", 0xcc),
    ("Iota", 0x399), ("Iuml", 0xcf), ("Kappa", 0x39a), ("Lambda", 0x39b), ("Mu", 0x39c), ("Ntilde", 0xd1), ("Nu", 0x39d), ("OElig", 0x152),
    ("Oacute", 0xd3), ("Ocirc", 0xd4), ("Ograve", 0xd2), ("Omega", 0x3a9), ("Omicron", 0x39f), ("Oslash", 0xd8), ("Otilde", 0xd5), ("Ouml", 0xd6),
    ("Phi", 0x3a6), ("Pi", 0x3a0), ("Prime", 0x2033), ("Psi", 0x3a8), ("Rho", 0x3a1), ("Scaron", 0x160), ("Sigma", 0x3a3), ("THORN", 0xde),
    ("Tau", 0x3a4), ("Theta", 0x398), ("Uacute", 0xda), ("Ucirc", 0xdb), ("Ugrave", 0xd9), ("Upsilon", 0x3a5), ("Uuml", 0xdc), ("Xi", 0x39e),
    ("Yacute", 0xdd), ("Yuml", 0x178), ("Zeta", 0x396), ("aacute", 0xe1), ("acirc", 0xe2), ("acute", 0xb4), ("aelig", 0xe6), ("agrave", 0xe0),
    ("alefsym", 0x2135), ("alpha", 0x3b1), ("amp", 0x26), ("and", 0x2227), ("ang", 0x2220), ("aring", 0xe5), ("asymp", 0x2248), ("atilde", 0xe3),
    ("auml", 0xe4), ("bdquo", 0x201e), ("beta", 0x3b2), ("brvbar", 0xa6), ("bull", 0x2022), ("cap", 0x2229), ("ccedil", 0xe7), ("cedil", 0xb8),
    ("cent", 0xa2), ("chi", 0x3c7), ("circ", 0x2c6), ("clubs", 0x2663), ("cong", 0x2245), ("copy", 0xa9), ("crarr", 0x21b5), ("cup", 0x222a),
    ("curren", 0xa4), ("dArr", 0x21d3), ("dagger", 0x2020), ("darr", 0x2193), ("deg", 0xb0), ("delta", 0x3b4), ("diams", 0x2666), ("divide", 0xf7),
    ("eacute", 0xe9), ("ecirc", 0xea), ("egrave", 0xe8), ("empty", 0x2205), ("emsp", 0x2003), ("ensp", 0x2002), ("epsilon", 0x3b5), ("equiv", 0x2261),
    ("eta", 0x3b7), ("eth", 0xf0), ("euml", 0xeb), ("euro", 0x20ac), ("exist", 0x2203), ("fnof", 0x192), ("forall", 0x2200), ("frac12", 0xbd),
    ("frac14", 0xbc), ("frac34", 0xbe), ("frasl", 0x2044), ("gamma", 0x3b3), ("ge", 0x2265), ("gt", 0x3e), ("hArr", 0x21d4), ("harr", 0x2194),
    ("hearts", 0x2665), ("hellip", 0x2026), ("iacute", 0xed), ("icirc", 0xee), ("iexcl", 0xa1), ("igrave", 0xec), ("image", 0x2111),
    ("infin", 0x221e), ("int", 0x222b), ("iota", 0x3b9), ("iquest", 0xbf), ("isin", 0x2208), ("iuml", 0xef), ("kappa", 0x3ba), ("lArr", 0x21d0),
    ("lambda", 0x3bb), ("lang", 0x2329), ("laquo", 0xab), ("larr", 0x2190), ("lceil", 0x2308), ("ldquo", 0x201c), ("le", 0x2264), ("lfloor", 0x230a),
    ("lowast", 0x2217), ("loz", 0x25ca), ("lrm", 0x200e), ("lsaquo", 0x2039), ("lsquo", 0x2018), ("lt", 0x3c), ("macr", 0xaf), ("mdash", 0x2014),
    ("micro", 0xb5), ("middot", 0xb7), ("minus", 0x2212), ("mu", 0x3bc), ("nabla", 0x2207), ("nbsp", 0xa0), ("ndash", 0x2013), ("ne", 0x2260),
    ("ni", 0x220b), ("not", 0xac), ("notin", 0x2209), ("nsub", 0x2284), ("ntilde", 0xf1), ("nu", 0x3bd), ("oacute", 0xf3), ("ocirc", 0xf4),
    ("oelig", 0x153), ("ograve", 0xf2), ("oline", 0x203e), ("omega", 0x3c9), ("omicron", 0x3bf), ("oplus", 0x2295), ("or", 0x2228), ("ordf", 0xaa),
    ("ordm", 0xba), ("oslash", 0xf8), ("otilde", 0xf5), ("otimes", 0x2297), ("ouml", 0xf6), ("para", 0xb6), ("part", 0x2202), ("permil", 0x2030),
    ("perp", 0x22a5), ("phi", 0x3c6), ("pi", 0x3c0), ("piv", 0x3d6), ("plusmn", 0xb1), ("pound", 0xa3), ("prime", 0x2032), ("prod", 0x220f),
    ("prop", 0x221d), ("psi", 0x3c8), ("quot", 0x22), ("rArr", 0x21d2), ("radic", 0x221a), ("rang", 0x232a), ("raquo", 0xbb), ("rarr", 0x2192),
    ("rceil", 0x2309), ("rdquo", 0x201d), ("real", 0x211c), ("reg", 0xae), ("rfloor", 0x230b), ("rho", 0x3c1), ("rlm", 0x200f), ("rsaquo", 0x203a),
    ("rsquo", 0x2019), ("sbquo", 0x201a), ("scaron", 0x161), ("sdot", 0x22c5), ("sect", 0xa7), ("shy", 0xad), ("sigma", 0x3c3), ("sigmaf", 0x3c2),
    ("sim", 0x223c), ("spades", 0x2660), ("sub", 0x2282), ("sube", 0x2286), ("sum", 0x2211), ("sup", 0x2283), ("sup1", 0xb9), ("sup2", 0xb2),
    ("sup3", 0xb3), ("supe", 0x2287), ("szlig", 0xdf), ("tau", 0x3c4), ("there4", 0x2234), ("theta", 0x3b8), ("thetasym", 0x3d1), ("thinsp", 0x2009),
    ("thorn", 0xfe), ("tilde", 0x2dc), ("times", 0xd7), ("trade", 0x2122), ("uArr", 0x21d1), ("uacute", 0xfa), ("uarr", 0x2191), ("ucirc", 0xfb),
    ("ugrave", 0xf9), ("uml", 0xa8), ("upsih", 0x3d2), ("upsilon", 0x3c5), ("uuml", 0xfc), ("weierp", 0x2118), ("xi", 0x3be), ("yacute", 0xfd),
    ("yen", 0xa5), ("yuml", 0xff), ("zeta", 0x3b6), ("zwj", 0x200d), ("zwnj", 0x200c),
];

fn extract_rtf(rtf: &str) -> String {
    let mut out = String::with_capacity(rtf.len() / 2);
    let bytes = rtf.as_bytes();
    let mut i = 0usize;
    // For every open group: is it skipped, and how many characters stand in for a \u one.
    let mut groups = vec![(false, 1usize)];
    // Stand-ins still to pass over, for programs that do not know \u.
    let mut stand_ins = 0usize;
    // First half of a character that is written as two.
    let mut half: Option<u16> = None;

    while i < bytes.len() {
        let (skip, uc) = *groups.last().expect("a group");
        match bytes[i] {
            b'{' => {
                stand_ins = 0;
                groups.push((skip, uc));
                i += 1;
            }
            b'}' => {
                stand_ins = 0;
                if groups.len() > 1 {
                    groups.pop();
                }
                i += 1;
            }
            b'\\' => {
                i += 1;
                let Some(&c) = bytes.get(i) else { break };
                let mut put = |out: &mut String, c: char| {
                    if stand_ins > 0 {
                        stand_ins -= 1;
                    } else if !skip {
                        out.push(c);
                    }
                };
                match c {
                    b'*' => {
                        groups.last_mut().expect("a group").0 = true;
                        i += 1;
                    }
                    b'\'' => {
                        if let Some(v) = rtf.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                            put(&mut out, cp1252(v));
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b'\r' | b'\n' => {
                        put(&mut out, '\n');
                        i += 1;
                    }
                    _ if c.is_ascii_alphabetic() => {
                        let start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &rtf[start..i];
                        let num_start = i;
                        if bytes.get(i) == Some(&b'-') {
                            i += 1;
                        }
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let num = rtf[num_start..i].parse::<i64>().ok();
                        if bytes.get(i) == Some(&b' ') {
                            i += 1;
                        }
                        match word {
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "object" | "header" | "headerl" | "headerr" | "headerf" | "footer"
                            | "footerl" | "footerr" | "footerf" => groups.last_mut().expect("a group").0 = true,
                            "uc" => groups.last_mut().expect("a group").1 = num.unwrap_or(1).clamp(0, 16) as usize,
                            // Raw bytes of a picture or the like.
                            "bin" => {
                                i = i.saturating_add(num.unwrap_or(0).max(0) as usize).min(bytes.len());
                                while !rtf.is_char_boundary(i) {
                                    i += 1;
                                }
                            }
                            "par" | "line" | "sect" | "page" | "row" => put(&mut out, '\n'),
                            "tab" | "cell" => put(&mut out, ' '),
                            "emdash" => put(&mut out, '—'),
                            "endash" => put(&mut out, '–'),
                            "lquote" => put(&mut out, '‘'),
                            "rquote" => put(&mut out, '’'),
                            "ldblquote" => put(&mut out, '“'),
                            "rdblquote" => put(&mut out, '”'),
                            "bullet" => put(&mut out, '•'),
                            "u" => {
                                stand_ins = 0;
                                let unit = num.unwrap_or(0) as u16;
                                if !skip {
                                    match (half.take(), unit) {
                                        (_, 0xD800..=0xDBFF) => half = Some(unit),
                                        (Some(h), 0xDC00..=0xDFFF) => out.extend(char::decode_utf16([h, unit]).flatten()),
                                        (_, 0) => {}
                                        _ => out.extend(char::from_u32(unit as u32)),
                                    }
                                }
                                stand_ins = uc;
                            }
                            _ => {}
                        }
                    }
                    _ => {
                        // One sign: \\ \{ \} stand for themselves, \~ is a space, \_ a hyphen,
                        // \- a place where the word may be split.
                        let c = rtf[i..].chars().next().unwrap_or(' ');
                        match c {
                            '\\' | '{' | '}' => put(&mut out, c),
                            '~' => put(&mut out, ' '),
                            '_' => put(&mut out, '-'),
                            _ => {}
                        }
                        i += c.len_utf8();
                    }
                }
            }
            b'\r' | b'\n' => i += 1,
            _ => {
                let c = rtf[i..].chars().next().unwrap_or(' ');
                if stand_ins > 0 {
                    stand_ins -= 1;
                } else if !skip {
                    out.push(c);
                }
                i += c.len_utf8();
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Minimal Pure-Rust ZIP Reader (Stored + Deflate)
// ---------------------------------------------------------------------------

struct ZipEntry {
    name: String,
    method: u16,
    comp_size: usize,
    local_header_offset: usize,
}

fn le_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn zip_entries(data: &[u8]) -> Result<Vec<ZipEntry>, String> {
    if data.len() < 22 {
        return Err("Invalid ZIP archive".into());
    }
    let min_eocd = data.len().saturating_sub(65535 + 22);
    let mut eocd_pos = None;
    for pos in (min_eocd..=data.len() - 22).rev() {
        if le_u32(data, pos) == 0x0605_4B50 {
            eocd_pos = Some(pos);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "ZIP central directory not found".to_string())?;
    let total_entries = le_u16(data, eocd + 10) as usize;
    let cd_offset = le_u32(data, eocd + 16) as usize;
    if cd_offset >= data.len() {
        return Err("Corrupt ZIP central directory offset".into());
    }

    let mut entries = Vec::with_capacity(total_entries);
    let mut pos = cd_offset;
    for _ in 0..total_entries {
        if pos + 46 > data.len() || le_u32(data, pos) != 0x0201_4B50 {
            break;
        }
        let method = le_u16(data, pos + 10);
        let comp_size = le_u32(data, pos + 20) as usize;
        let name_len = le_u16(data, pos + 28) as usize;
        let extra_len = le_u16(data, pos + 30) as usize;
        let comment_len = le_u16(data, pos + 32) as usize;
        let local_header_offset = le_u32(data, pos + 42) as usize;
        let name_end = (pos + 46 + name_len).min(data.len());
        let name = String::from_utf8_lossy(&data[pos + 46..name_end]).to_string();
        entries.push(ZipEntry {
            name,
            method,
            comp_size,
            local_header_offset,
        });
        pos += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

fn zip_read_entry(data: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, String> {
    let lfh = entry.local_header_offset;
    if lfh + 30 > data.len() || le_u32(data, lfh) != 0x0403_4B50 {
        return Err(format!("Bad local ZIP header for {}", entry.name));
    }
    let name_len = le_u16(data, lfh + 26) as usize;
    let extra_len = le_u16(data, lfh + 28) as usize;
    let data_start = lfh + 30 + name_len + extra_len;
    let data_end = data_start.saturating_add(entry.comp_size).min(data.len());
    let slice = data.get(data_start..data_end).ok_or_else(|| format!("{} is cut off: the file is incomplete", entry.name))?;
    match entry.method {
        0 => Ok(slice.to_vec()),
        8 => {
            let mut dec = DeflateDecoder::new(slice);
            let mut out = Vec::new();
            // No book has half a gigabyte of text: a broken or hostile file.
            dec.by_ref()
                .take(512 << 20)
                .read_to_end(&mut out)
                .map_err(|e| format!("ZIP deflate error in {}: {e}", entry.name))?;
            Ok(out)
        }
        m => Err(format!("Unsupported ZIP compression method {m} in {}", entry.name)),
    }
}

fn extract_docx(bytes: &[u8]) -> Result<String, String> {
    let entries = zip_entries(bytes)?;
    let doc_entry = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case("word/document.xml"))
        .ok_or_else(|| "DOCX missing word/document.xml".to_string())?;
    let xml_bytes = zip_read_entry(bytes, doc_entry)?;
    let xml_str = String::from_utf8_lossy(&xml_bytes);
    let mut reader = Reader::from_str(&xml_str);
    let mut out = String::new();
    let mut in_text = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                if e.name().as_ref() == b"w:t" {
                    in_text = true;
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if name.as_ref() == b"w:tab" {
                    out.push(' ');
                } else if name.as_ref() == b"w:br" || name.as_ref() == b"w:cr" {
                    out.push('\n');
                } else if name.as_ref() == b"w:noBreakHyphen" {
                    out.push('-');
                }
            }
            Ok(Event::Text(e)) if in_text => {
                if let Ok(txt) = e.decode() {
                    out.push_str(&txt);
                }
            }
            Ok(Event::GeneralRef(e)) if in_text => out.extend(e.decode().ok().and_then(|n| entity(&n))),
            Ok(Event::End(e)) => {
                let name = e.name();
                if name.as_ref() == b"w:t" {
                    in_text = false;
                } else if name.as_ref() == b"w:p" && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("DOCX XML error: {e}")),
            _ => {}
        }
    }
    Ok(out)
}

fn extract_odt(bytes: &[u8]) -> Result<String, String> {
    let entries = zip_entries(bytes)?;
    let entry = entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case("content.xml"))
        .ok_or_else(|| "ODT missing content.xml".to_string())?;
    let xml_bytes = zip_read_entry(bytes, entry)?;
    let xml_str = String::from_utf8_lossy(&xml_bytes);
    let mut reader = Reader::from_str(&xml_str);
    let mut out = String::new();
    // Paragraphs can hold footnotes, which hold paragraphs.
    let mut paras = 0usize;
    // Inside a footnote, a comment or deleted text: not read aloud.
    let mut aside = 0usize;
    let is_para = |n: &[u8]| matches!(n, b"text:p" | b"text:h");
    let is_aside = |n: &[u8]| matches!(n, b"text:note" | b"office:annotation" | b"text:tracked-changes");

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let n = e.name();
                aside += is_aside(n.as_ref()) as usize;
                paras += is_para(n.as_ref()) as usize;
            }
            Ok(Event::End(e)) => {
                let n = e.name();
                if is_aside(n.as_ref()) {
                    aside = aside.saturating_sub(1);
                } else if is_para(n.as_ref()) {
                    paras = paras.saturating_sub(1);
                    if aside == 0 {
                        new_line(&mut out);
                    }
                }
            }
            Ok(Event::Empty(e)) if aside == 0 => match e.name().as_ref() {
                b"text:s" | b"text:tab" => out.push(' '),
                b"text:line-break" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Text(e)) if paras > 0 && aside == 0 => {
                if let Ok(txt) = e.decode() {
                    out.push_str(&txt);
                }
            }
            Ok(Event::GeneralRef(e)) if paras > 0 && aside == 0 => out.extend(e.decode().ok().and_then(|n| entity(&n))),
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("ODT XML error: {e}")),
            _ => {}
        }
    }
    Ok(out)
}

/// The file a link in an e-book means: links are relative and written as for the web.
fn epub_path(base: &str, href: &str) -> String {
    let href = decode_html_entities(href.split('#').next().unwrap_or(""));
    let (b, mut raw, mut i) = (href.as_bytes(), Vec::with_capacity(href.len()), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        raw.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    let href = String::from_utf8_lossy(&raw).into_owned();
    let mut parts: Vec<&str> = if href.starts_with('/') { vec![] } else { base.split('/').collect() };
    for p in href.split('/') {
        match p {
            ".." => {
                parts.pop();
            }
            _ => parts.push(p),
        }
    }
    parts.retain(|p| !p.is_empty() && *p != ".");
    parts.join("/")
}

fn extract_epub(bytes: &[u8]) -> Result<String, String> {
    let entries = zip_entries(bytes)?;
    let mut opf_path = None;
    if let Some(container) = entries.iter().find(|e| e.name.eq_ignore_ascii_case("META-INF/container.xml")) {
        if let Ok(cbytes) = zip_read_entry(bytes, container) {
            let cstr = String::from_utf8_lossy(&cbytes);
            let mut r = Reader::from_str(&cstr);
            loop {
                match r.read_event() {
                    Ok(Event::Empty(e)) | Ok(Event::Start(e)) if opf_path.is_none() && e.local_name().as_ref() == b"rootfile" => {
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref() == b"full-path" {
                                opf_path = Some(String::from_utf8_lossy(&attr.value).to_string());
                            }
                        }
                    }
                    Ok(Event::Eof) | Err(_) => break,
                    _ => {}
                }
            }
        }
    }

    let mut chapter_paths: Vec<String> = Vec::new();
    if let Some(opf) = opf_path.or_else(|| entries.iter().find(|e| e.name.ends_with(".opf")).map(|e| e.name.clone())) {
        let base_dir = opf.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        if let Some(opf_entry) = entries.iter().find(|e| e.name == opf) {
            if let Ok(obytes) = zip_read_entry(bytes, opf_entry) {
                let ostr = String::from_utf8_lossy(&obytes);
                let mut manifest: HashMap<String, String> = HashMap::new();
                let mut spine: Vec<String> = Vec::new();
                let mut r = Reader::from_str(&ostr);
                loop {
                    match r.read_event() {
                        Ok(Event::Empty(e)) | Ok(Event::Start(e)) => match e.local_name().as_ref() {
                            b"item" => {
                                let mut id = None;
                                let mut href = None;
                                for attr in e.attributes().flatten() {
                                    match attr.key.as_ref() {
                                        b"id" => id = Some(String::from_utf8_lossy(&attr.value).to_string()),
                                        b"href" => href = Some(String::from_utf8_lossy(&attr.value).to_string()),
                                        _ => {}
                                    }
                                }
                                if let (Some(i), Some(h)) = (id, href) {
                                    manifest.insert(i, epub_path(base_dir, &h));
                                }
                            }
                            b"itemref" => {
                                for attr in e.attributes().flatten() {
                                    if attr.key.as_ref() == b"idref" {
                                        spine.push(String::from_utf8_lossy(&attr.value).to_string());
                                    }
                                }
                            }
                            _ => {}
                        },
                        Ok(Event::Eof) | Err(_) => break,
                        _ => {}
                    }
                }
                for idref in spine {
                    if let Some(p) = manifest.get(&idref) {
                        chapter_paths.push(p.clone());
                    }
                }
            }
        }
    }

    if chapter_paths.is_empty() {
        chapter_paths = entries
            .iter()
            .filter(|e| {
                let l = e.name.to_ascii_lowercase();
                (l.ends_with(".xhtml") || l.ends_with(".html") || l.ends_with(".htm"))
                    && !l.contains("toc")
                    && !l.contains("nav")
            })
            .map(|e| e.name.clone())
            .collect();
        chapter_paths.sort();
    }

    let mut out = String::new();
    for ch_path in chapter_paths {
        if let Some(ent) = entries.iter().find(|e| e.name == ch_path || e.name.eq_ignore_ascii_case(&ch_path)) {
            if let Ok(cbytes) = zip_read_entry(bytes, ent) {
                let txt = extract_html(&decode_bytes_text(&cbytes));
                if !txt.trim().is_empty() {
                    out.push_str(&txt);
                    out.push('\n');
                }
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Pure-Rust Text-Layer PDF Extractor (FlateDecode + ToUnicode CMap + BT/ET)
// ---------------------------------------------------------------------------

fn extract_pdf(bytes: &[u8]) -> Result<String, String> {
    let mut streams: Vec<Vec<u8>> = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_subslice(&bytes[pos..], b"stream") {
        let s_idx = pos + rel;
        let dict_start = s_idx.saturating_sub(256);
        let dict_slice = &bytes[dict_start..s_idx];
        let is_flate = find_subslice(dict_slice, b"FlateDecode").is_some();

        let mut data_start = s_idx + 6;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        } else {
            pos = s_idx + 6;
            continue;
        }

        if let Some(end_rel) = find_subslice(&bytes[data_start..], b"endstream") {
            let mut raw = &bytes[data_start..data_start + end_rel];
            while raw.ends_with(b"\n") || raw.ends_with(b"\r") {
                raw = &raw[..raw.len() - 1];
            }
            if is_flate {
                let mut z = ZlibDecoder::new(raw);
                let mut dec = Vec::new();
                if z.read_to_end(&mut dec).is_ok() {
                    streams.push(dec);
                } else {
                    let mut d = DeflateDecoder::new(raw);
                    let mut dec2 = Vec::new();
                    if d.read_to_end(&mut dec2).is_ok() {
                        streams.push(dec2);
                    }
                }
            } else {
                streams.push(raw.to_vec());
            }
            pos = data_start + end_rel + 9;
        } else {
            break;
        }
    }

    let mut cmap: HashMap<u32, String> = HashMap::new();
    for st in &streams {
        if find_subslice(st, b"begincmap").is_some() || find_subslice(st, b"beginbfchar").is_some() {
            parse_tounicode_cmap(&String::from_utf8_lossy(st), &mut cmap);
        }
    }

    let mut out = String::new();
    for st in &streams {
        if find_subslice(st, b"BT").is_some() {
            let chunk = parse_pdf_text_stream(st, &cmap);
            if !chunk.trim().is_empty() {
                out.push_str(&chunk);
                out.push('\n');
            }
        }
    }
    if out.trim().is_empty() {
        return Err("PDF has no extractable text layer (scanned/image-only PDF). Copy text or convert to TXT/EPUB/DOCX.".into());
    }
    Ok(out)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_tounicode_cmap(s: &str, map: &mut HashMap<u32, String>) {
    let lines: Vec<&str> = s.lines().map(str::trim).collect();
    let mut i = 0usize;
    while i < lines.len() {
        if lines[i].ends_with("beginbfchar") {
            i += 1;
            while i < lines.len() && !lines[i].starts_with("endbfchar") {
                let parts: Vec<&str> = lines[i].split_whitespace().collect();
                if parts.len() >= 2 {
                    if let (Some(k), Some(v)) = (parse_hex_u32(parts[0]), parse_hex_utf16(parts[1])) {
                        map.insert(k, v);
                    }
                }
                i += 1;
            }
        } else if lines[i].ends_with("beginbfrange") {
            i += 1;
            while i < lines.len() && !lines[i].starts_with("endbfrange") {
                let parts: Vec<&str> = lines[i].split_whitespace().collect();
                if parts.len() >= 3 {
                    if let (Some(lo), Some(hi)) = (parse_hex_u32(parts[0]), parse_hex_u32(parts[1])) {
                        if let Some(base) = parse_hex_u32(parts[2]) {
                            for offset in 0..=(hi.saturating_sub(lo)).min(512) {
                                if let Some(ch) = char::from_u32(base + offset) {
                                    map.insert(lo + offset, ch.to_string());
                                }
                            }
                        }
                    }
                }
                i += 1;
            }
        }
        i += 1;
    }
}

fn parse_hex_u32(tok: &str) -> Option<u32> {
    let h = tok.trim_matches(|c| c == '<' || c == '>');
    u32::from_str_radix(h, 16).ok()
}

fn parse_hex_utf16(tok: &str) -> Option<String> {
    let h = tok.trim_matches(|c| c == '<' || c == '>');
    if h.len() >= 4 && h.len() % 4 == 0 {
        let mut units = Vec::new();
        for c in h.as_bytes().as_chunks::<4>().0 {
            let s = std::str::from_utf8(c).ok()?;
            units.push(u16::from_str_radix(s, 16).ok()?);
        }
        Some(String::from_utf16_lossy(&units))
    } else if h.len() == 2 {
        let v = u8::from_str_radix(h, 16).ok()?;
        Some((v as char).to_string())
    } else {
        None
    }
}

fn parse_pdf_text_stream(stream: &[u8], cmap: &HashMap<u32, String>) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_bt = false;
    let mut last_tokens: Vec<String> = Vec::new();

    while i < stream.len() {
        let b = stream[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < stream.len() && stream[i] != b'\n' && stream[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'(' {
            let (lit, next_i) = read_pdf_literal(stream, i);
            if in_bt {
                last_tokens.push(format!("S:{lit}"));
            }
            i = next_i;
            continue;
        }
        if b == b'<' && stream.get(i + 1) != Some(&b'<') {
            if let Some(end) = stream[i + 1..].iter().position(|&c| c == b'>') {
                let hex = &stream[i + 1..i + 1 + end];
                if in_bt {
                    let s = decode_pdf_hex(hex, cmap);
                    last_tokens.push(format!("S:{s}"));
                }
                i += 2 + end;
                continue;
            }
        }
        if b == b'[' {
            let (arr_str, next_i) = read_pdf_array(stream, i, cmap);
            if in_bt {
                last_tokens.push(format!("S:{arr_str}"));
            }
            i = next_i;
            continue;
        }

        let start = i;
        while i < stream.len()
            && !stream[i].is_ascii_whitespace()
            && !matches!(stream[i], b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'%')
        {
            i += 1;
        }
        if start == i {
            i += 1;
            continue;
        }
        let op = String::from_utf8_lossy(&stream[start..i]).to_string();
        match op.as_str() {
            "BT" => {
                in_bt = true;
                last_tokens.clear();
            }
            "ET" => {
                in_bt = false;
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                last_tokens.clear();
            }
            "Tj" | "'" | "\"" | "TJ" if in_bt => {
                if op == "'" || op == "\"" {
                    out.push('\n');
                }
                for tok in &last_tokens {
                    if let Some(s) = tok.strip_prefix("S:") {
                        out.push_str(s);
                    }
                }
                last_tokens.clear();
            }
            "T*" if in_bt => {
                out.push('\n');
                last_tokens.clear();
            }
            "Td" | "TD" if in_bt => {
                if let Some(ty) = last_tokens.last().and_then(|s| s.parse::<f32>().ok()) {
                    if ty.abs() > 1.0 && !out.ends_with('\n') && !out.is_empty() {
                        out.push('\n');
                    } else if !out.ends_with(' ') && !out.ends_with('\n') && !out.is_empty() {
                        out.push(' ');
                    }
                }
                last_tokens.clear();
            }
            "Tm" if in_bt => {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                last_tokens.clear();
            }
            _ => {
                if in_bt {
                    if last_tokens.len() > 8 {
                        last_tokens.remove(0);
                    }
                    last_tokens.push(op);
                }
            }
        }
    }
    out
}

fn read_pdf_literal(stream: &[u8], start: usize) -> (String, usize) {
    let mut i = start + 1;
    let mut depth = 1i32;
    let mut bytes_out = Vec::new();
    while i < stream.len() && depth > 0 {
        let b = stream[i];
        if b == b'\\' && i + 1 < stream.len() {
            i += 1;
            match stream[i] {
                b'n' => bytes_out.push(b'\n'),
                b'r' => bytes_out.push(b'\r'),
                b't' => bytes_out.push(b'\t'),
                b'b' => bytes_out.push(0x08),
                b'f' => bytes_out.push(0x0C),
                b'(' | b')' | b'\\' => bytes_out.push(stream[i]),
                b'0'..=b'7' => {
                    let mut oct = stream[i] - b'0';
                    for _ in 0..2 {
                        if i + 1 < stream.len() && matches!(stream[i + 1], b'0'..=b'7') {
                            i += 1;
                            oct = oct.wrapping_mul(8).wrapping_add(stream[i] - b'0');
                        } else {
                            break;
                        }
                    }
                    bytes_out.push(oct);
                }
                _ => {}
            }
            i += 1;
        } else if b == b'(' {
            depth += 1;
            bytes_out.push(b);
            i += 1;
        } else if b == b')' {
            depth -= 1;
            if depth > 0 {
                bytes_out.push(b);
            }
            i += 1;
        } else {
            bytes_out.push(b);
            i += 1;
        }
    }
    (decode_bytes_text(&bytes_out), i)
}

fn read_pdf_array(stream: &[u8], start: usize, cmap: &HashMap<u32, String>) -> (String, usize) {
    let mut i = start + 1;
    let mut out = String::new();
    while i < stream.len() {
        let b = stream[i];
        if b == b']' {
            return (out, i + 1);
        }
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'(' {
            let (s, next_i) = read_pdf_literal(stream, i);
            out.push_str(&s);
            i = next_i;
            continue;
        }
        if b == b'<' && stream.get(i + 1) != Some(&b'<') {
            if let Some(end) = stream[i + 1..].iter().position(|&c| c == b'>') {
                out.push_str(&decode_pdf_hex(&stream[i + 1..i + 1 + end], cmap));
                i += 2 + end;
                continue;
            }
        }
        let num_start = i;
        while i < stream.len() && (stream[i].is_ascii_digit() || stream[i] == b'-' || stream[i] == b'.') {
            i += 1;
        }
        if i > num_start {
            if let Ok(kern) = std::str::from_utf8(&stream[num_start..i]).unwrap_or("").parse::<f32>() {
                if kern < -120.0 && !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
        } else {
            i += 1;
        }
    }
    (out, i)
}

fn decode_pdf_hex(hex: &[u8], cmap: &HashMap<u32, String>) -> String {
    let clean: Vec<u8> = hex.iter().copied().filter(|b| b.is_ascii_hexdigit()).collect();
    if clean.len() >= 4 && clean.len().is_multiple_of(4) {
        let mut out = String::new();
        let mut mapped_any = false;
        for chunk in clean.as_chunks::<4>().0 {
            let s = std::str::from_utf8(chunk).unwrap_or("0000");
            if let Ok(code) = u32::from_str_radix(s, 16) {
                if let Some(m) = cmap.get(&code) {
                    out.push_str(m);
                    mapped_any = true;
                } else if let Some(ch) = char::from_u32(code) {
                    out.push(ch);
                }
            }
        }
        if mapped_any || !out.is_empty() {
            return out;
        }
    }
    let mut out = String::new();
    for chunk in clean.as_chunks::<2>().0 {
        let s = std::str::from_utf8(chunk).unwrap_or("20");
        if let Ok(code) = u8::from_str_radix(s, 16) {
            if let Some(m) = cmap.get(&(code as u32)) {
                out.push_str(m);
            } else {
                out.push(code as char);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn sentences(text: &str) -> Vec<String> {
        let d = ReaderDoc::from_text("t", text);
        let mut out = vec![String::new(); d.sentence_count()];
        d.tokens.iter().for_each(|t| out[t.sentence_id] += &format!("{} ", t.word));
        out.iter().map(|s| s.trim().to_string()).collect()
    }

    #[test]
    fn sentences_end_where_a_reader_would_stop() {
        for whole in [
            "Mr. Smith met Dr. Jones and Mrs. Lee.",
            "J. R. Smith lived at 12 St. James Street.",
            "\u{201c}Stop!\u{201d} he said.",
            "We left at 9 a.m. on Monday.",
            "And then\u{2026} nothing.",
            "See No. 5 and p. 12 for more.",
        ] {
            assert_eq!(sentences(whole), [whole]);
        }
        assert_eq!(sentences("It was I. He knew. \"Who?\" \"Me.\" No. Then he left."), ["It was I.", "He knew.", "\"Who?\"", "\"Me.\"", "No.", "Then he left."]);
    }

    #[test]
    fn chapters_are_headings_and_not_sentences() {
        for h in ["Chapter One", "CHAPTER 12", "Chapter IV: The Harbour", "Chapter Twenty Two", "Chapter One. The Lighthouse Keeper.", "Part 2 \u{2013} Cobalt ink", "Part First", "Prologue", "Epilogue: Home", "# Later", "### The end of it", "[TRAILER]", "Chapter the Last", "Book Three"] {
            assert!(is_chapter_heading(h), "{h}");
        }
        for s in ["Part of him wanted to leave.", "Part one of the plan was simple.", "Chapter after chapter went by.", "Chapter 3 was the hardest to write.", "Book a table for two.", "#hashtag", "Introduction of the new rule took a year.", ""] {
            assert!(!is_chapter_heading(s), "{s}");
        }
    }

    #[test]
    fn markdown_headings_become_chapters_and_are_not_read_with_their_mark() {
        let text = clean_markdown("By **Me**\n\n# Rain\n\nIt rained.\n\n## Sun\n\nIt shone.\n");
        let d = ReaderDoc::from_text("t", text.clone());
        assert_eq!(d.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["Opening", "Rain", "Sun"]);
        assert!(d.tokens.iter().all(|t| !t.word.contains('#')));
        assert_eq!(d.chapters.iter().map(|c| c.sentence_total).sum::<usize>(), d.sentence_count());
        // Takes of the same book from before are found again.
        assert_eq!(without_heading_marks(&text), "By Me\n\nRain\n\nIt rained.\n\nSun\n\nIt shone.\n");
    }

    /// Damaged or half-downloaded files must give an error or partial text, never a crash.
    #[test]
    fn broken_files_do_not_crash() {
        assert_eq!(extract_html("<p>one</p>two<").trim(), "one\ntwo".trim());
        extract_html("text <");
        extract_html("text <né");
        extract_html("<");
        let entry = ZipEntry { name: "a".into(), method: 0, comp_size: 10, local_header_offset: 0 };
        let mut data = vec![0u8; 34];
        data[..4].copy_from_slice(&0x0403_4B50u32.to_le_bytes());
        data[26..28].copy_from_slice(&500u16.to_le_bytes());
        assert!(zip_read_entry(&data, &entry).is_err());
    }

    #[test]
    fn web_pages_and_ebooks_read_as_they_look() {
        let html = "<html><head><title>x</title><script src='a.js'/></head><body><!-- a > b -->\n<p>It was the best\nof times,<br/>it was the worst</p>\
            <script src=\"b.js\"/><p>Caf&eacute; &amp; &#146;bar&#146; beau&shy;tiful</p><table><tr><td>one</td><td>two</td></tr></table>\
            <pre>a\nb</pre><style>p{}</style><script>if (a<b) x();</script>end</body>";
        let text = normalize_prose(&extract_html(html));
        assert_eq!(text, "It was the best of times,\nit was the worst\nCafé & ’bar’ beautiful\none  two\na\nb\nend");
        assert_eq!(epub_path("OEBPS/text", "../Text/ch%201.xhtml#top"), "OEBPS/Text/ch 1.xhtml");
        assert_eq!(epub_path("", "a%zz.html"), "a%zz.html");
    }

    #[test]
    fn rtf_of_word_reads_once() {
        let rtf = r"{\rtf1\ansi\uc1{\fonttbl{\f0 Arial;}}{\*\gen x{\b y}}don\u8217\'92t \u8212? well\_known{\header h} {\uc2 \u233\'c3\'a9t\'e9}\par a\cell b\row \u-10179?\u-8704? é\bin3 }}}!}";
        assert_eq!(normalize_prose(&extract_rtf(rtf)), "don’t — well-known été\na b\n😀 é!");
    }

    /// A zip with stored (not packed) files.
    fn stored_zip(files: &[(&str, &str)]) -> Vec<u8> {
        let (mut z, mut dir) = (Vec::new(), Vec::new());
        for (name, body) in files {
            let at = z.len() as u32;
            let tail = |v: &mut Vec<u8>| {
                v.extend([0u8; 4]); // crc, not looked at
                v.extend((body.len() as u32).to_le_bytes());
                v.extend((body.len() as u32).to_le_bytes());
                v.extend((name.len() as u16).to_le_bytes());
                v.extend([0u8; 2]);
            };
            z.extend(0x0403_4B50u32.to_le_bytes());
            z.extend([0u8; 10]);
            tail(&mut z);
            z.extend(name.as_bytes());
            z.extend(body.as_bytes());
            dir.extend(0x0201_4B50u32.to_le_bytes());
            dir.extend([0u8; 12]);
            tail(&mut dir);
            dir.extend([0u8; 10]);
            dir.extend(at.to_le_bytes());
            dir.extend(name.as_bytes());
        }
        let at = z.len() as u32;
        z.extend(&dir);
        z.extend(0x0605_4B50u32.to_le_bytes());
        z.extend([0u8; 6]);
        z.extend((files.len() as u16).to_le_bytes());
        z.extend((dir.len() as u32).to_le_bytes());
        z.extend(at.to_le_bytes());
        z.extend([0u8; 2]);
        z
    }

    #[test]
    fn office_documents_keep_their_signs_and_lose_their_footnotes() {
        let odt = stored_zip(&[(
            "content.xml",
            "<o><text:tracked-changes><text:p>deleted</text:p></text:tracked-changes><text:p>I don&apos;t<text:note><text:p>a note</text:p></text:note> know &amp; <text:span>care</text:span>.</text:p><text:p>End</text:p></o>",
        )]);
        assert_eq!(normalize_prose(&extract_odt(&odt).unwrap()), "I don't know & care.\nEnd");
        let docx = stored_zip(&[("word/document.xml", "<w:p><w:r><w:t>Tom &amp; Jerry &#8217;ere, well</w:t><w:noBreakHyphen/><w:t>known</w:t></w:r></w:p>")]);
        assert_eq!(normalize_prose(&extract_docx(&docx).unwrap()), "Tom & Jerry ’ere, well-known");
    }

    #[test]
    fn ebook_chapters_are_found_however_they_are_linked() {
        let epub = stored_zip(&[
            ("META-INF/container.xml", "<container><rootfiles><rootfile full-path=\"OEBPS/pkg/book.opf\"/></rootfiles></container>"),
            (
                "OEBPS/pkg/book.opf",
                "<opf:package><opf:manifest><opf:item id=\"a\" href=\"../Text/ch%201.xhtml\"/><opf:item id=\"b\" href=\"./two&amp;more.xhtml\"/></opf:manifest><opf:spine><opf:itemref idref=\"a\"/><opf:itemref idref=\"b\"/></opf:spine></opf:package>",
            ),
            ("OEBPS/Text/ch 1.xhtml", "<p>One</p>"),
            ("OEBPS/pkg/two&more.xhtml", "<p>Two</p>"),
        ]);
        assert_eq!(normalize_prose(&extract_epub(&epub).unwrap()), "One\nTwo\n");
    }

    #[test]
    fn lines_cut_at_a_fixed_width_are_joined_and_verse_is_not() {
        let words = "It was a bright cold day in April and the clocks were striking thirteen while the wind blew dust along the empty road to town ";
        let mut wrapped = String::from("CHAPTER ONE\n\n");
        let (mut line, mut paras) = (0, Vec::new());
        for p in 0..4 {
            let text = words.repeat(3 + p);
            for w in text.split_whitespace() {
                if line > 0 && line + 1 + w.len() > 70 {
                    wrapped.push('\n');
                    line = 0;
                } else if line > 0 {
                    wrapped.push(' ');
                    line += 1;
                }
                wrapped.push_str(w);
                line += w.len();
            }
            wrapped.push_str("\n\n");
            line = 0;
            paras.push(text.trim().to_string());
        }
        assert_eq!(normalize_prose(&unwrap_lines(&wrapped.replace('\n', "\r\n"))), format!("CHAPTER ONE\n{}\n", paras.join("\n")));
        let verse = "Whose woods these are, he seemed to know,\nhis house is there\nand he will never see me stopping in this place\nto watch\nthe woods fill up with snow and wind\nand ice\n".repeat(5);
        assert_eq!(unwrap_lines(&verse), verse);
        let normal = "One long paragraph that goes on and on until it is far wider than any screen could be, because nobody cuts lines any more these days.\n\nAnother one.\n".repeat(4);
        assert_eq!(unwrap_lines(&normal), normal);
    }

    #[test]
    fn older_windows_text_keeps_its_quotes_and_dashes() {
        assert_eq!(decode_bytes_text(b"\x93Go\x94 \x97 she\x92s caf\xe9"), "“Go” — she’s café");
        assert!(extract_rtf("{\\rtf1 \\'93Go\\'94}").contains("“Go”"));
    }

    #[test]
    fn follow_passes_a_lone_dash_and_accents() {
        assert_eq!(normalize_word("Café,"), "cafe");
        let doc = ReaderDoc::from_text("T", "She left — so we sat in the café alone.");
        let mut vf = VoiceFollower::default();
        vf.jump_to(&doc, 1);
        // "so" is short, so only the very next word is tried: the dash must not be it.
        assert!(vf.ingest_speech(&doc, 1, false, "so"));
        assert_eq!(doc.tokens[vf.cursor].word, "so");
    }

    #[test]
    fn paginates_and_retakes_sentences() {
        let mut text = String::new();
        for i in 0..20 {
            text.push_str(&format!(
                "Sentence number {i} has several clear words for testing clean pagination across pages.\n\n"
            ));
        }
        let doc = ReaderDoc::from_text("Test", text);
        assert!(doc.page_count() >= 2);
        let mut vf = VoiceFollower::default();
        vf.jump_to(&doc, 30);
        let sid = doc.tokens[vf.cursor].sentence_id;
        vf.retake_sentence(&doc);
        assert_eq!(doc.tokens[vf.cursor].sentence_id, sid);
        assert_eq!(vf.cursor, doc.sentence_start(sid).unwrap());
    }

    #[test]
    fn follow_and_sentence_lists_pass_over_skipped_words() {
        let text = "Chapter One\nHe climbed the stairs\nTHE KEEPER\n41\nand lit the lamp.\nChapter One\nThe sea was calm.";
        let mut doc = ReaderDoc::from_text("Book", text);
        assert_eq!(doc.chapters.len(), 2);
        // Skip the running header "THE KEEPER", the page number and the repeated chapter title.
        let skip: Vec<bool> = doc
            .tokens
            .iter()
            .enumerate()
            .map(|(i, t)| ["THE", "KEEPER", "41"].contains(&t.word.as_str()) || (13..=14).contains(&i))
            .collect();
        assert!(doc.apply_skip(&skip));
        assert_eq!(doc.chapters.len(), 1, "a skipped heading joins the chapter before it");
        let sents = doc.page_sentences(0);
        assert!(sents.iter().all(|&(_, w)| !doc.tokens[w].skip));
        let mut vf = VoiceFollower::default();
        vf.jump_to(&doc, 5); // "stairs"
        assert!(vf.ingest_speech(&doc, 1, false, "and"));
        assert_eq!(doc.tokens[vf.cursor].word, "and");
        assert!(vf.ingest_speech(&doc, 1, false, "and lit the lamp"));
        assert_eq!(doc.tokens[vf.cursor].word, "lamp.");
        // Saying a skipped word does not move the cursor onto it.
        vf.jump_to(&doc, 5);
        assert!(!vf.ingest_speech(&doc, 2, true, "keeper"));
    }

    #[test]
    fn spoken_words_advance_cursor_sequentially_and_ignore_offscript_chatter() {
        let doc = ReaderDoc::from_text("Sample", DEFAULT_SAMPLE_TEXT);
        let mut vf = VoiceFollower::default();

        // Off-script chatter should not move cursor
        assert!(!vf.ingest_speech(&doc, 1, true, "testing microphone banana helicopter"));
        assert_eq!(vf.cursor, 0);

        // Speaking the opening words advances word-by-word
        assert!(vf.ingest_speech(&doc, 2, false, "rain tapped"));
        assert_eq!(doc.tokens[vf.cursor].norm, "tapped");
        assert!(vf.ingest_speech(&doc, 2, true, "rain tapped a steady rhythm"));
        assert_eq!(doc.tokens[vf.cursor].norm, "rhythm");
    }

    #[test]
    fn phrase_relock_recovers_when_reader_skips_ahead() {
        let doc = ReaderDoc::from_text("Sample", DEFAULT_SAMPLE_TEXT);
        let mut vf = VoiceFollower::default();
        assert!(vf.ingest_speech(&doc, 5, true, "nobody enters after midnight"));
        assert_eq!(doc.tokens[vf.cursor].norm, "midnight");
    }

    #[test]
    fn page_turns_automatically_when_final_word_of_page_is_spoken() {
        let mut text = String::new();
        for i in 0..25 {
            text.push_str(&format!("Paragraph {i} contains enough words to split cleanly across multiple pages. "));
            if i % 4 == 3 {
                text.push_str("\n\n");
            }
        }
        let doc = ReaderDoc::from_text("Multi", text);
        assert!(doc.page_count() >= 2);
        let page0_end = doc.pages[0].end - 1;
        let mut vf = VoiceFollower::default();
        vf.jump_to(&doc, page0_end - 1);
        let final_word = doc.tokens[page0_end].word.clone();
        assert!(vf.ingest_speech(&doc, 10, true, &final_word));
        assert_eq!(vf.current_page, 1);
        assert_eq!(vf.cursor, doc.pages[1].start);
    }

    #[test]
    fn extracts_deflated_docx_and_subtitles() {
        let xml = br#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello audiobook world.</w:t></w:r></w:p><w:p><w:r><w:t>Second paragraph.</w:t></w:r></w:p></w:body></w:document>"#;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(xml).unwrap();
        let comp = enc.finish().unwrap();

        let name = b"word/document.xml";
        let mut zip = Vec::new();
        zip.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&8u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(xml.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(&comp);

        let cd_off = zip.len() as u32;
        zip.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&8u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(xml.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(name);
        let cd_size = (zip.len() as u32) - cd_off;

        zip.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_off.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());

        let extracted = extract_docx(&zip).unwrap();
        assert!(extracted.contains("Hello audiobook world."));
        assert!(extracted.contains("Second paragraph."));

        let srt = "1\n00:00:01,000 --> 00:00:03,000\n<i>Line one</i>\n\n2\n00:00:04,000 --> 00:00:06,000\nLine two\n";
        let sub = extract_subtitles(srt);
        assert!(sub.contains("Line one"));
        assert!(!sub.contains("-->"));
    }

    #[test]
    fn detects_chapters_and_sentence_spans() {
        let multi = ReaderDoc::from_text(
            "Book",
            "Chapter 1: Dawn\n\nFirst sentence here. Second sentence!\n\nChapter 2: Dusk\n\nThird sentence ends.",
        );
        assert_eq!(multi.chapters.len(), 2);
        assert_eq!(multi.chapters[0].title, "Chapter 1: Dawn");
        assert_eq!(multi.chapters[1].title, "Chapter 2: Dusk");
        assert_eq!(multi.sentence_count(), 5);
        assert_eq!(multi.sentence_first_word(0), Some(0));

        let single = ReaderDoc::from_text("Short", "Just one paragraph without headings.");
        assert_eq!(single.chapters.len(), 1);
        assert_eq!(single.chapters[0].title, "Short");
    }

    #[test]
    fn chapter_sentence_index_and_lookup_match_a_scan() {
        let text = "Chapter One\nA first. A second.\nChapter Two\nThird one here. Fourth! Fifth?";
        let doc = ReaderDoc::from_text("T", text);
        assert_eq!(doc.chapters.len(), 2);
        for (ci, ch) in doc.chapters.iter().enumerate() {
            let mut sids: Vec<usize> = doc.tokens[ch.start_word..ch.end_word].iter().map(|t| t.sentence_id).collect();
            sids.dedup();
            assert_eq!(ch.sentence_total, sids.len());
            assert_eq!(ch.first_sentence, sids[0]);
            for sid in sids {
                assert_eq!(doc.chapter_of_sentence(sid), Some(ci));
                assert_eq!(doc.sentence_start(sid), doc.tokens.iter().position(|t| t.sentence_id == sid));
            }
        }
        assert_eq!(doc.sentence_start(9999), None);
        assert_eq!(doc.chapter_of_sentence(9999), None);
        let ps = doc.page_sentences(0);
        assert_eq!(ps.len(), doc.sentence_count());
    }
}
