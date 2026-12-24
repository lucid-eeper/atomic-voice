//! OCR for scanned PDF pages: PaddleOCR PP-OCRv5 (mobile detection + English recognition,
//! official ONNX exports, Apache-2.0), downloaded on demand and run in-process with tract.
//!
//! Detection gives a text probability map; connected regions become line boxes. Each line is
//! cropped, resized to 48 px high and read with CTC decoding; word boxes come from where each
//! word's characters fall along the line.

use anyhow::{anyhow, Context, Result};
use std::path::{Path, PathBuf};
use tract_onnx::pb;
use tract_onnx::prelude::*;

use crate::pdf::NormRect;

/// Detection input (fixed so the model is optimised once): portrait pages fit, others shrink.
const DET_W: usize = 736;
const DET_H: usize = 960;
/// Recognition input: 48 px high, lines up to this wide (longer ones are squeezed).
const REC_H: usize = 48;
const REC_W: usize = 960;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub rect: NormRect,
}

type Model = TypedRunnableModel<TypedModel>;

pub struct Ocr {
    det: Model,
    rec: Model,
    dict: Vec<String>,
}

/// An RGB page image (row-major, 3 bytes per pixel).
pub struct Rgb<'a> {
    pub w: usize,
    pub h: usize,
    pub px: &'a [u8],
}

/// tract 0.21 cannot parse dim names like "DynamicDimension.0": give the input a fixed shape
/// and drop the other symbolic shape hints.
fn load_fixed(path: &Path, shape: [usize; 4]) -> Result<Model> {
    let onnx = tract_onnx::onnx();
    let mut proto = onnx.proto_model_for_path(path).map_err(|e| anyhow!("{e}"))?;
    if let Some(g) = proto.graph.as_mut() {
        let fix = |vi: &mut pb::ValueInfoProto, concrete: Option<[usize; 4]>| {
            if let Some(pb::type_proto::Value::TensorType(t)) = vi.r#type.as_mut().and_then(|t| t.value.as_mut()) {
                if let Some(sh) = t.shape.as_mut() {
                    for (i, d) in sh.dim.iter_mut().enumerate() {
                        if let Some(pb::tensor_shape_proto::dimension::Value::DimParam(_)) = d.value {
                            d.value = concrete.and_then(|c| c.get(i).copied()).map(|v| pb::tensor_shape_proto::dimension::Value::DimValue(v as i64));
                        }
                    }
                }
            }
        };
        for vi in g.input.iter_mut() {
            fix(vi, Some(shape));
        }
        for vi in g.output.iter_mut() {
            fix(vi, None);
        }
        g.value_info.clear();
    }
    let model = onnx.model_for_proto_model(&proto).map_err(|e| anyhow!("{e}"))?;
    model.into_optimized().and_then(|m| m.into_runnable()).map_err(|e| anyhow!("{e}"))
}

/// The recognition alphabet from the model's `inference.yml` (`character_dict:` list).
pub fn parse_dict(yml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in yml.lines() {
        if line.trim_start().starts_with("character_dict:") {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        let t = line.trim_start();
        let Some(v) = t.strip_prefix("- ") else {
            if !t.is_empty() {
                break;
            }
            continue;
        };
        let v = v.trim_end();
        let v = if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
            v[1..v.len() - 1].replace("''", "'")
        } else if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v[1..v.len() - 1].replace("\\\"", "\"").replace("\\\\", "\\")
        } else {
            v.to_string()
        };
        out.push(v);
    }
    out
}

impl Ocr {
    pub fn load(det: &Path, rec: &Path, rec_yml: &Path) -> Result<Ocr> {
        let dict = parse_dict(&std::fs::read_to_string(rec_yml).context("reading the alphabet")?);
        if dict.is_empty() {
            return Err(anyhow!("the recognition model has no alphabet"));
        }
        Ok(Ocr {
            det: load_fixed(det, [1, 3, DET_H, DET_W]).context("loading text detection")?,
            rec: load_fixed(rec, [1, 3, REC_H, REC_W]).context("loading text recognition")?,
            dict,
        })
    }

    /// Read a page. Words come back in reading order with boxes as page fractions.
    pub fn read_page(&self, img: &Rgb) -> Result<Vec<OcrWord>> {
        let lines = self.detect(img)?;
        let mut words = Vec::new();
        for b in lines {
            for piece in split_long_line(img, b) {
                words.extend(self.recognize(img, piece)?);
            }
        }
        Ok(words)
    }

    /// Line boxes in image pixels (x0, y0, x1, y1), sorted top to bottom, left to right.
    fn detect(&self, img: &Rgb) -> Result<Vec<[f32; 4]>> {
        let scale = (DET_W as f32 / img.w as f32).min(DET_H as f32 / img.h as f32);
        let (sw, sh) = (((img.w as f32 * scale) as usize).max(1), ((img.h as f32 * scale) as usize).max(1));
        // BGR, ImageNet mean/std, white padding (looks like paper).
        let mean = [0.406f32, 0.456, 0.485];
        let std = [0.225f32, 0.224, 0.229];
        let mut x = tract_ndarray::Array4::<f32>::zeros((1, 3, DET_H, DET_W));
        for c in 0..3 {
            let pad = (1.0 - mean[c]) / std[c];
            x.slice_mut(tract_ndarray::s![0, c, .., ..]).fill(pad);
        }
        for y in 0..sh {
            let sy = ((y as f32 + 0.5) / scale) as usize;
            let row = sy.min(img.h - 1) * img.w;
            for xx in 0..sw {
                let sx = ((xx as f32 + 0.5) / scale) as usize;
                let p = (row + sx.min(img.w - 1)) * 3;
                let (r, g, b) = (img.px[p] as f32 / 255.0, img.px[p + 1] as f32 / 255.0, img.px[p + 2] as f32 / 255.0);
                x[[0, 0, y, xx]] = (b - mean[0]) / std[0];
                x[[0, 1, y, xx]] = (g - mean[1]) / std[1];
                x[[0, 2, y, xx]] = (r - mean[2]) / std[2];
            }
        }
        let out = self.det.run(tvec!(Tensor::from(x).into())).map_err(|e| anyhow!("{e}"))?;
        let prob = out[0].to_array_view::<f32>().map_err(|e| anyhow!("{e}"))?;
        let (h, w) = (prob.shape()[2], prob.shape()[3]);
        let map: Vec<f32> = prob.iter().copied().collect();
        let boxes = boxes_from_map(&map, w.min(sw), h.min(sh), w, 0.3, 0.6);
        let inv = 1.0 / scale;
        let mut px: Vec<[f32; 4]> = boxes
            .into_iter()
            .map(|b| [b[0] * inv, b[1] * inv, (b[2] * inv).min(img.w as f32), (b[3] * inv).min(img.h as f32)])
            .collect();
        sort_reading_order(&mut px);
        Ok(px)
    }

    fn recognize(&self, img: &Rgb, b: [f32; 4]) -> Result<Vec<OcrWord>> {
        let (x0, y0) = (b[0].max(0.0), b[1].max(0.0));
        let (bw, bh) = ((b[2] - x0).max(1.0), (b[3] - y0).max(1.0));
        let want_w = ((REC_H as f32 * bw / bh).ceil() as usize).clamp(8, REC_W);
        let mut x = tract_ndarray::Array4::<f32>::zeros((1, 3, REC_H, REC_W));
        for y in 0..REC_H {
            let sy = (y0 + (y as f32 + 0.5) * bh / REC_H as f32) as usize;
            let row = sy.min(img.h - 1) * img.w;
            for xx in 0..want_w {
                let sx = (x0 + (xx as f32 + 0.5) * bw / want_w as f32) as usize;
                let p = (row + sx.min(img.w - 1)) * 3;
                // BGR, scaled to -1..1
                x[[0, 0, y, xx]] = img.px[p + 2] as f32 / 127.5 - 1.0;
                x[[0, 1, y, xx]] = img.px[p + 1] as f32 / 127.5 - 1.0;
                x[[0, 2, y, xx]] = img.px[p] as f32 / 127.5 - 1.0;
            }
        }
        let out = self.rec.run(tvec!(Tensor::from(x).into())).map_err(|e| anyhow!("{e}"))?;
        let probs = out[0].to_array_view::<f32>().map_err(|e| anyhow!("{e}"))?;
        let (t_len, classes) = (probs.shape()[1], probs.shape()[2]);
        let mut chars: Vec<(String, usize)> = Vec::new();
        let mut last = 0usize;
        for t in 0..t_len {
            let mut best = (0usize, f32::MIN);
            for c in 0..classes {
                let v = probs[[0, t, c]];
                if v > best.1 {
                    best = (c, v);
                }
            }
            let c = best.0;
            if c != 0 && c != last {
                let ch = match self.dict.get(c - 1) {
                    Some(s) => s.clone(),
                    None => " ".to_string(), // the extra class after the alphabet is a space
                };
                chars.push((ch, t));
            }
            last = c;
        }
        // Time steps cover the whole 960 px input; only `want_w` of it is the line.
        let step_px = REC_W as f32 / t_len as f32;
        let to_x = |t: usize| x0 + ((t as f32 + 0.5) * step_px).min(want_w as f32) * bw / want_w as f32;
        let mut words = Vec::new();
        let mut cur = String::new();
        let mut first_t = 0usize;
        let mut last_t = 0usize;
        let flush = |cur: &mut String, ft: usize, lt: usize, words: &mut Vec<OcrWord>| {
            let t = cur.trim();
            if !t.is_empty() {
                let wx0 = (to_x(ft) - step_px * 0.6 * bw / want_w as f32).max(x0);
                let wx1 = (to_x(lt) + step_px * 0.6 * bw / want_w as f32).min(x0 + bw);
                words.push(OcrWord {
                    text: t.to_string(),
                    rect: [wx0 / img.w as f32, y0 / img.h as f32, wx1 / img.w as f32, (y0 + bh) / img.h as f32],
                });
            }
            cur.clear();
        };
        for (ch, t) in chars {
            if ch == " " {
                flush(&mut cur, first_t, last_t, &mut words);
                continue;
            }
            if cur.is_empty() {
                first_t = t;
            }
            last_t = t;
            cur.push_str(&ch);
        }
        flush(&mut cur, first_t, last_t, &mut words);
        Ok(words)
    }
}

/// Lines wider than the recognizer's input would be squeezed and misread: cut them at the
/// lightest column (a gap between words) near each even split point.
fn split_long_line(img: &Rgb, b: [f32; 4]) -> Vec<[f32; 4]> {
    let (bw, bh) = ((b[2] - b[0]).max(1.0), (b[3] - b[1]).max(1.0));
    let max_ratio = REC_W as f32 / REC_H as f32 * 0.9;
    let pieces = (bw / bh / max_ratio).ceil().max(1.0) as usize;
    if pieces <= 1 {
        return vec![b];
    }
    let (y0, y1) = (b[1].max(0.0) as usize, (b[3] as usize).min(img.h));
    let ink = |x: usize| -> u32 {
        let x = x.min(img.w - 1);
        (y0..y1).map(|y| 255 - img.px[(y * img.w + x) * 3 + 1] as u32).sum()
    };
    let mut cuts = vec![b[0]];
    for k in 1..pieces {
        let ideal = b[0] + bw * k as f32 / pieces as f32;
        let span = bw / pieces as f32 * 0.25;
        let (lo, hi) = ((ideal - span).max(cuts[k - 1] + bh) as usize, (ideal + span) as usize);
        let best = (lo..hi.max(lo + 1)).min_by_key(|&x| ink(x)).unwrap_or(ideal as usize);
        cuts.push(best as f32);
    }
    cuts.push(b[2]);
    cuts.windows(2).map(|c| [c[0], b[1], c[1], b[3]]).collect()
}

/// Connected regions of `prob > thresh` whose mean probability passes `box_thresh`, grown a
/// little (the model draws text kernels slightly smaller than the ink).
fn boxes_from_map(map: &[f32], w: usize, h: usize, stride: usize, thresh: f32, box_thresh: f32) -> Vec<[f32; 4]> {
    let mut seen = vec![false; stride * h];
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for y in 0..h {
        for x in 0..w {
            let i = y * stride + x;
            if seen[i] || map[i] <= thresh {
                continue;
            }
            let (mut x0, mut y0, mut x1, mut y1) = (x, y, x, y);
            let (mut sum, mut n) = (0.0f32, 0usize);
            seen[i] = true;
            stack.push(i);
            while let Some(j) = stack.pop() {
                let (jx, jy) = (j % stride, j / stride);
                sum += map[j];
                n += 1;
                x0 = x0.min(jx);
                x1 = x1.max(jx);
                y0 = y0.min(jy);
                y1 = y1.max(jy);
                let mut push = |k: usize| {
                    if !seen[k] && map[k] > thresh {
                        seen[k] = true;
                        stack.push(k);
                    }
                };
                if jx > 0 {
                    push(j - 1);
                }
                if jx + 1 < w {
                    push(j + 1);
                }
                if jy > 0 {
                    push(j - stride);
                }
                if jy + 1 < h {
                    push(j + stride);
                }
            }
            let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
            if n < 6 || bh < 2.0 || sum / (n as f32) < box_thresh {
                continue;
            }
            // Unclip: offset = area * ratio / perimeter (DBNet), ratio 1.5.
            let d = bw * bh * 1.5 / (2.0 * (bw + bh));
            out.push([
                (x0 as f32 - d).max(0.0),
                (y0 as f32 - d).max(0.0),
                (x1 as f32 + 1.0 + d).min(w as f32),
                (y1 as f32 + 1.0 + d).min(h as f32),
            ]);
        }
    }
    out
}

/// Top to bottom; boxes on the same line (vertical overlap) left to right.
fn sort_reading_order(b: &mut [[f32; 4]]) {
    b.sort_by(|p, q| p[1].partial_cmp(&q[1]).unwrap_or(std::cmp::Ordering::Equal));
    let mut i = 0;
    while i < b.len() {
        let mut j = i + 1;
        let mid = (b[i][1] + b[i][3]) * 0.5;
        while j < b.len() && b[j][1] < mid {
            j += 1;
        }
        b[i..j].sort_by(|p, q| p[0].partial_cmp(&q[0]).unwrap_or(std::cmp::Ordering::Equal));
        i = j;
    }
}

/// What a background OCR job reports.
pub enum OcrEvent {
    /// A page was read (or came from the cache).
    Page(u32, Vec<OcrWord>),
    /// The models could not be loaded; no more pages will come.
    Failed(String),
    /// Every page is done.
    Done,
}

/// Reads the scanned pages of one PDF on a background thread, a page at a time, caching each
/// page's words on disk so a book is only ever read once. Dropping the job stops it after the
/// page in progress.
pub struct OcrJob {
    pub rx: crossbeam_channel::Receiver<OcrEvent>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for OcrJob {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Page images are rendered this wide for OCR (about 150 dpi on a book page).
const OCR_RENDER_W: u32 = 1240;

/// Cache folder for one PDF: changes when the file changes (size or modified time).
pub fn cache_dir_for(root: &Path, pdf: &Path) -> PathBuf {
    let meta = std::fs::metadata(pdf).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = format!("{}|{size}|{mtime}", pdf.display().to_string().to_lowercase());
    root.join("ocr").join(format!("{:016x}", crate::takebook::hash_text(&key)))
}

fn page_cache(dir: &Path, page: u32) -> PathBuf {
    dir.join(format!("p{page}.json"))
}

/// Words of a page read earlier, if cached.
pub fn cached_page(dir: &Path, page: u32) -> Option<Vec<OcrWord>> {
    serde_json::from_str(&std::fs::read_to_string(page_cache(dir, page)).ok()?).ok()
}

impl OcrJob {
    /// `models` = (detection, recognition, alphabet) files of the OCR add-on.
    pub fn start(mut pdf: crate::pdf::PdfService, path: PathBuf, pages: Vec<u32>, cache: PathBuf, models: (PathBuf, PathBuf, PathBuf)) -> OcrJob {
        let (tx, rx) = crossbeam_channel::unbounded();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancel.clone();
        let _ = std::thread::Builder::new().name("voice-ocr".into()).spawn(move || {
            lower_thread_priority();
            let stopped = || stop.load(std::sync::atomic::Ordering::Relaxed);
            // Cached pages first: instant.
            let mut todo = Vec::new();
            for p in pages {
                match cached_page(&cache, p) {
                    Some(w) => {
                        let _ = tx.send(OcrEvent::Page(p, w));
                    }
                    None => todo.push(p),
                }
            }
            if !todo.is_empty() && !stopped() {
                let ocr = match Ocr::load(&models.0, &models.1, &models.2) {
                    Ok(o) => o,
                    Err(e) => {
                        let _ = tx.send(OcrEvent::Failed(format!("{e:#}")));
                        return;
                    }
                };
                let _ = std::fs::create_dir_all(&cache);
                for p in todo {
                    if stopped() {
                        return;
                    }
                    let img = pdf.render_for(&path, p, OCR_RENDER_W).recv().ok().flatten();
                    // A page that could not be drawn or read is tried again next time: only a
                    // real result is kept on disk.
                    let read = img.and_then(|r| {
                        let [w, h] = r.image.resolution();
                        let rgb: Vec<u8> = r.image.as_raw().as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
                        ocr.read_page(&Rgb { w, h, px: &rgb }).ok()
                    });
                    if let Some(js) = read.as_ref().and_then(|w| serde_json::to_string(w).ok()) {
                        let f = page_cache(&cache, p);
                        let tmp = f.with_extension("json.tmp");
                        if std::fs::write(&tmp, js).is_ok() {
                            let _ = std::fs::rename(tmp, f);
                        }
                    }
                    if tx.send(OcrEvent::Page(p, read.unwrap_or_default())).is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send(OcrEvent::Done);
        });
        OcrJob { rx, cancel }
    }
}

/// OCR is background work: keep it from competing with the audio and the UI.
pub(crate) fn lower_thread_priority() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(h: isize, p: i32) -> i32;
        }
        const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dict_parses_quotes_and_stops_at_next_key() {
        let y = "Foo:\n  character_dict:\n  - '0'\n  - a\n  - ''''\n  - \"\\\\\"\n  use_space_char: true\n";
        assert_eq!(parse_dict(y), vec!["0", "a", "'", "\\"]);
    }

    #[test]
    fn finds_two_lines_in_a_probability_map() {
        let (w, h) = (40usize, 20usize);
        let mut m = vec![0.0f32; w * h];
        for y in 3..6 {
            for x in 2..30 {
                m[y * w + x] = 0.9;
            }
        }
        for y in 12..15 {
            for x in 5..20 {
                m[y * w + x] = 0.9;
            }
        }
        let mut b = boxes_from_map(&m, w, h, w, 0.3, 0.6);
        sort_reading_order(&mut b);
        assert_eq!(b.len(), 2);
        assert!(b[0][1] < b[1][1]);
        assert!(b[0][0] < 2.0 && b[0][2] > 30.0);
    }

    /// Manual: `AV_OCR_DIR=<dir with det.onnx rec.onnx rec.yml> AV_OCR_PNG=<page.png> cargo test --release --lib ocr::tests::reads_png -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_rendered_page() {
        let dir = std::path::PathBuf::from(std::env::var("AV_OCR_DIR").expect("AV_OCR_DIR"));
        let pdf = std::path::PathBuf::from(std::env::var("AV_PDF").expect("AV_PDF"));
        let ocr = Ocr::load(&dir.join("det.onnx"), &dir.join("rec.onnx"), &dir.join("rec.yml")).unwrap();
        let mut svc = crate::pdf::PdfService::default();
        let _ = svc.open(&pdf).recv().unwrap().unwrap();
        svc.render(&pdf, 0, 1240);
        let r = svc.rendered.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
        let [w, h] = r.image.resolution();
        let rgb: Vec<u8> = r.image.as_raw().as_chunks::<4>().0.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
        let t = std::time::Instant::now();
        let words = ocr.read_page(&Rgb { w, h, px: &rgb }).unwrap();
        let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        eprintln!("{:?} {} words: {}", t.elapsed(), words.len(), text.join(" "));
        assert!(text.join(" ").to_lowercase().contains("lighthouse keeper"));
    }
}
