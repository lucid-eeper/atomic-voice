//! How books were read in up to version 0.3.0, mistakes and all, kept as it was: the takes of a
//! book are found by its text (`reader::text_before`). Not used for anything else.

use super::{cp1252, decode_bytes_text, zip_entries, zip_read_entry};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::HashMap;

/// The text `load_file` gave for this file.
pub(super) fn text(bytes: &[u8], ext: &str) -> Option<String> {
    let text = match ext {
        "epub" => extract_epub(bytes).ok()?,
        "docx" => extract_docx(bytes).ok()?,
        "odt" => extract_odt(bytes).ok()?,
        "pdf" => super::extract_pdf(bytes).ok()?,
        "rtf" => extract_rtf(&decode_bytes_text(bytes)),
        "html" | "htm" | "xhtml" => extract_html(&decode_bytes_text(bytes)),
        "srt" | "vtt" => extract_subtitles(&decode_bytes_text(bytes)),
        "md" | "markdown" => clean_markdown(&decode_bytes_text(bytes)),
        _ => decode_bytes_text(bytes),
    };
    Some(normalize_prose(&text))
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
    let mut skip_tag: Option<&'static [u8]> = None;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            let end = bytes[i + 1..]
                .iter()
                .position(|&b| b == b'>')
                .map(|p| i + 1 + p)
                .unwrap_or(bytes.len());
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
                                        out.push(cp1252(v));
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
                                    let full = if base_dir.is_empty() { h } else { format!("{base_dir}/{h}") };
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
