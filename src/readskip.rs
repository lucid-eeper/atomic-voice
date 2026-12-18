//! Read / Skip: which parts of a book page are read aloud. Book rules find running headers
//! and footers (text repeating at the top or bottom of many pages), page numbers, contents,
//! copyright and index pages, footnotes and figure/table captions. Body text is read; the
//! rest is skipped by default. The reader can flip any block, or a whole kind, per book.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::pdf::{NormRect, PdfLayout};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Kind {
    Body,
    Header,
    Footer,
    PageNumber,
    Contents,
    Copyright,
    Index,
    Footnote,
    Caption,
}

impl Kind {
    pub const ALL: [Kind; 9] =
        [Kind::Body, Kind::Header, Kind::Footer, Kind::PageNumber, Kind::Contents, Kind::Copyright, Kind::Index, Kind::Footnote, Kind::Caption];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Body => "BODY TEXT",
            Kind::Header => "HEADERS",
            Kind::Footer => "FOOTERS",
            Kind::PageNumber => "PAGE NUMBERS",
            Kind::Contents => "CONTENTS",
            Kind::Copyright => "COPYRIGHT PAGE",
            Kind::Index => "INDEX",
            Kind::Footnote => "FOOTNOTES",
            Kind::Caption => "CAPTIONS",
        }
    }

    /// Read by default?
    pub fn read_by_default(self) -> bool {
        self == Kind::Body
    }
}

/// A run of lines on one page with one kind.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub page: u32,
    /// Index among the blocks of its page (stable while the PDF does not change).
    pub index: u32,
    pub kind: Kind,
    /// Words `first..end` of `PdfLayout::words`.
    pub first: usize,
    pub end: usize,
    pub rect: NormRect,
}

/// The reader's choices for one book.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BookRules {
    /// Kinds read or skipped against their default.
    #[serde(default)]
    pub kinds: BTreeMap<Kind, bool>,
    /// Single blocks flipped against their kind: (page, index).
    #[serde(default)]
    pub flips: BTreeSet<(u32, u32)>,
}

impl BookRules {
    pub fn kind_read(&self, k: Kind) -> bool {
        self.kinds.get(&k).copied().unwrap_or(k.read_by_default())
    }

    pub fn block_read(&self, b: &Block) -> bool {
        self.kind_read(b.kind) ^ self.flips.contains(&(b.page, b.index))
    }

    fn path_in(dir: &Path, book: &str) -> PathBuf {
        dir.join("books").join(format!("{:016x}.json", crate::takebook::hash_text(book)))
    }

    pub fn load(dir: &Path, book: &str) -> Self {
        std::fs::read_to_string(Self::path_in(dir, book)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path, book: &str) -> std::io::Result<()> {
        let p = Self::path_in(dir, book);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, p)
    }
}

struct LineInfo {
    first: usize,
    end: usize,
    rect: NormRect,
    text: String,
}

fn union(a: NormRect, b: NormRect) -> NormRect {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Lines of one page from its words (which are in reading order).
fn page_lines(layout: &PdfLayout, first: usize, end: usize) -> Vec<LineInfo> {
    let mut out: Vec<LineInfo> = Vec::new();
    for i in first..end {
        let w = &layout.words[i];
        let mid = (w.rect[1] + w.rect[3]) * 0.5;
        match out.last_mut() {
            Some(l) if mid > l.rect[1] && mid < l.rect[3] && w.rect[0] >= l.rect[0] - 0.01 => {
                l.end = i + 1;
                l.rect = union(l.rect, w.rect);
                l.text.push(' ');
                l.text.push_str(&w.text);
            }
            _ => out.push(LineInfo { first: i, end: i + 1, rect: w.rect, text: w.text.clone() }),
        }
    }
    out
}

/// Digits replaced, letters lowercased: "Chapter 3 · 41" and "Chapter 3 · 42" match.
fn shape_key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c.is_ascii_digit() { '#' } else { c.to_ascii_lowercase() })
        .collect()
}

fn is_page_number(s: &str) -> bool {
    let t = s.trim().trim_matches(|c: char| c == '-' || c == '–' || c == '—' || c.is_whitespace());
    let t = t.strip_prefix("Page ").or_else(|| t.strip_prefix("page ")).unwrap_or(t).trim();
    !t.is_empty()
        && t.len() <= 6
        && (t.chars().all(|c| c.is_ascii_digit()) || t.chars().all(|c| "ivxlcdmIVXLCDM".contains(c)))
}

fn ends_with_number(s: &str) -> bool {
    s.trim_end().rsplit(|c: char| c.is_whitespace() || c == '.').next().is_some_and(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
}

/// Edge zone sizes, as page fractions.
const TOP: f32 = 0.09;
const BOTTOM: f32 = 0.91;

pub fn classify(layout: &PdfLayout, page_first_word: &[usize]) -> Vec<Block> {
    let pages = layout.page_sizes.len();
    if pages == 0 || page_first_word.len() != pages + 1 {
        return Vec::new();
    }
    let lines: Vec<Vec<LineInfo>> = (0..pages).map(|p| page_lines(layout, page_first_word[p], page_first_word[p + 1])).collect();

    // Text that repeats at the same edge of several pages is a running header or footer.
    let mut top_count: HashMap<String, usize> = HashMap::new();
    let mut bottom_count: HashMap<String, usize> = HashMap::new();
    for pl in &lines {
        let mut seen_t = BTreeSet::new();
        let mut seen_b = BTreeSet::new();
        for l in pl {
            let k = shape_key(&l.text);
            if l.rect[3] <= TOP && seen_t.insert(k.clone()) {
                *top_count.entry(k).or_default() += 1;
            } else if l.rect[1] >= BOTTOM && seen_b.insert(k.clone()) {
                *bottom_count.entry(k).or_default() += 1;
            }
        }
    }
    let repeat_min = 3.max(pages / 6).min(pages.max(2));

    // Typical body line height, for footnotes (set smaller).
    let mut heights: Vec<f32> = lines.iter().flatten().map(|l| l.rect[3] - l.rect[1]).filter(|h| *h > 0.0).collect();
    heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let body_h = heights.get(heights.len() / 2).copied().unwrap_or(0.015);

    let mut blocks = Vec::new();
    let mut in_index = false;
    for (pi, pl) in lines.iter().enumerate() {
        let page_text: String = pl.iter().map(|l| l.text.to_ascii_lowercase()).collect::<Vec<_>>().join(" ");
        let first_heading = pl.iter().find(|l| l.rect[3] > TOP).map(|l| l.text.trim().to_ascii_lowercase()).unwrap_or_default();
        let numbered = pl.iter().filter(|l| ends_with_number(&l.text)).count();
        let early = pi * 10 < pages.max(10) * 2;
        let late = pi * 10 >= pages * 6;
        let page_kind = if early && (first_heading == "contents" || first_heading == "table of contents" || (pl.len() >= 6 && numbered * 2 >= pl.len() && first_heading.contains("content"))) {
            Some(Kind::Contents)
        } else if early && (page_text.contains("all rights reserved") || page_text.contains("isbn") || page_text.contains('©')) {
            Some(Kind::Copyright)
        } else if late && (first_heading == "index" || (in_index && pl.len() >= 6 && numbered * 2 >= pl.len())) {
            in_index = true;
            Some(Kind::Index)
        } else {
            in_index = false;
            None
        };
        let mut footnote_started = false;
        let mut idx = 0u32;
        let mut cur: Option<Block> = None;
        let mut prev_bottom = 0.0f32;
        for l in pl {
            let k = shape_key(&l.text);
            let h = l.rect[3] - l.rect[1];
            let kind = if let Some(k) = page_kind {
                k
            } else if (l.rect[3] <= TOP || l.rect[1] >= BOTTOM) && is_page_number(&l.text) {
                Kind::PageNumber
            } else if l.rect[3] <= TOP && top_count.get(&k).copied().unwrap_or(0) >= repeat_min {
                Kind::Header
            } else if l.rect[1] >= BOTTOM && bottom_count.get(&k).copied().unwrap_or(0) >= repeat_min {
                Kind::Footer
            } else if footnote_started
                || (l.rect[1] > 0.7 && h < body_h * 0.85 && l.text.trim_start().starts_with(|c: char| c.is_ascii_digit() || "*†‡§".contains(c)))
            {
                footnote_started = true;
                Kind::Footnote
            } else if {
                let t = l.text.trim_start();
                ["Figure ", "Fig. ", "Table ", "Plate ", "Map ", "Chart "].iter().any(|p| t.starts_with(p))
                    && t.split_whitespace().nth(1).is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
            } {
                Kind::Caption
            } else {
                Kind::Body
            };
            // Lines join the block above when the kind matches and the gap is small.
            let joins = cur.as_ref().is_some_and(|b| b.kind == kind && l.rect[1] - prev_bottom < body_h * 1.2);
            if joins {
                let b = cur.as_mut().expect("block");
                b.end = l.end;
                b.rect = union(b.rect, l.rect);
            } else {
                if let Some(b) = cur.take() {
                    blocks.push(b);
                }
                cur = Some(Block { page: pi as u32, index: idx, kind, first: l.first, end: l.end, rect: l.rect });
                idx += 1;
            }
            prev_bottom = l.rect[3];
        }
        if let Some(b) = cur.take() {
            blocks.push(b);
        }
    }
    blocks
}

/// The block holding word `w` (blocks are in word order).
pub fn block_of_word(blocks: &[Block], w: usize) -> Option<usize> {
    let i = blocks.partition_point(|b| b.end <= w);
    blocks.get(i).filter(|b| b.first <= w).map(|_| i)
}

/// How many blocks of each kind the book has.
pub fn kind_counts(blocks: &[Block]) -> BTreeMap<Kind, usize> {
    let mut m = BTreeMap::new();
    for b in blocks {
        *m.entry(b.kind).or_insert(0) += 1;
    }
    m
}

impl BookRules {
    /// Flip one block against its kind.
    pub fn flip(&mut self, b: &Block) {
        if !self.flips.remove(&(b.page, b.index)) {
            self.flips.insert((b.page, b.index));
        }
    }

    /// Read or skip every block of a kind ("everything like this"); single flips of that kind
    /// are cleared so the choice covers them all.
    pub fn set_kind(&mut self, k: Kind, read: bool, blocks: &[Block]) {
        if read == k.read_by_default() {
            self.kinds.remove(&k);
        } else {
            self.kinds.insert(k, read);
        }
        for b in blocks.iter().filter(|b| b.kind == k) {
            self.flips.remove(&(b.page, b.index));
        }
    }
}

/// Per-word "skip" from blocks and the reader's choices.
pub fn word_skip(n_words: usize, blocks: &[Block], rules: &BookRules) -> Vec<bool> {
    let mut skip = vec![false; n_words];
    for b in blocks {
        if !rules.block_read(b) {
            for s in skip.iter_mut().take(b.end.min(n_words)).skip(b.first) {
                *s = true;
            }
        }
    }
    skip
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::PdfWord;

    fn line(words: &mut Vec<PdfWord>, page: u32, text: &str, top: f32, h: f32) {
        let mut x = 0.1;
        for t in text.split_whitespace() {
            words.push(PdfWord { text: t.into(), page, rect: [x, top, x + 0.05, top + h], rect2: None });
            x += 0.06;
        }
    }

    #[test]
    fn finds_headers_page_numbers_footnotes_and_captions() {
        let mut words = Vec::new();
        let pages = 6u32;
        for p in 0..pages {
            line(&mut words, p, "THE LIGHTHOUSE KEEPER", 0.04, 0.015);
            line(&mut words, p, "He climbed the stairs again.", 0.20, 0.02);
            line(&mut words, p, "The lamp was lit.", 0.23, 0.02);
            if p == 2 {
                line(&mut words, p, "Figure 3 The lamp room.", 0.5, 0.02);
                line(&mut words, p, "1 A note about lamps.", 0.85, 0.014);
            }
            line(&mut words, p, &format!("{}", p + 10), 0.95, 0.015);
        }
        let mut first = vec![0usize; pages as usize + 1];
        for p in 0..=pages as usize {
            first[p] = words.iter().position(|w| w.page as usize >= p).unwrap_or(words.len());
        }
        let layout = PdfLayout { page_sizes: vec![(600.0, 800.0); pages as usize], words, ..Default::default() };
        let blocks = classify(&layout, &first);
        let kinds_p2: Vec<Kind> = blocks.iter().filter(|b| b.page == 2).map(|b| b.kind).collect();
        assert_eq!(kinds_p2, vec![Kind::Header, Kind::Body, Kind::Caption, Kind::Footnote, Kind::PageNumber]);
        let rules = BookRules::default();
        let skip = word_skip(layout.words.len(), &blocks, &rules);
        let read: Vec<&str> = layout.words.iter().zip(&skip).filter(|(_, s)| !**s).map(|(w, _)| w.text.as_str()).take(9).collect();
        assert_eq!(read, ["He", "climbed", "the", "stairs", "again.", "The", "lamp", "was", "lit."]);
        // Read footnotes, and flip one header back on.
        let mut rules = BookRules::default();
        rules.kinds.insert(Kind::Footnote, true);
        let hdr = blocks.iter().find(|b| b.kind == Kind::Header && b.page == 0).unwrap();
        rules.flips.insert((hdr.page, hdr.index));
        let skip = word_skip(layout.words.len(), &blocks, &rules);
        assert!(!skip[hdr.first]);
        let fnote = blocks.iter().find(|b| b.kind == Kind::Footnote).unwrap();
        assert!(!skip[fnote.first]);
        // "Skip everything like this" clears the single flip; looking up blocks by word works.
        rules.set_kind(Kind::Header, false, &blocks);
        assert!(rules.flips.is_empty() && rules.kinds.get(&Kind::Header).is_none());
        assert_eq!(block_of_word(&blocks, hdr.first), blocks.iter().position(|b| b == hdr));
        assert_eq!(kind_counts(&blocks).get(&Kind::Header), Some(&6));
    }

    #[test]
    fn contents_and_copyright_pages() {
        let mut words = Vec::new();
        line(&mut words, 0, "Copyright © 2026 Someone. All rights reserved.", 0.5, 0.02);
        line(&mut words, 1, "Contents", 0.15, 0.03);
        for (i, t) in ["One 1", "Two 9", "Three 17", "Four 30", "Five 41", "Six 50"].iter().enumerate() {
            line(&mut words, 1, t, 0.25 + i as f32 * 0.04, 0.02);
        }
        for p in 2..10 {
            line(&mut words, p, "Story text goes here.", 0.3, 0.02);
        }
        let n = 10usize;
        let first: Vec<usize> = (0..=n).map(|p| words.iter().position(|w| w.page as usize >= p).unwrap_or(words.len())).collect();
        let layout = PdfLayout { page_sizes: vec![(600.0, 800.0); n], words, ..Default::default() };
        let blocks = classify(&layout, &first);
        assert!(blocks.iter().filter(|b| b.page == 0).all(|b| b.kind == Kind::Copyright));
        assert!(blocks.iter().filter(|b| b.page == 1).all(|b| b.kind == Kind::Contents));
        assert!(blocks.iter().filter(|b| b.page >= 2).all(|b| b.kind == Kind::Body));
    }
}
