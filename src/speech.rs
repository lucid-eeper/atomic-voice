//! Live offline Windows spoken-word recognition for Audiobook & Script following.
//! Feeds 16 kHz mono 16-bit PCM directly into Windows `SpeechRecognitionEngine`
//! with a dynamic script vocabulary grammar + free dictation fallback.
//!
//! The recognizer runs in a helper process that is started only while it is needed
//! (see `ensure_started` / `stop`), retried a few times if it dies, and tied to this
//! process with a kill-on-close Job Object so it can never outlive the app.

use crossbeam_channel::{bounded, Receiver, Sender};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub type Pcm16Chunk = [i16; 480]; // 30 ms at 16,000 Hz

#[derive(Clone, Debug)]
pub struct SpeechEvent {
    pub utterance_id: u64,
    pub is_final: bool,
    pub text: String,
}

/// What the recognizer is doing right now (shown on the Follow badge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SttState {
    /// Not running (not needed right now).
    Off,
    /// Helper process launching / compiling.
    Starting,
    /// Recognizer is listening.
    Ready,
    /// Windows has no usable speech recognizer (no retry).
    Unavailable,
    /// Helper kept failing; gave up after `MAX_ATTEMPTS`.
    Failed,
}

const MAX_ATTEMPTS: u32 = 3;

// Per-worker state codes (written by the worker threads).
const W_STARTING: u8 = 0;
const W_READY: u8 = 1;
const W_UNAVAILABLE: u8 = 2;
const W_EXITED: u8 = 3;

struct Worker {
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
    thread: JoinHandle<()>,
}

pub struct SpeechRecognizer {
    audio_tx: Sender<Pcm16Chunk>,
    audio_rx: Receiver<Pcm16Chunk>,
    event_tx: Sender<SpeechEvent>,
    event_rx: Receiver<SpeechEvent>,
    vocab_path: PathBuf,
    worker: Option<Worker>,
    attempts: u32,
    retry_at: Option<Instant>,
    gave_up: bool,
    unavailable: bool,
    /// Downloaded model to use instead of Windows speech (`None` = Windows speech).
    engine: Option<crate::models::ModelFiles>,
}

impl SpeechRecognizer {
    pub fn start() -> Self {
        let (audio_tx, audio_rx) = bounded::<Pcm16Chunk>(64);
        let (event_tx, event_rx) = bounded::<SpeechEvent>(64);
        // Tests must not write over the list of a running app.
        let name = if cfg!(test) { "atomic_voice_script_vocab_test.txt" } else { "atomic_voice_script_vocab.txt" };
        let vocab_path = std::env::temp_dir().join(name);
        write_atomic(&vocab_path, "atomic voice\n");
        SpeechRecognizer {
            audio_tx,
            audio_rx,
            event_tx,
            event_rx,
            vocab_path,
            worker: None,
            attempts: 0,
            retry_at: None,
            gave_up: false,
            unavailable: false,
            engine: None,
        }
    }

    /// Choose the recognizer: a downloaded model, or `None` for Windows speech.
    /// Switching stops the running recognizer; the next `ensure_started` starts the new one.
    pub fn set_engine(&mut self, engine: Option<crate::models::ModelFiles>) {
        let same = match (&self.engine, &engine) {
            (None, None) => true,
            (Some(a), Some(b)) => a.encoder == b.encoder,
            _ => false,
        };
        if same {
            return;
        }
        self.stop();
        self.unavailable = false;
        self.engine = engine;
    }

    pub fn uses_model(&self) -> bool {
        self.engine.is_some()
    }

    /// Start the helper if it is not running; restart it (with backoff, at most
    /// `MAX_ATTEMPTS` times in a row) if it died. Cheap to call every frame.
    pub fn ensure_started(&mut self) {
        if crate::hands::off() {
            return;
        }
        if let Some(w) = &self.worker {
            let st = w.state.load(Ordering::Relaxed);
            if st == W_READY {
                self.attempts = 0;
            }
            if !w.thread.is_finished() {
                return;
            }
            let w = self.worker.take().expect("worker");
            let _ = w.thread.join();
            match st {
                W_UNAVAILABLE => self.unavailable = true,
                _ => {
                    if self.attempts >= MAX_ATTEMPTS {
                        self.gave_up = true;
                    } else {
                        let backoff = Duration::from_secs(2u64 << self.attempts.saturating_sub(1).min(3));
                        self.retry_at = Some(Instant::now() + backoff);
                    }
                }
            }
        }
        if self.unavailable || self.gave_up {
            return;
        }
        if let Some(at) = self.retry_at {
            if Instant::now() < at {
                return;
            }
            self.retry_at = None;
        }
        self.spawn_worker();
    }

    #[cfg(windows)]
    fn spawn_worker(&mut self) {
        // Drop audio queued while the helper was not running so it never hears stale speech.
        while self.audio_rx.try_recv().is_ok() {}
        self.attempts += 1;
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(AtomicU8::new(W_STARTING));
        let (stop_c, state_c) = (stop.clone(), state.clone());
        let (audio_rx, event_tx, vp) = (self.audio_rx.clone(), self.event_tx.clone(), self.vocab_path.clone());
        let engine = self.engine.clone();
        match thread::Builder::new()
            .name("voice-speech-stt".into())
            .spawn(move || match engine {
                Some(files) => run_model_stt(audio_rx, event_tx, files, stop_c, state_c),
                None => run_windows_stt(audio_rx, event_tx, vp, stop_c, state_c),
            })
        {
            Ok(thread) => self.worker = Some(Worker { stop, state, thread }),
            Err(_) => self.gave_up = true,
        }
    }

    #[cfg(not(windows))]
    fn spawn_worker(&mut self) {
        self.unavailable = true;
    }

    /// Stop the helper process and free its memory. Safe to call repeatedly.
    /// Also clears the retry budget so the next `ensure_started` begins fresh.
    pub fn stop(&mut self) {
        if let Some(w) = self.worker.take() {
            // The worker thread kills and reaps the child within ~80 ms; do not block the UI on it.
            w.stop.store(true, Ordering::Relaxed);
        }
        self.attempts = 0;
        self.retry_at = None;
        self.gave_up = false;
        while self.audio_rx.try_recv().is_ok() {}
    }

    pub fn state(&self) -> SttState {
        if self.unavailable {
            return SttState::Unavailable;
        }
        if self.gave_up {
            return SttState::Failed;
        }
        match &self.worker {
            Some(w) => match w.state.load(Ordering::Relaxed) {
                W_READY => SttState::Ready,
                W_UNAVAILABLE => SttState::Unavailable,
                _ => SttState::Starting,
            },
            None if self.retry_at.is_some() => SttState::Starting,
            None => SttState::Off,
        }
    }

    pub fn audio_sender(&self) -> Sender<Pcm16Chunk> {
        self.audio_tx.clone()
    }

    pub fn poll(&self) -> Vec<SpeechEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Update the recognizer's prioritized script phrases (1-word, 2-word, 3-word).
    pub fn update_script_vocabulary(&self, words: &[String]) {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        let mut entries = Vec::with_capacity(550);
        for w in words {
            if w.len() >= 3 && seen.insert(w.clone()) {
                entries.push(w.clone());
                if entries.len() >= 250 {
                    break;
                }
            }
        }
        for pair in words.windows(2) {
            let p = format!("{} {}", pair[0], pair[1]);
            if seen.insert(p.clone()) {
                entries.push(p);
                if entries.len() >= 450 {
                    break;
                }
            }
        }
        for tri in words.windows(3) {
            let t = format!("{} {} {}", tri[0], tri[1], tri[2]);
            if seen.insert(t.clone()) {
                entries.push(t);
                if entries.len() >= 580 {
                    break;
                }
            }
        }
        if entries.is_empty() {
            entries.push("atomic voice".to_string());
        }
        write_atomic(&self.vocab_path, &entries.join("\n"));
    }
}

impl Drop for SpeechRecognizer {
    fn drop(&mut self) {
        if let Some(w) = self.worker.take() {
            w.stop.store(true, Ordering::Relaxed);
            let _ = w.thread.join();
        }
    }
}

/// Write via a temp file + rename so the helper (which polls the file) never reads a half-written list.
fn write_atomic(path: &std::path::Path, body: &str) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, body).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::write(path, body);
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(windows)]
fn encode_utf16_b64(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for u in script.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((b1 & 0x0F) << 2) | (b2 >> 6)] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[b2 & 0x3F] as char
        } else {
            '='
        });
    }
    out
}

/// Put `child` in a process-wide Job Object with KILL_ON_JOB_CLOSE. The job handle is
/// never closed explicitly; Windows closes it when this process exits (normally, via
/// `std::process::exit`, or by crashing), which terminates every helper in the job.
/// Run a downloaded streaming model (sherpa-onnx) in this process. Partial text is sent
/// as it grows; an endpoint (a pause) sends the final text and starts a new utterance.
fn run_model_stt(
    audio_rx: Receiver<Pcm16Chunk>,
    event_tx: Sender<SpeechEvent>,
    files: crate::models::ModelFiles,
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
) {
    use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig};
    let s = |p: &std::path::Path| Some(p.to_string_lossy().into_owned());
    let mut cfg = OnlineRecognizerConfig::default();
    cfg.model_config.transducer.encoder = s(&files.encoder);
    cfg.model_config.transducer.decoder = s(&files.decoder);
    cfg.model_config.transducer.joiner = s(&files.joiner);
    cfg.model_config.tokens = s(&files.tokens);
    cfg.model_config.num_threads = 2;
    cfg.decoding_method = Some("greedy_search".into());
    cfg.enable_endpoint = true;
    cfg.rule1_min_trailing_silence = 2.4;
    cfg.rule2_min_trailing_silence = 0.8;
    cfg.rule3_min_utterance_length = 20.0;
    let Some(rec) = OnlineRecognizer::create(&cfg) else {
        // A broken or missing model: report it, do not retry in a loop.
        state.store(W_UNAVAILABLE, Ordering::Relaxed);
        return;
    };
    let mut stream = rec.create_stream();
    state.store(W_READY, Ordering::Relaxed);
    let mut utterance_id = 1u64;
    let mut last_text = String::new();
    let mut buf = Vec::with_capacity(480);
    while !stop.load(Ordering::Relaxed) {
        let chunk = match audio_rx.recv_timeout(Duration::from_millis(80)) {
            Ok(c) => c,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        buf.clear();
        buf.extend(chunk.iter().map(|&v| v as f32 / 32768.0));
        stream.accept_waveform(16_000, &buf);
        while rec.is_ready(&stream) {
            rec.decode(&stream);
        }
        let text = rec.get_result(&stream).map(|r| r.text.trim().to_lowercase()).unwrap_or_default();
        let endpoint = rec.is_endpoint(&stream);
        if !text.is_empty() && (text != last_text || endpoint) {
            let _ = event_tx.try_send(SpeechEvent { utterance_id, is_final: endpoint, text: text.clone() });
            last_text = text;
        }
        if endpoint {
            rec.reset(&stream);
            if !last_text.is_empty() {
                utterance_id += 1;
            }
            last_text.clear();
        }
        let _ = &mut stream;
    }
    state.store(W_EXITED, Ordering::Relaxed);
}

#[cfg(windows)]
pub(crate) fn assign_to_kill_on_close_job(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimit {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        counts: [u64; 6],
    }
    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimit {
        basic: BasicLimit,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *const std::ffi::c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(job: isize, class: i32, info: *const std::ffi::c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
    }
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    static JOB: OnceLock<isize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if h != 0 {
            let mut info = ExtendedLimit::default();
            info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &info as *const ExtendedLimit as *const std::ffi::c_void,
                std::mem::size_of::<ExtendedLimit>() as u32,
            );
        }
        h
    });
    if job != 0 {
        unsafe {
            AssignProcessToJobObject(job, child.as_raw_handle() as isize);
        }
    }
}

#[cfg(windows)]
fn run_windows_stt(
    audio_rx: Receiver<Pcm16Chunk>,
    event_tx: Sender<SpeechEvent>,
    vocab_path: PathBuf,
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
) {
    use std::io::{BufRead, BufReader, Write};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let vp_escaped = vocab_path.display().to_string().replace('\'', "''");

    let ps_script = format!(
        r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$code = @"
using System;
using System.IO;
using System.Collections.Generic;
using System.Speech.AudioFormat;
using System.Speech.Recognition;

public class StdinPcmStream : Stream {{
    public static volatile bool Eof = false;
    private readonly Stream _inner;
    private long _pos = 0;
    public StdinPcmStream(Stream inner) {{ _inner = inner; }}
    public override bool CanRead {{ get {{ return true; }} }}
    public override bool CanSeek {{ get {{ return true; }} }}
    public override bool CanWrite {{ get {{ return false; }} }}
    public override long Length {{ get {{ return long.MaxValue; }} }}
    public override long Position {{ get {{ return _pos; }} set {{ }} }}
    public override void Flush() {{}}
    public override long Seek(long offset, SeekOrigin origin) {{ return _pos; }}
    public override void SetLength(long value) {{}}
    public override void Write(byte[] buffer, int offset, int count) {{}}
    public override int Read(byte[] buffer, int offset, int count) {{
        int total = 0;
        while (total < count) {{
            int n = 0;
            try {{ n = _inner.Read(buffer, offset + total, count - total); }} catch {{ n = 0; }}
            if (n <= 0) {{ Eof = true; break; }}
            total += n;
        }}
        _pos += total;
        return total;
    }}
}}

public static class LiveVoiceStt {{
    private static Grammar _scriptGrammar = null;
    private static Grammar _pendingGrammar = null;
    private static DateTime _lastMtime = DateTime.MinValue;
    private static long _uttId = 1;

    private static Grammar BuildScriptGrammar(string path) {{
        var lines = new List<string>();
        if (File.Exists(path)) {{
            foreach (var raw in File.ReadAllLines(path)) {{
                var t = raw.Trim();
                if (t.Length > 0) lines.Add(t);
                if (lines.Count >= 600) break;
            }}
        }}
        if (lines.Count == 0) lines.Add("atomic voice");
        var choices = new Choices(lines.ToArray());
        var gb = new GrammarBuilder(choices);
        var g = new Grammar(gb);
        g.Weight = 1.0f;
        return g;
    }}

    public static void Run(string vocabPath) {{
        RecognizerInfo info = null;
        foreach (var r in SpeechRecognitionEngine.InstalledRecognizers()) {{
            if (r.Culture.Name.StartsWith("en", StringComparison.OrdinalIgnoreCase)) {{ info = r; break; }}
            if (info == null) info = r;
        }}
        if (info == null) {{
            Console.WriteLine("E|0|no-recognizer");
            Console.Out.Flush();
            return;
        }}

        using (var eng = new SpeechRecognitionEngine(info)) {{
            var fmt = new SpeechAudioFormatInfo(16000, AudioBitsPerSample.Sixteen, AudioChannel.Mono);
            var pcm = new StdinPcmStream(Console.OpenStandardInput());
            eng.SetInputToAudioStream(pcm, fmt);

            var dict = new DictationGrammar();
            dict.Weight = 0.45f;
            eng.LoadGrammar(dict);

            try {{ _scriptGrammar = BuildScriptGrammar(vocabPath); }} catch {{ _scriptGrammar = BuildScriptGrammar(""); }}
            if (File.Exists(vocabPath)) _lastMtime = File.GetLastWriteTimeUtc(vocabPath);
            eng.LoadGrammar(_scriptGrammar);

            eng.SpeechHypothesized += (s, e) => {{
                if (e.Result != null && !string.IsNullOrWhiteSpace(e.Result.Text)) {{
                    Console.WriteLine("H|" + _uttId + "|" + e.Result.Text.Replace("\r", " ").Replace("\n", " "));
                    Console.Out.Flush();
                }}
            }};
            eng.SpeechRecognized += (s, e) => {{
                if (e.Result != null && !string.IsNullOrWhiteSpace(e.Result.Text)) {{
                    Console.WriteLine("F|" + _uttId + "|" + e.Result.Text.Replace("\r", " ").Replace("\n", " "));
                    Console.Out.Flush();
                }}
                _uttId++;
            }};
            eng.SpeechRecognitionRejected += (s, e) => {{ _uttId++; }};
            eng.RecognizeCompleted += (s, e) => {{ StdinPcmStream.Eof = true; }};
            eng.RecognizerUpdateReached += (s, e) => {{
                if (_pendingGrammar != null) {{
                    if (_scriptGrammar != null) eng.UnloadGrammar(_scriptGrammar);
                    _scriptGrammar = _pendingGrammar;
                    _pendingGrammar = null;
                    eng.LoadGrammar(_scriptGrammar);
                }}
            }};

            eng.RecognizeAsync(RecognizeMode.Multiple);
            Console.WriteLine("R|0|ready");
            Console.Out.Flush();
            // Exit as soon as the app closes our stdin (app quit, crash, or helper stop).
            while (!StdinPcmStream.Eof) {{
                System.Threading.Thread.Sleep(300);
                try {{
                    if (File.Exists(vocabPath)) {{
                        var mt = File.GetLastWriteTimeUtc(vocabPath);
                        if (mt != _lastMtime) {{
                            _lastMtime = mt;
                            _pendingGrammar = BuildScriptGrammar(vocabPath);
                            eng.RequestRecognizerUpdate();
                        }}
                    }}
                }} catch {{}}
            }}
            try {{ eng.RecognizeAsyncCancel(); }} catch {{}}
        }}
    }}
}}
"@
Add-Type -TypeDefinition $code -ReferencedAssemblies System.Speech
[LiveVoiceStt]::Run('{vp_escaped}')
"#
    );

    let encoded = encode_utf16_b64(&ps_script);
    let Ok(mut child) = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &encoded])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        state.store(W_EXITED, Ordering::Relaxed);
        return;
    };
    assign_to_kill_on_close_job(&child);

    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        state.store(W_EXITED, Ordering::Relaxed);
        return;
    };

    let state_reader = state.clone();
    let reader_handle = thread::Builder::new()
        .name("voice-stt-out".into())
        .spawn(move || {
            let mut br = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match br.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let t = line.trim();
                        let mut parts = t.splitn(3, '|');
                        if let (Some(kind), Some(id_s), Some(txt)) = (parts.next(), parts.next(), parts.next()) {
                            match kind {
                                "R" => state_reader.store(W_READY, Ordering::Relaxed),
                                "E" => state_reader.store(W_UNAVAILABLE, Ordering::Relaxed),
                                "H" | "F"
                                    if !txt.trim().is_empty() => {
                                        let _ = event_tx.try_send(SpeechEvent {
                                            utterance_id: id_s.parse::<u64>().unwrap_or(0),
                                            is_final: kind == "F",
                                            text: txt.trim().to_string(),
                                        });
                                    }
                                _ => {}
                            }
                        }
                    }
                }
            }
        });

    let mut raw_bytes = [0u8; 480 * 2];
    while !stop.load(Ordering::Relaxed) {
        match audio_rx.recv_timeout(Duration::from_millis(80)) {
            Ok(chunk) => {
                for (i, &s) in chunk.iter().enumerate() {
                    let b = s.to_le_bytes();
                    raw_bytes[i * 2] = b[0];
                    raw_bytes[i * 2 + 1] = b[1];
                }
                if stdin.write_all(&raw_bytes).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break;
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    if let Ok(h) = reader_handle {
        let _ = h.join();
    }
    if state.load(Ordering::Relaxed) != W_UNAVAILABLE {
        state.store(W_EXITED, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_recognizer_is_off_and_stop_is_idempotent() {
        let mut sr = SpeechRecognizer::start();
        assert_eq!(sr.state(), SttState::Off);
        sr.stop();
        sr.stop();
        assert_eq!(sr.state(), SttState::Off);
    }

    #[test]
    fn vocabulary_file_is_replaced_whole() {
        let p = std::env::temp_dir().join(format!("av_vocab_test_{}.txt", std::process::id()));
        write_atomic(&p, "one\ntwo");
        write_atomic(&p, "three");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "three");
        assert!(!p.with_extension("tmp").exists());
        let _ = std::fs::remove_file(&p);
    }

    /// Manual check (Windows): the helper reaches Ready, and is gone after stop / hard exit.
    /// Run with `cargo test --lib helper_lifecycle -- --ignored --nocapture`.
    /// Set AV_HARD_EXIT=1 to end the process with `std::process::exit` (skips Drop) to
    /// prove the Job Object still kills the helper.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn helper_lifecycle() {
        let mut sr = SpeechRecognizer::start();
        let t0 = Instant::now();
        while sr.state() != SttState::Ready && t0.elapsed() < Duration::from_secs(30) {
            sr.ensure_started();
            assert_ne!(sr.state(), SttState::Unavailable, "no speech recognizer installed");
            thread::sleep(Duration::from_millis(50));
        }
        println!("STT_READY_MS={} PID={}", t0.elapsed().as_millis(), std::process::id());
        assert_eq!(sr.state(), SttState::Ready);
        thread::sleep(Duration::from_secs(4));
        if std::env::var("AV_HARD_EXIT").as_deref() == Ok("1") {
            std::process::exit(0);
        }
        sr.stop();
        assert_eq!(sr.state(), SttState::Off);
        thread::sleep(Duration::from_secs(4));
    }
}
