//! Real-time AI Voice Conversion (RVC v1/v2 + ONNX) bridge over a persistent
//! Python CUDA worker process.
//!
//! Audio callbacks and `processing_thread` never block on GPU inference: frames
//! are exchanged over bounded lock-free channels, and dry audio passes through
//! whenever AI Voice is disabled, unloaded, or still priming.

use crate::params::AtomicF32;
use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const MAGIC: u32 = 0x5256_4331; // "RVC1"
const CMD_AUDIO: u32 = 1;
const CMD_LOAD: u32 = 2;
const CMD_PARAMS: u32 = 3;
const CMD_QUIT: u32 = 4;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelKind {
    Pth,
    Onnx,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceModelEntry {
    pub name: String,
    pub model_path: PathBuf,
    pub index_path: Option<PathBuf>,
    pub kind: ModelKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RvcStatus {
    NotInstalled,
    Idle,
    Loading(String),
    Ready {
        device: String,
        model: String,
        infer_ms: f32,
    },
    Error(String),
}

enum RvcCmd {
    Load {
        model_path: PathBuf,
        index_path: Option<PathBuf>,
        display_name: String,
    },
    Unload,
    Quit,
}

/// Locate the `ai_voice` directory next to the executable (or workspace root in dev).
pub fn ai_voice_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..4 {
            if let Some(dir) = cur {
                let cand = dir.join("ai_voice");
                if cand.join("rvc_worker.py").exists() {
                    return cand;
                }
                cur = dir.parent();
            }
        }
        if let Some(dir) = exe.parent() {
            return dir.join("ai_voice");
        }
    }
    PathBuf::from("ai_voice")
}

/// Locate (and create if missing) the `voices` folder for user `.pth`/`.onnx` models.
pub fn voices_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..4 {
            if let Some(dir) = cur {
                let cand = dir.join("voices");
                if cand.is_dir() {
                    return cand;
                }
                if dir.join("ai_voice").is_dir() {
                    let _ = std::fs::create_dir_all(&cand);
                    return cand;
                }
                cur = dir.parent();
            }
        }
        if let Some(dir) = exe.parent() {
            let cand = dir.join("voices");
            if std::fs::create_dir_all(&cand).is_ok() {
                return cand;
            }
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let fallback = PathBuf::from(profile).join("Music").join("Atomic Voice Models");
        let _ = std::fs::create_dir_all(&fallback);
        return fallback;
    }
    let local = PathBuf::from("voices");
    let _ = std::fs::create_dir_all(&local);
    local
}

pub fn is_runtime_installed() -> bool {
    let dir = ai_voice_dir();
    let py = dir.join(".venv").join("Scripts").join("python.exe");
    let worker = dir.join("rvc_worker.py");
    let rmvpe = dir.join("models").join("rmvpe.pt");
    let cv = dir.join("models").join("contentvec");
    py.is_file() && worker.is_file() && rmvpe.is_file() && cv.is_dir()
}

/// Scan `dir` up to 2 levels deep for `.pth` and `.onnx` voice models, pairing
/// `.index` files in the same directory when present.
pub fn scan_voice_models(dir: &Path) -> Vec<VoiceModelEntry> {
    let mut out = Vec::new();
    if !dir.is_dir() {
        return out;
    }
    scan_dir_recursive(dir, dir, 0, &mut out);
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn scan_dir_recursive(root: &Path, dir: &Path, depth: usize, out: &mut Vec<VoiceModelEntry>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    let mut indexes = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 2 {
                subdirs.push(path);
            }
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "pth" | "onnx" => files.push((path, ext)),
            "index" => indexes.push(path),
            _ => {}
        }
    }

    for (model_path, ext) in files {
        let stem = model_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("model")
            .to_string();
        let name = match model_path.parent().and_then(|p| p.strip_prefix(root).ok()) {
            Some(rel) if !rel.as_os_str().is_empty() => {
                format!("{}/{}", rel.to_string_lossy().replace('\\', "/"), stem)
            }
            _ => stem.clone(),
        };
        let lower_stem = stem.to_lowercase();
        let index_path = indexes
            .iter()
            .find(|idx| {
                idx.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_lowercase().contains(&lower_stem))
                    .unwrap_or(false)
            })
            .cloned()
            .or_else(|| indexes.first().cloned());

        out.push(VoiceModelEntry {
            name,
            model_path,
            index_path,
            kind: if ext == "onnx" { ModelKind::Onnx } else { ModelKind::Pth },
        });
    }

    for sub in subdirs {
        scan_dir_recursive(root, &sub, depth + 1, out);
    }
}

pub fn open_voices_folder() {
    let dir = voices_dir();
    #[cfg(windows)]
    {
        let _ = Command::new("explorer.exe").arg(&dir).spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
    }
}

pub fn launch_setup_script() -> Result<(), String> {
    let script = ai_voice_dir().join("setup_rvc.ps1");
    if !script.is_file() {
        return Err(format!("Missing setup script: {}", script.display()));
    }
    #[cfg(windows)]
    {
        Command::new("powershell.exe")
            .args([
                "-NoExit",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script.to_string_lossy(),
            ])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub struct RvcBridge {
    to_worker: Sender<[f32; 480]>,
    from_worker: Receiver<[f32; 480]>,
    cmd_tx: Sender<RvcCmd>,
    status: Arc<Mutex<RvcStatus>>,
    ready_flag: Arc<AtomicBool>,
    pitch_st: Arc<AtomicF32>,
    index_rate: Arc<AtomicF32>,
    chunk_ms: Arc<AtomicF32>,
    protect: Arc<AtomicF32>,
    io_thread: Option<JoinHandle<()>>,
}

impl RvcBridge {
    pub fn start() -> Arc<Self> {
        let (to_worker, audio_rx) = bounded::<[f32; 480]>(64);
        let (audio_tx, from_worker) = bounded::<[f32; 480]>(64);
        let (cmd_tx, cmd_rx) = bounded::<RvcCmd>(16);

        let initial_status = if is_runtime_installed() {
            RvcStatus::Idle
        } else {
            RvcStatus::NotInstalled
        };
        let status = Arc::new(Mutex::new(initial_status));
        let ready_flag = Arc::new(AtomicBool::new(false));
        let pitch_st = Arc::new(AtomicF32::new(0.0));
        let index_rate = Arc::new(AtomicF32::new(0.5));
        let chunk_ms = Arc::new(AtomicF32::new(140.0));
        let protect = Arc::new(AtomicF32::new(0.33));

        let st_c = status.clone();
        let rf_c = ready_flag.clone();
        let p_c = pitch_st.clone();
        let ir_c = index_rate.clone();
        let cm_c = chunk_ms.clone();
        let pr_c = protect.clone();

        let io_thread = thread::Builder::new()
            .name("voice-rvc-io".into())
            .spawn(move || {
                run_io_loop(cmd_rx, audio_rx, audio_tx, st_c, rf_c, p_c, ir_c, cm_c, pr_c);
            })
            .ok();

        Arc::new(Self {
            to_worker,
            from_worker,
            cmd_tx,
            status,
            ready_flag,
            pitch_st,
            index_rate,
            chunk_ms,
            protect,
            io_thread,
        })
    }

    pub fn status(&self) -> RvcStatus {
        if let Ok(mut g) = self.status.lock() {
            if matches!(*g, RvcStatus::NotInstalled) && is_runtime_installed() {
                *g = RvcStatus::Idle;
            }
            return g.clone();
        }
        RvcStatus::Idle
    }

    pub fn is_ready(&self) -> bool {
        self.ready_flag.load(Ordering::Relaxed)
    }

    pub fn update_params(&self, pitch_st: f32, index_rate: f32, chunk_ms: f32, protect: f32) {
        self.pitch_st.set(pitch_st);
        self.index_rate.set(index_rate);
        self.chunk_ms.set(chunk_ms);
        self.protect.set(protect);
    }

    pub fn load_model(&self, entry: &VoiceModelEntry) {
        if !is_runtime_installed() {
            if let Ok(mut g) = self.status.lock() {
                *g = RvcStatus::NotInstalled;
            }
            return;
        }
        if let Ok(mut g) = self.status.lock() {
            *g = RvcStatus::Loading(entry.name.clone());
        }
        let _ = self.cmd_tx.try_send(RvcCmd::Load {
            model_path: entry.model_path.clone(),
            index_path: entry.index_path.clone(),
            display_name: entry.name.clone(),
        });
    }

    pub fn unload(&self) {
        self.ready_flag.store(false, Ordering::Relaxed);
        let _ = self.cmd_tx.try_send(RvcCmd::Unload);
    }

    /// Non-blocking 48 kHz 10 ms frame exchange. Passes dry audio through whenever
    /// disabled, not ready, or still priming the first GPU chunk.
    pub fn process_frame(&self, frame: &mut [f32; 480], enabled: bool, mix: f32) {
        if !enabled || !self.ready_flag.load(Ordering::Relaxed) {
            while self.from_worker.try_recv().is_ok() {}
            return;
        }
        let dry = *frame;
        let _ = self.to_worker.try_send(dry);

        let mut latest_wet: Option<[f32; 480]> = None;
        loop {
            match self.from_worker.try_recv() {
                Ok(w) => {
                    latest_wet = Some(w);
                    break;
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }

        if let Some(wet) = latest_wet {
            let m = mix.clamp(0.0, 1.0);
            if m >= 0.999 {
                *frame = wet;
            } else if m > 0.001 {
                let inv = 1.0 - m;
                for i in 0..480 {
                    frame[i] = dry[i] * inv + wet[i] * m;
                }
            }
        }
    }
}

impl Drop for RvcBridge {
    fn drop(&mut self) {
        self.ready_flag.store(false, Ordering::Relaxed);
        let _ = self.cmd_tx.try_send(RvcCmd::Quit);
        if let Some(h) = self.io_thread.take() {
            let _ = h.join();
        }
    }
}

fn spawn_worker(status: &Arc<Mutex<RvcStatus>>) -> Option<Child> {
    let dir = ai_voice_dir();
    let py = dir.join(".venv").join("Scripts").join("python.exe");
    let worker = dir.join("rvc_worker.py");
    if !py.is_file() || !worker.is_file() {
        if let Ok(mut g) = status.lock() {
            *g = RvcStatus::NotInstalled;
        }
        return None;
    }

    let mut cmd = Command::new(&py);
    cmd.arg("-u")
        .arg(&worker)
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match cmd.spawn() {
        Ok(mut child) => {
            if let Some(stderr) = child.stderr.take() {
                let st = status.clone();
                let _ = thread::Builder::new().name("voice-rvc-log".into()).spawn(move || {
                    let reader = BufReader::new(stderr);
                    for line in reader.lines().map_while(Result::ok) {
                        eprintln!("{line}");
                        if let Some(rest) = line.strip_prefix("[RVC] ERR ") {
                            if let Ok(mut g) = st.lock() {
                                *g = RvcStatus::Error(rest.to_string());
                            }
                        }
                    }
                });
            }
            Some(child)
        }
        Err(e) => {
            if let Ok(mut g) = status.lock() {
                *g = RvcStatus::Error(format!("Failed to start RVC worker: {e}"));
            }
            None
        }
    }
}

fn write_packet(stdin: &mut impl Write, cmd: u32, payload: &[u8]) -> std::io::Result<()> {
    let mut hdr = [0u8; 16];
    hdr[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    hdr[4..8].copy_from_slice(&cmd.to_le_bytes());
    hdr[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    hdr[12..16].copy_from_slice(&0u32.to_le_bytes());
    stdin.write_all(&hdr)?;
    if !payload.is_empty() {
        stdin.write_all(payload)?;
    }
    stdin.flush()
}

fn read_packet(stdout: &mut impl Read) -> std::io::Result<(u32, u32, Vec<u8>)> {
    let mut hdr = [0u8; 16];
    stdout.read_exact(&mut hdr)?;
    let magic = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
    if magic != MAGIC {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad RVC packet magic"));
    }
    let cmd = u32::from_le_bytes(hdr[4..8].try_into().unwrap());
    let plen = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as usize;
    let aux = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
    let mut payload = vec![0u8; plen];
    if plen > 0 {
        stdout.read_exact(&mut payload)?;
    }
    Ok((cmd, aux, payload))
}

#[allow(clippy::too_many_arguments)]
fn run_io_loop(
    cmd_rx: Receiver<RvcCmd>,
    audio_rx: Receiver<[f32; 480]>,
    audio_tx: Sender<[f32; 480]>,
    status: Arc<Mutex<RvcStatus>>,
    ready_flag: Arc<AtomicBool>,
    pitch_st: Arc<AtomicF32>,
    index_rate: Arc<AtomicF32>,
    chunk_ms: Arc<AtomicF32>,
    protect: Arc<AtomicF32>,
) {
    let mut child: Option<Child> = None;
    let mut last_params = [f32::NAN; 4];
    let mut loaded_model_name = String::new();

    loop {
        // 1. Handle control commands first
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                RvcCmd::Quit => {
                    if let Some(mut ch) = child.take() {
                        if let Some(mut stdin) = ch.stdin.take() {
                            let _ = write_packet(&mut stdin, CMD_QUIT, &[]);
                        }
                        let _ = ch.kill();
                        let _ = ch.wait();
                    }
                    return;
                }
                RvcCmd::Unload => {
                    ready_flag.store(false, Ordering::Relaxed);
                    loaded_model_name.clear();
                    if let Ok(mut g) = status.lock() {
                        *g = if is_runtime_installed() {
                            RvcStatus::Idle
                        } else {
                            RvcStatus::NotInstalled
                        };
                    }
                }
                RvcCmd::Load {
                    model_path,
                    index_path,
                    display_name,
                } => {
                    ready_flag.store(false, Ordering::Relaxed);
                    if child.is_none() {
                        child = spawn_worker(&status);
                    }
                    let Some(ch) = child.as_mut() else {
                        continue;
                    };
                    let (Some(stdin), Some(stdout)) = (ch.stdin.as_mut(), ch.stdout.as_mut()) else {
                        child = None;
                        continue;
                    };
                    let idx_str = index_path
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let body = format!("{}\n{}", model_path.to_string_lossy(), idx_str);
                    if write_packet(stdin, CMD_LOAD, body.as_bytes()).is_err() {
                        let _ = ch.kill();
                        let _ = ch.wait();
                        child = None;
                        if let Ok(mut g) = status.lock() {
                            *g = RvcStatus::Error("Worker pipe broken during load".into());
                        }
                        continue;
                    }
                    match read_packet(stdout) {
                        Ok((CMD_LOAD, 0, _)) => {
                            loaded_model_name = display_name;
                            last_params = [f32::NAN; 4];
                            ready_flag.store(true, Ordering::Relaxed);
                            if let Ok(mut g) = status.lock() {
                                *g = RvcStatus::Ready {
                                    device: "CUDA".into(),
                                    model: loaded_model_name.clone(),
                                    infer_ms: 0.0,
                                };
                            }
                        }
                        Ok((CMD_LOAD, _, err_bytes)) => {
                            let msg = String::from_utf8_lossy(&err_bytes).into_owned();
                            if let Ok(mut g) = status.lock() {
                                *g = RvcStatus::Error(msg);
                            }
                        }
                        Ok(_) => {}
                        Err(e) => {
                            let _ = ch.kill();
                            let _ = ch.wait();
                            child = None;
                            if let Ok(mut g) = status.lock() {
                                *g = RvcStatus::Error(format!("Worker read failed: {e}"));
                            }
                        }
                    }
                }
            }
        }

        // 2. If not ready, wait briefly for next command
        if !ready_flag.load(Ordering::Relaxed) || child.is_none() {
            while audio_rx.try_recv().is_ok() {}
            match cmd_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(cmd) => {
                    // Re-process via a small helper? Just handle inline on next loop by matching:
                    match cmd {
                        RvcCmd::Quit => {
                            if let Some(mut ch) = child.take() {
                                if let Some(mut stdin) = ch.stdin.take() {
                                    let _ = write_packet(&mut stdin, CMD_QUIT, &[]);
                                }
                                let _ = ch.kill();
                                let _ = ch.wait();
                            }
                            return;
                        }
                        RvcCmd::Unload => {}
                        RvcCmd::Load {
                            model_path,
                            index_path,
                            display_name,
                        } => {
                            if child.is_none() {
                                child = spawn_worker(&status);
                            }
                            if let Some(ch) = child.as_mut() {
                                if let (Some(stdin), Some(stdout)) = (ch.stdin.as_mut(), ch.stdout.as_mut()) {
                                    let idx_str = index_path
                                        .as_ref()
                                        .map(|p| p.to_string_lossy().into_owned())
                                        .unwrap_or_default();
                                    let body = format!("{}\n{}", model_path.to_string_lossy(), idx_str);
                                    if write_packet(stdin, CMD_LOAD, body.as_bytes()).is_ok() {
                                        if let Ok((CMD_LOAD, code, err_bytes)) = read_packet(stdout) {
                                            if code == 0 {
                                                loaded_model_name = display_name;
                                                last_params = [f32::NAN; 4];
                                                ready_flag.store(true, Ordering::Relaxed);
                                                if let Ok(mut g) = status.lock() {
                                                    *g = RvcStatus::Ready {
                                                        device: "CUDA".into(),
                                                        model: loaded_model_name.clone(),
                                                        infer_ms: 0.0,
                                                    };
                                                }
                                            } else if let Ok(mut g) = status.lock() {
                                                *g = RvcStatus::Error(String::from_utf8_lossy(&err_bytes).into_owned());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(_) => {}
            }
            continue;
        }

        // 3. Sync live parameters if changed
        let cur_params = [
            pitch_st.get(),
            index_rate.get(),
            chunk_ms.get(),
            protect.get(),
        ];
        if cur_params != last_params {
            if let Some(ch) = child.as_mut() {
                if let Some(stdin) = ch.stdin.as_mut() {
                    let mut buf = [0u8; 20];
                    for (i, v) in cur_params.iter().enumerate() {
                        buf[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
                    }
                    if write_packet(stdin, CMD_PARAMS, &buf).is_ok() {
                        last_params = cur_params;
                    }
                }
            }
        }

        // 4. Process next 10 ms audio frame
        let Ok(frame) = audio_rx.recv_timeout(Duration::from_millis(20)) else {
            continue;
        };
        let Some(ch) = child.as_mut() else {
            continue;
        };
        let (Some(stdin), Some(stdout)) = (ch.stdin.as_mut(), ch.stdout.as_mut()) else {
            child = None;
            ready_flag.store(false, Ordering::Relaxed);
            continue;
        };

        let mut raw_bytes = [0u8; 480 * 4];
        for (i, &s) in frame.iter().enumerate() {
            raw_bytes[i * 4..(i + 1) * 4].copy_from_slice(&s.to_le_bytes());
        }
        if write_packet(stdin, CMD_AUDIO, &raw_bytes).is_err() {
            ready_flag.store(false, Ordering::Relaxed);
            let _ = ch.kill();
            let _ = ch.wait();
            child = None;
            continue;
        }

        match read_packet(stdout) {
            Ok((CMD_AUDIO, infer_us, payload)) if payload.len() >= 480 * 4 => {
                let mut out = [0f32; 480];
                for i in 0..480 {
                    out[i] = f32::from_le_bytes(payload[i * 4..(i + 1) * 4].try_into().unwrap());
                }
                let _ = audio_tx.try_send(out);
                if infer_us > 0 {
                    if let Ok(mut g) = status.lock() {
                        if let RvcStatus::Ready { infer_ms, .. } = &mut *g {
                            *infer_ms = infer_us as f32 / 1000.0;
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(_) => {
                ready_flag.store(false, Ordering::Relaxed);
                let _ = ch.kill();
                let _ = ch.wait();
                child = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_voice_models_finds_flat_nested_and_onnx() {
        let base = std::env::temp_dir().join(format!("av_rvc_scan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("Sponge")).unwrap();
        std::fs::write(base.join("flat_model.onnx"), b"onnx").unwrap();
        std::fs::write(base.join("Sponge").join("sponge_v2.pth"), b"pth").unwrap();
        std::fs::write(base.join("Sponge").join("added_sponge_v2.index"), b"idx").unwrap();

        let models = scan_voice_models(&base);
        assert_eq!(models.len(), 2);
        let onnx = models.iter().find(|m| m.kind == ModelKind::Onnx).unwrap();
        assert_eq!(onnx.name, "flat_model");
        assert!(onnx.index_path.is_none());

        let pth = models.iter().find(|m| m.kind == ModelKind::Pth).unwrap();
        assert_eq!(pth.name, "Sponge/sponge_v2");
        assert!(pth.index_path.is_some());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn process_frame_passthrough_when_disabled_or_idle() {
        let bridge = RvcBridge::start();
        let mut frame = [0.25f32; 480];
        bridge.process_frame(&mut frame, false, 1.0);
        assert!((frame[0] - 0.25).abs() < 1e-6);

        // Even when enabled, if no model is loaded, dry audio passes through untouched.
        bridge.process_frame(&mut frame, true, 1.0);
        assert!((frame[479] - 0.25).abs() < 1e-6);
    }
}
