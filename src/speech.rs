//! Live offline Windows spoken-word recognition for Audiobook & Script following.
//! Feeds 16 kHz mono 16-bit PCM directly into Windows `SpeechRecognitionEngine`
//! with a dynamic script vocabulary grammar + free dictation fallback.

use crossbeam_channel::{bounded, Receiver, Sender};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

pub type Pcm16Chunk = [i16; 480]; // 30 ms at 16,000 Hz

#[derive(Clone, Debug)]
pub struct SpeechEvent {
    pub utterance_id: u64,
    pub is_final: bool,
    pub text: String,
}

pub struct SpeechRecognizer {
    audio_tx: Sender<Pcm16Chunk>,
    event_rx: Receiver<SpeechEvent>,
    vocab_path: PathBuf,
    stop: Arc<AtomicBool>,
    #[cfg(windows)]
    audio_rx: Option<Receiver<Pcm16Chunk>>,
    #[cfg(windows)]
    event_tx: Option<Sender<SpeechEvent>>,
}

impl SpeechRecognizer {
    pub fn start() -> Self {
        let (audio_tx, audio_rx) = bounded::<Pcm16Chunk>(64);
        let (event_tx, event_rx) = bounded::<SpeechEvent>(64);
        let vocab_path = std::env::temp_dir().join("atomic_voice_script_vocab.txt");
        let _ = std::fs::write(&vocab_path, "atomic voice\n");
        let stop = Arc::new(AtomicBool::new(false));

        #[cfg(not(windows))]
        {
            let _ = (audio_rx, event_tx);
        }

        SpeechRecognizer {
            audio_tx,
            event_rx,
            vocab_path,
            stop,
            #[cfg(windows)]
            audio_rx: Some(audio_rx),
            #[cfg(windows)]
            event_tx: Some(event_tx),
        }
    }

    pub fn ensure_started(&mut self) {
        #[cfg(windows)]
        if let (Some(audio_rx), Some(event_tx)) = (self.audio_rx.take(), self.event_tx.take()) {
            let stop_c = self.stop.clone();
            let vp = self.vocab_path.clone();
            let _ = thread::Builder::new()
                .name("voice-speech-stt".into())
                .spawn(move || run_windows_stt(audio_rx, event_tx, vp, stop_c));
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
        let body = entries.join("\n");
        let _ = std::fs::write(&self.vocab_path, body);
    }
}

impl Drop for SpeechRecognizer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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

#[cfg(windows)]
fn run_windows_stt(
    audio_rx: Receiver<Pcm16Chunk>,
    event_tx: Sender<SpeechEvent>,
    vocab_path: PathBuf,
    stop: Arc<AtomicBool>,
) {
    use std::io::{BufRead, BufReader};
    use std::os::windows::process::CommandExt;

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
            int n = _inner.Read(buffer, offset + total, count - total);
            if (n <= 0) break;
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
        if (info == null) return;

        using (var eng = new SpeechRecognitionEngine(info)) {{
            var fmt = new SpeechAudioFormatInfo(16000, AudioBitsPerSample.Sixteen, AudioChannel.Mono);
            var pcm = new StdinPcmStream(Console.OpenStandardInput());
            eng.SetInputToAudioStream(pcm, fmt);

            var dict = new DictationGrammar();
            dict.Weight = 0.45f;
            eng.LoadGrammar(dict);

            _scriptGrammar = BuildScriptGrammar(vocabPath);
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
            eng.RecognizerUpdateReached += (s, e) => {{
                if (_pendingGrammar != null) {{
                    if (_scriptGrammar != null) eng.UnloadGrammar(_scriptGrammar);
                    _scriptGrammar = _pendingGrammar;
                    _pendingGrammar = null;
                    eng.LoadGrammar(_scriptGrammar);
                }}
            }};

            eng.RecognizeAsync(RecognizeMode.Multiple);
            while (true) {{
                System.Threading.Thread.Sleep(600);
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
        return;
    };

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return;
    };

    let stop_reader = stop.clone();
    let reader_handle = thread::Builder::new()
        .name("voice-stt-out".into())
        .spawn(move || {
            let mut br = BufReader::new(stdout);
            let mut line = String::new();
            while !stop_reader.load(Ordering::Relaxed) {
                line.clear();
                match br.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let t = line.trim();
                        let mut parts = t.splitn(3, '|');
                        if let (Some(kind), Some(id_s), Some(txt)) = (parts.next(), parts.next(), parts.next()) {
                            let is_final = kind == "F";
                            let utt_id = id_s.parse::<u64>().unwrap_or(0);
                            if !txt.trim().is_empty() {
                                let _ = event_tx.try_send(SpeechEvent {
                                    utterance_id: utt_id,
                                    is_final,
                                    text: txt.trim().to_string(),
                                });
                            }
                        }
                    }
                }
            }
        });

    let mut raw_bytes = [0u8; 480 * 2];
    while !stop.load(Ordering::Relaxed) {
        match audio_rx.recv_timeout(std::time::Duration::from_millis(80)) {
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
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    if let Ok(h) = reader_handle {
        let _ = h.join();
    }
}
