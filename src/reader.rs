//! Universal document loader, clean page pagination, and voice-synchronized
//! cadence follower for audiobooks, scripts, lyrics, and narration.

use crossbeam_channel::{bounded, Receiver};
use flate2::read::{DeflateDecoder, ZlibDecoder};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const DEFAULT_SAMPLE_TITLE: &str = "Narration Check — Sample Passage";
pub const DEFAULT_SAMPLE_TEXT: &str = "\
Welcome to Atomic Voice Studio. Drop any book, script, EPUB, DOCX, PDF, or text file anywhere on this window, or click OPEN to load your manuscript.

As you speak into your microphone, the reader tracks your vocal cadence and highlights each word and sentence in real time without shifting the page layout. If you pause for a breath or a beat, the highlight waits patiently for your voice.

Need a clean retake? Click any word on the page to jump right back to that spot, or press the R key to rewind to the start of the current sentence.

When you finish a take, Atomic Voice checks your RMS loudness, true peak ceiling, and noise floor against ACX audiobook standards automatically. You can also export a one-click ACX master directly from the Studio panel.

Take a steady breath, keep a consistent distance from your mic, and read at your natural pace. Every page turn happens automatically as you reach the final word.";

#[derive(Clone, Debug)]
pub struct WordToken {
    pub word: String,
    pub para_end: bool,
    pub sentence_id: usize,
    pub page_idx: usize,
    pub weight: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct PageSpan {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct ReaderDoc {
    pub title: String,
    pub raw_text: String,
    pub tokens: Vec<WordToken>,
    pub pages: Vec<PageSpan>,
    pub avg_weight: f32,
}

impl ReaderDoc {
    pub fn from_text(title: impl Into<String>, text: impl Into<String>) -> Self {
        let title = title.into();
        let raw_text = text.into().replace("\r\n", "\n").replace('\r', "\n");
        let mut tokens = Vec::new();
        let mut sentence_id = 0usize;

        let paragraphs: Vec<&str> = raw_text
            .split('\n')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .collect();

        for para in paragraphs {
            let words: Vec<&str> = para.split_whitespace().collect();
            for (idx, w) in words.iter().enumerate() {
                let para_end = idx + 1 == words.len();
                let syl = estimate_syllables(w);
                let punct_pause = punctuation_pause(w);
                let weight = 0.45 + 0.55 * (syl as f32) + punct_pause + if para_end { 1.15 } else { 0.0 };
                tokens.push(WordToken {
                    word: (*w).to_string(),
                    para_end,
                    sentence_id,
                    page_idx: 0,
                    weight,
                });
                if ends_sentence(w) || para_end {
                    sentence_id += 1;
                }
            }
        }

        let avg_weight = if tokens.is_empty() {
            1.2
        } else {
            tokens.iter().map(|t| t.weight).sum::<f32>() / tokens.len() as f32
        };

        let mut pages = Vec::new();
        if !tokens.is_empty() {
            let mut start = 0usize;
            for i in 0..tokens.len() {
                let count = i - start + 1;
                let t = &tokens[i];
                let should_break = (t.para_end && count >= 85)
                    || (ends_sentence(&t.word) && count >= 125)
                    || count >= 150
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

        ReaderDoc {
            title,
            raw_text,
            tokens,
            pages,
            avg_weight: avg_weight.max(0.5),
        }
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
        self.tokens.iter().position(|t| t.sentence_id == sentence_id)
    }
}

fn estimate_syllables(word: &str) -> usize {
    let clean: String = word
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if clean.is_empty() {
        return 1;
    }
    let bytes = clean.as_bytes();
    let is_vowel = |b: u8| matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'y');
    let mut groups = 0usize;
    let mut prev_v = false;
    for &b in bytes {
        let v = is_vowel(b);
        if v && !prev_v {
            groups += 1;
        }
        prev_v = v;
    }
    if bytes.len() > 2 && bytes.ends_with(b"e") && !bytes.ends_with(b"le") && groups > 1 {
        groups -= 1;
    }
    groups.clamp(1, 7)
}

fn punctuation_pause(word: &str) -> f32 {
    let trimmed = word.trim_end_matches(|c: char| matches!(c, '"' | '\'' | ')' | ']' | '”' | '’'));
    if trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') || trimmed.ends_with('…') {
        1.05
    } else if trimmed.ends_with(',') || trimmed.ends_with(';') || trimmed.ends_with(':') {
        0.50
    } else if trimmed.ends_with('—') || trimmed.ends_with("--") {
        0.40
    } else {
        0.0
    }
}

fn ends_sentence(word: &str) -> bool {
    let trimmed = word.trim_end_matches(|c: char| matches!(c, '"' | '\'' | ')' | ']' | '”' | '’'));
    trimmed.ends_with('.') || trimmed.ends_with('!') || trimmed.ends_with('?') || trimmed.ends_with('…')
}

// ---------------------------------------------------------------------------
// Voice-Synchronized Cadence Follower
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct VoiceFollower {
    pub cursor: usize,
    pub current_page: usize,
    pub word_frac: f32,
    pub speaking: bool,
    speech_hold: f32,
    fast_env: f32,
    slow_env: f32,
    onset_cooldown: f32,
    clock_s: f32,
    onset_times: [f32; 12],
    onset_count: usize,
    onset_head: usize,
    pub tempo_mult: f32,
}

impl Default for VoiceFollower {
    fn default() -> Self {
        VoiceFollower {
            cursor: 0,
            current_page: 0,
            word_frac: 0.0,
            speaking: false,
            speech_hold: 0.0,
            fast_env: -90.0,
            slow_env: -90.0,
            onset_cooldown: 0.0,
            clock_s: 0.0,
            onset_times: [0.0; 12],
            onset_count: 0,
            onset_head: 0,
            tempo_mult: 1.0,
        }
    }
}

impl VoiceFollower {
    pub fn clamp_to_doc(&mut self, doc: &ReaderDoc) {
        if doc.tokens.is_empty() {
            self.cursor = 0;
            self.current_page = 0;
            self.word_frac = 0.0;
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
            self.word_frac = 0.0;
            return;
        }
        self.cursor = word_idx.min(doc.tokens.len() - 1);
        self.current_page = doc.tokens[self.cursor].page_idx;
        self.word_frac = 0.0;
    }

    pub fn set_page(&mut self, doc: &ReaderDoc, page: usize) {
        if doc.pages.is_empty() {
            self.current_page = 0;
            self.cursor = 0;
            self.word_frac = 0.0;
            return;
        }
        let p = page.min(doc.pages.len() - 1);
        self.current_page = p;
        self.cursor = doc.pages[p].start;
        self.word_frac = 0.0;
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

    pub fn step_sentence(&mut self, doc: &ReaderDoc, delta: isize) {
        if doc.tokens.is_empty() {
            return;
        }
        self.clamp_to_doc(doc);
        let cur_sid = doc.tokens[self.cursor].sentence_id as isize;
        let max_sid = doc.tokens.last().map_or(0, |t| t.sentence_id) as isize;
        let target_sid = (cur_sid + delta).clamp(0, max_sid) as usize;
        if let Some(idx) = doc.sentence_start(target_sid) {
            self.jump_to(doc, idx);
        }
    }

    pub fn step(
        &mut self,
        doc: &ReaderDoc,
        dt: f32,
        voice_db: f32,
        speech_formant_db: f32,
        wpm: f32,
        follow: bool,
    ) {
        if doc.tokens.is_empty() || dt <= 0.0 {
            self.speaking = false;
            return;
        }
        self.clamp_to_doc(doc);
        self.clock_s += dt;
        self.onset_cooldown = (self.onset_cooldown - dt).max(0.0);

        // Smooth syllable-onset tracking in speech formant band (300 Hz .. 3.5 kHz)
        let a_fast = 1.0 - (-dt / 0.035).exp();
        let a_slow = 1.0 - (-dt / 0.180).exp();
        self.fast_env += (speech_formant_db - self.fast_env) * a_fast;
        self.slow_env += (speech_formant_db - self.slow_env) * a_slow;

        let active_now = voice_db > -47.0 && speech_formant_db > -53.0;
        if active_now {
            self.speech_hold = 0.22;
        } else {
            self.speech_hold = (self.speech_hold - dt).max(0.0);
        }
        self.speaking = self.speech_hold > 0.0;

        if active_now && (self.fast_env - self.slow_env) > 2.6 && self.onset_cooldown <= 0.0 {
            self.onset_cooldown = 0.11;
            self.onset_times[self.onset_head] = self.clock_s;
            self.onset_head = (self.onset_head + 1) % self.onset_times.len();
            self.onset_count = (self.onset_count + 1).min(self.onset_times.len());

            if self.onset_count >= 4 {
                let mut newest = self.clock_s;
                let mut oldest = self.clock_s;
                for i in 0..self.onset_count {
                    let idx = (self.onset_head + self.onset_times.len() - 1 - i) % self.onset_times.len();
                    let t = self.onset_times[idx];
                    newest = newest.max(t);
                    oldest = oldest.min(t);
                }
                let span = (newest - oldest).max(0.35);
                let syl_per_sec = (self.onset_count as f32 - 1.0) / span;
                let target_syl_per_sec = (wpm / 60.0) * 1.45;
                let ratio = (syl_per_sec / target_syl_per_sec.max(1.0)).clamp(0.78, 1.32);
                self.tempo_mult += (ratio - self.tempo_mult) * 0.25;
            }
        }

        if !follow || !self.speaking {
            return;
        }

        let token = &doc.tokens[self.cursor];
        let words_per_sec = (wpm.clamp(60.0, 320.0) * self.tempo_mult) / 60.0;
        let rel_speed = (doc.avg_weight / token.weight.max(0.45)).clamp(0.42, 1.75);
        self.word_frac += dt * words_per_sec * rel_speed;

        while self.word_frac >= 1.0 {
            self.word_frac -= 1.0;
            if self.cursor + 1 < doc.tokens.len() {
                self.cursor += 1;
                self.current_page = doc.tokens[self.cursor].page_idx;
            } else {
                self.word_frac = 0.99;
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Native File Dialog (Windows comdlg32)
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn spawn_open_dialog() -> Receiver<Option<PathBuf>> {
    let (tx, rx) = bounded(1);
    std::thread::Builder::new()
        .name("voice-file-picker".into())
        .spawn(move || {
            let res = open_file_dialog_win32();
            let _ = tx.send(res);
        })
        .ok();
    rx
}

#[cfg(not(windows))]
pub fn spawn_open_dialog() -> Receiver<Option<PathBuf>> {
    let (tx, rx) = bounded(1);
    let _ = tx.send(None);
    rx
}

#[cfg(windows)]
fn open_file_dialog_win32() -> Option<PathBuf> {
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

    let filter: Vec<u16> = "Books & Scripts (*.txt;*.md;*.epub;*.docx;*.odt;*.pdf;*.rtf;*.html;*.srt;*.vtt)\0*.txt;*.md;*.markdown;*.epub;*.docx;*.odt;*.pdf;*.rtf;*.html;*.htm;*.xhtml;*.srt;*.vtt\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Open Book or Script for Studio Reader\0".encode_utf16().collect();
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

pub fn load_file(path: &Path) -> Result<(String, String), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let text = match ext.as_str() {
        "epub" => extract_epub(&bytes)?,
        "docx" => extract_docx(&bytes)?,
        "odt" => extract_odt(&bytes)?,
        "pdf" => extract_pdf(&bytes)?,
        "rtf" => extract_rtf(&decode_bytes_text(&bytes)),
        "html" | "htm" | "xhtml" => extract_html(&decode_bytes_text(&bytes)),
        "srt" | "vtt" => extract_subtitles(&decode_bytes_text(&bytes)),
        "md" | "markdown" => clean_markdown(&decode_bytes_text(&bytes)),
        _ => decode_bytes_text(&bytes),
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
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(body) {
        Ok(s) => s.to_string(),
        Err(_) => body.iter().map(|&b| b as char).collect(),
    }
}

fn normalize_prose(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;
    for raw_line in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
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

fn clean_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.replace("\r\n", "\n").lines() {
        let trimmed = line.trim();
        let stripped = trimmed.trim_start_matches('#').trim_start();
        let cleaned = stripped
            .replace("**", "")
            .replace("__", "")
            .replace('`', "");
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
    let mut skip_tag: Option<&'static [u8]> = None;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = bytes[i + 1..]
                .iter()
                .position(|&b| b == b'>')
                .map(|p| i + 1 + p)
                .unwrap_or(bytes.len() - 1);
            let raw_tag = &html[i + 1..end];
            let lower = raw_tag.trim().to_ascii_lowercase();
            if let Some(closing) = skip_tag {
                if lower.starts_with('/') && lower[1..].trim_start().as_bytes().starts_with(closing) {
                    skip_tag = None;
                }
            } else if lower.starts_with("script") {
                skip_tag = Some(b"script");
            } else if lower.starts_with("style") {
                skip_tag = Some(b"style");
            } else if lower.starts_with("head") && !lower.starts_with("header") {
                skip_tag = Some(b"head");
            } else {
                let tag_name = lower.trim_start_matches('/').split_whitespace().next().unwrap_or("");
                if matches!(
                    tag_name,
                    "p" | "div" | "br" | "li" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "section"
                ) && !out.ends_with('\n')
                {
                    out.push('\n');
                }
            }
            i = end + 1;
            continue;
        }
        let next_lt = bytes[i..].iter().position(|&b| b == b'<').map(|p| i + p).unwrap_or(bytes.len());
        if skip_tag.is_none() {
            let chunk = decode_html_entities(&html[i..next_lt]);
            out.push_str(&chunk);
        }
        i = next_lt;
    }
    out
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
        if let Some(semi) = rest.find(';') {
            if semi <= 12 {
                let ent = &rest[..semi];
                let decoded = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "rsquo" => Some('’'),
                    "lsquo" => Some('‘'),
                    "rdquo" => Some('”'),
                    "ldquo" => Some('“'),
                    "hellip" => Some('…'),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                    }
                    _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    rest = &rest[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
    }
    out.push_str(rest);
    out
}

fn extract_rtf(rtf: &str) -> String {
    let mut out = String::with_capacity(rtf.len() / 2);
    let bytes = rtf.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut skip_depth: Option<i32> = None;

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                if skip_depth == Some(depth) {
                    skip_depth = None;
                }
                depth = (depth - 1).max(0);
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                match bytes[i] {
                    b'\\' | b'{' | b'}' => {
                        if skip_depth.is_none() {
                            out.push(bytes[i] as char);
                        }
                        i += 1;
                    }
                    b'*' => {
                        if skip_depth.is_none() {
                            skip_depth = Some(depth);
                        }
                        i += 1;
                    }
                    b'\'' => {
                        if i + 2 < bytes.len() {
                            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                                if let Ok(v) = u8::from_str_radix(hex, 16) {
                                    if skip_depth.is_none() {
                                        out.push(v as char);
                                    }
                                }
                            }
                            i += 3;
                        } else {
                            i += 1;
                        }
                    }
                    b'~' => {
                        if skip_depth.is_none() {
                            out.push(' ');
                        }
                        i += 1;
                    }
                    b'\r' | b'\n' => {
                        if skip_depth.is_none() {
                            out.push('\n');
                        }
                        i += 1;
                    }
                    _ => {
                        let start = i;
                        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                            i += 1;
                        }
                        let word = &rtf[start..i];
                        let neg = i < bytes.len() && bytes[i] == b'-';
                        if neg {
                            i += 1;
                        }
                        let num_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        let num: Option<i32> = if i > num_start {
                            rtf[num_start..i].parse::<i32>().ok().map(|v| if neg { -v } else { v })
                        } else {
                            None
                        };
                        if i < bytes.len() && bytes[i] == b' ' {
                            i += 1;
                        }
                        if matches!(
                            word,
                            "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "object" | "header" | "footer"
                        ) && skip_depth.is_none()
                        {
                            skip_depth = Some(depth);
                        } else if skip_depth.is_none() {
                            match word {
                                "par" | "line" => out.push('\n'),
                                "tab" => out.push(' '),
                                "emdash" => out.push('—'),
                                "endash" => out.push('–'),
                                "lquote" => out.push('‘'),
                                "rquote" => out.push('’'),
                                "ldblquote" => out.push('“'),
                                "rdblquote" => out.push('”'),
                                "u" => {
                                    if let Some(code) = num {
                                        let u = if code < 0 { (code + 65536) as u32 } else { code as u32 };
                                        if let Some(ch) = char::from_u32(u) {
                                            out.push(ch);
                                        }
                                    }
                                    if i < bytes.len() && bytes[i] == b'?' {
                                        i += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b => {
                if skip_depth.is_none() {
                    out.push(b as char);
                }
                i += 1;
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
    let slice = &data[data_start..data_end];
    match entry.method {
        0 => Ok(slice.to_vec()),
        8 => {
            let mut dec = DeflateDecoder::new(slice);
            let mut out = Vec::new();
            dec.read_to_end(&mut out)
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
                let name = e.name();
                if name.as_ref() == b"w:t" {
                    in_text = true;
                }
            }
            Ok(Event::Empty(e)) => {
                let name = e.name();
                if name.as_ref() == b"w:tab" {
                    out.push(' ');
                } else if name.as_ref() == b"w:br" || name.as_ref() == b"w:cr" {
                    out.push('\n');
                }
            }
            Ok(Event::Text(e)) => {
                if in_text {
                    if let Ok(txt) = e.decode() {
                        out.push_str(&decode_html_entities(&txt));
                    }
                }
            }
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
    let mut in_para = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let n = e.name();
                if n.as_ref() == b"text:p" || n.as_ref() == b"text:h" {
                    in_para = true;
                }
            }
            Ok(Event::Empty(e)) => {
                let n = e.name();
                if n.as_ref() == b"text:s" || n.as_ref() == b"text:tab" {
                    out.push(' ');
                } else if n.as_ref() == b"text:line-break" {
                    out.push('\n');
                }
            }
            Ok(Event::Text(e)) => {
                if in_para {
                    if let Ok(txt) = e.decode() {
                        out.push_str(&decode_html_entities(&txt));
                    }
                }
            }
            Ok(Event::End(e)) => {
                let n = e.name();
                if n.as_ref() == b"text:p" || n.as_ref() == b"text:h" {
                    in_para = false;
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("ODT XML error: {e}")),
            _ => {}
        }
    }
    Ok(out)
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
                    Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.name().as_ref() == b"rootfile" => {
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
                        Ok(Event::Empty(e)) | Ok(Event::Start(e)) => match e.name().as_ref() {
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
                                    let full = if base_dir.is_empty() {
                                        h
                                    } else {
                                        format!("{base_dir}/{h}")
                                    };
                                    manifest.insert(i, full);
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
        for c in h.as_bytes().chunks_exact(4) {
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
                    let mut oct = (stream[i] - b'0') as u8;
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
    if clean.len() >= 4 && clean.len() % 4 == 0 {
        let mut out = String::new();
        let mut mapped_any = false;
        for chunk in clean.chunks_exact(4) {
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
    for chunk in clean.chunks_exact(2) {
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
    fn voice_follower_advances_only_while_speaking() {
        let doc = ReaderDoc::from_text("Sample", DEFAULT_SAMPLE_TEXT);
        let mut vf = VoiceFollower::default();
        for _ in 0..20 {
            vf.step(&doc, 0.033, -75.0, -75.0, 160.0, true);
        }
        assert_eq!(vf.cursor, 0);
        assert!(!vf.speaking);

        for _ in 0..40 {
            vf.step(&doc, 0.033, -20.0, -24.0, 180.0, true);
        }
        assert!(vf.speaking);
        assert!(vf.cursor > 0);
    }

    #[test]
    fn extracts_deflated_docx_and_subtitles() {
        let xml = br#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Hello audiobook world.</w:t></w:r></w:p><w:p><w:r><w:t>Second paragraph.</w:t></w:r></w:p></w:body></w:document>"#;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(xml).unwrap();
        let comp = enc.finish().unwrap();

        let name = b"word/document.xml";
        let mut zip = Vec::new();
        // Local file header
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
}
