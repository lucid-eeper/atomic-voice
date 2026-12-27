//! Windows-only mic capture that talks to WASAPI directly:
//!
//! - `Standard`: ordinary shared mode at Windows' default period, with Windows
//!   converting the mic's own rate to 48 kHz. Used instead of cpal because cpal hands
//!   over packets Windows marks "silent" without clearing them, so whatever happens to
//!   be in that buffer reaches the effects (the `wasapi` crate zeroes them).
//! - `LowLatency`: shared mode with the smallest engine period Windows allows
//!   (IAudioClient3). Other apps can still use the mic.
//! - `Exclusive`: the app owns the mic and the driver's smallest period is used.

use crate::engine::{InputMode, SharedInput, Stats};
use crate::ns::SAMPLE_RATE;
use anyhow::{anyhow, bail, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use wasapi::{
    calculate_period_100ns, initialize_mta, DeviceEnumerator, Direction, SampleType, ShareMode, StreamMode,
    TimingMode, WaveFormat,
};

/// Sample decoder for the negotiated format.
#[derive(Clone, Copy)]
enum Fmt {
    F32,
    I32,
    I24,
    I16,
}

impl Fmt {
    fn of(w: &WaveFormat) -> Result<Fmt> {
        let st = w.get_subformat().map_err(|e| anyhow!("{e}"))?;
        Ok(match (st, w.get_bitspersample()) {
            (SampleType::Float, 32) => Fmt::F32,
            (SampleType::Int, 32) => Fmt::I32,
            (SampleType::Int, 24) => Fmt::I24,
            (SampleType::Int, 16) => Fmt::I16,
            (t, b) => bail!("unsupported capture format {t:?} {b}-bit"),
        })
    }
    fn bytes(self) -> usize {
        match self {
            Fmt::F32 | Fmt::I32 => 4,
            Fmt::I24 => 3,
            Fmt::I16 => 2,
        }
    }
    #[inline]
    fn read(self, b: &[u8]) -> f32 {
        match self {
            Fmt::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Fmt::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0,
            Fmt::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8388608.0,
            Fmt::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
        }
    }
}

/// Start capturing from the device with this friendly name. Returns once the
/// stream is running (or failed), with a short description of what was opened.
pub(crate) fn spawn(
    name: &str,
    mode: InputMode,
    st: SharedInput,
    stop: Arc<AtomicBool>,
) -> Result<(JoinHandle<()>, String)> {
    let stats = match st.lock() {
        Ok(g) => g.stats.clone(),
        Err(p) => p.into_inner().stats.clone(),
    };
    capture(name, mode, Some(st), stats, stop)
}

/// Keep the mic running without using its sound, so the plugin on it works for the app also
/// while no other program listens.
pub(crate) fn hold_open(name: &str, stats: Arc<Stats>, stop: Arc<AtomicBool>) -> Result<(JoinHandle<()>, String)> {
    capture(name, InputMode::Standard, None, stats, stop)
}

fn capture(
    name: &str,
    mode: InputMode,
    st: Option<SharedInput>,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
) -> Result<(JoinHandle<()>, String)> {
    let name = name.to_string();
    let (tx, rx) = crossbeam_channel::bounded::<Result<String>>(1);
    let h = thread::Builder::new()
        .name("voice-capture".into())
        .spawn(move || {
            let _ = initialize_mta();
            set_pro_audio_priority();
            let opened = open(&name, mode);
            let (client, capture, event, fmt, ch, desc) = match opened {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let _ = tx.send(Ok(desc));
            let frame_bytes = fmt.bytes() * ch;
            // Room for a few periods; WASAPI never hands over more than its buffer.
            let cap = client.get_buffer_size().unwrap_or(4096) as usize * 4;
            let mut buf = vec![0u8; cap * frame_bytes];
            let mut consec_errs: u32 = 0;
            'outer: while !stop.load(Ordering::Relaxed) {
                if event.wait_for_event(50).is_err() {
                    continue;
                }
                loop {
                    let (frames, _info) = match capture.read_from_device(&mut buf) {
                        Ok(v) => {
                            consec_errs = 0;
                            v
                        }
                        Err(e) => {
                            crate::say!("[capture] {e}");
                            crate::applog::once("error", format!("Mic capture error: {e}"));
                            consec_errs += 1;
                            let es = e.to_string();
                            let fatal = es.contains("0x88890004")
                                || es.contains("DEVICE_INVALIDATED")
                                || es.contains("NOT_RUNNING");
                            if fatal || consec_errs >= 5 {
                                // The engine's mic watch reopens the device.
                                crate::engine::report_input_fault(&stats, format!("mic read failed ({e})"));
                                break 'outer;
                            }
                            break;
                        }
                    };
                    if frames == 0 {
                        break;
                    }
                    let data = &buf[..frames as usize * frame_bytes];
                    if let Some(mut st) = st.as_ref().and_then(|s| s.try_lock().ok()) {
                        st.process_block(frames as usize, ch, |f, c| {
                            let o = f * frame_bytes + c * fmt.bytes();
                            fmt.read(&data[o..o + fmt.bytes()])
                        });
                    }
                    // In exclusive mode there is exactly one packet per event.
                    if mode == InputMode::Exclusive {
                        break;
                    }
                }
            }
            let _ = client.stop_stream();
        })?;
    let desc = rx
        .recv()
        .context("capture thread stopped while opening the mic")??;
    Ok((h, desc))
}

type Opened = (
    wasapi::AudioClient,
    wasapi::AudioCaptureClient,
    wasapi::Handle,
    Fmt,
    usize,
    String,
);

fn open(name: &str, mode: InputMode) -> Result<Opened> {
    let e = |x: wasapi::WasapiError| anyhow!("{x}");
    let enumerator = DeviceEnumerator::new().map_err(e)?;
    let device = find_capture_device(&enumerator, name)?;
    let mut client = device.get_iaudioclient().map_err(e)?;
    let mix = client.get_mixformat().map_err(e)?;
    let channels = mix.get_nchannels() as usize;

    let desc;
    let fmt_used;
    match mode {
        InputMode::LowLatency => {
            if mix.get_samplespersec() != SAMPLE_RATE {
                bail!(
                    "\"{name}\" runs at {} Hz. Set it to 48000 Hz in Windows Sound settings (Properties > Advanced).",
                    mix.get_samplespersec()
                );
            }
            let per = client.get_shared_mode_engine_period(&mix).map_err(e)?;
            client
                .initialize_shared_audio_stream(&mix, TimingMode::Events, per.min)
                .map_err(|x| anyhow!("low-latency mode not available on this device: {x}"))?;
            fmt_used = mix.clone();
            desc = format!(
                "low-latency shared, {} frames ({:.2} ms; Windows default {:.2} ms)",
                per.min,
                per.min as f32 / 48.0,
                per.default as f32 / 48.0
            );
        }
        InputMode::Exclusive => {
            let candidates = [
                (32, 32, SampleType::Float),
                (32, 24, SampleType::Int),
                (32, 32, SampleType::Int),
                (24, 24, SampleType::Int),
                (16, 16, SampleType::Int),
            ];
            // Windows' own refusal (exclusive use turned off for this device, or another app
            // holding it) is hidden by the format search below, so ask once directly.
            let probe = WaveFormat::new(32, 24, SampleType::Int, SAMPLE_RATE as usize, channels, None);
            if let Err(x) = client.is_supported(&probe, ShareMode::Exclusive) {
                let code = format!("{x:?}").to_ascii_uppercase();
                if code.contains("8889000E") || code.contains("8889000A") {
                    bail!(exclusive_reason(name, channels, &code));
                }
            }
            let mut chosen = None;
            let mut last_err = String::new();
            // Windows' shared format can list more channels than the driver offers in
            // exclusive mode (a 2-in interface shown as 4), so also try 2 and 1.
            let mut counts = vec![channels];
            for c in [2usize, 4, 1] {
                if !counts.contains(&c) {
                    counts.push(c);
                }
            }
            'search: for nch in counts {
                for (store, valid, t) in candidates {
                    let want = WaveFormat::new(store, valid, t, SAMPLE_RATE as usize, nch, None);
                    match client.is_supported_exclusive_with_quirks(&want) {
                        Ok(f) => {
                            chosen = Some(f);
                            break 'search;
                        }
                        Err(x) => last_err = x.to_string(),
                    }
                }
            }
            let f = chosen.ok_or_else(|| anyhow!(exclusive_reason(name, channels, &last_err)))?;
            let (_def, min) = client.get_device_period().map_err(e)?;
            let period = client
                .calculate_aligned_period_near(min, Some(128), &f)
                .map_err(e)?;
            let mut used_period = period;
            let res = client.initialize_client(
                &f,
                Direction::Capture,
                StreamMode::EventsExclusive { period_hns: period },
                None,
            );
            if let Err(err) = res {
                // Some USB drivers want a different alignment; retry with the size they suggest.
                let frames = client.get_buffer_size().unwrap_or(0);
                if frames == 0 {
                    bail!(exclusive_hint(name, &err));
                }
                used_period = calculate_period_100ns(frames as i64, SAMPLE_RATE as i64);
                client = device.get_iaudioclient().map_err(e)?;
                client
                    .initialize_client(
                        &f,
                        Direction::Capture,
                        StreamMode::EventsExclusive {
                            period_hns: used_period,
                        },
                        None,
                    )
                    .map_err(|x| anyhow!(exclusive_hint(name, &x)))?;
            }
            desc = format!(
                "exclusive, {}-bit, period {:.2} ms",
                f.get_validbitspersample(),
                used_period as f32 / 10_000.0
            );
            fmt_used = f;
        }
        InputMode::Standard => {
            let want = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE as usize, channels, None);
            client
                .initialize_client(
                    &want,
                    Direction::Capture,
                    StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 },
                    None,
                )
                .map_err(e)?;
            let period_ms = client.get_device_period().map(|(def, _)| def as f32 / 10_000.0).unwrap_or(10.0);
            desc = format!("standard shared, {} Hz -> 48000 Hz, period {period_ms:.1} ms", mix.get_samplespersec());
            fmt_used = want;
        }
        InputMode::Asio => bail!("ASIO opens its own driver"),
    }

    let fmt = Fmt::of(&fmt_used)?;
    let event = client.set_get_eventhandle().map_err(e)?;
    let capture = client.get_audiocaptureclient().map_err(e)?;
    client.start_stream().map_err(e)?;
    Ok((client, capture, event, fmt, fmt_used.get_nchannels() as usize, desc))
}

/// Find a capture device by friendly name (exact, then without Windows' "2- " number,
/// then contains). See [`crate::devices::best_match`].
pub(crate) fn find_capture_device(en: &DeviceEnumerator, name: &str) -> Result<wasapi::Device> {
    find_device(en, Direction::Capture, name)
        .ok_or_else(|| anyhow!("can't find the mic \"{name}\" in Windows' device list"))
}

/// Friendly name of the active mic whose Windows id ends with `id`.
pub(crate) fn name_of_mic(id: &str) -> Option<String> {
    let col = DeviceEnumerator::new().ok()?.get_device_collection(Direction::Capture).ok()?;
    let n = col.get_nbr_devices().ok()?;
    (0..n)
        .filter_map(|i| col.get_device_at_index(i).ok())
        .find(|d| d.get_id().is_ok_and(|have| have.to_ascii_lowercase().ends_with(&id.to_ascii_lowercase())))
        .and_then(|d| d.get_friendlyname().ok())
}

/// The part of a mic's id that names it in Windows' own list, "{...}".
pub(crate) fn id_of_mic(name: &str) -> Option<String> {
    let _ = wasapi::initialize_mta();
    let id = find_device(&DeviceEnumerator::new().ok()?, Direction::Capture, name)?.get_id().ok()?;
    id.rfind('{').map(|at| id[at..].to_string())
}

/// Find an active device of either direction by friendly name.
pub(crate) fn find_device(en: &DeviceEnumerator, dir: Direction, name: &str) -> Option<wasapi::Device> {
    let col = en.get_device_collection(dir).ok()?;
    let n = col.get_nbr_devices().ok()?;
    let mut devs = Vec::new();
    let mut names = Vec::new();
    for i in 0..n {
        if let Ok(d) = col.get_device_at_index(i) {
            names.push(d.get_friendlyname().unwrap_or_default());
            devs.push(d);
        }
    }
    crate::devices::best_match(&names, name).map(|i| devs.swap_remove(i))
}

/// Is this mic muted (or turned all the way down) in Windows' own settings? A muted
/// endpoint delivers exact silence, which no reconnect can fix. Call on an MTA thread.
pub(crate) fn endpoint_muted(name: &str) -> Option<bool> {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::System::Com::CLSCTX_ALL;
    let en = DeviceEnumerator::new().ok()?;
    let dev = find_device(&en, Direction::Capture, name)?;
    let vol: IAudioEndpointVolume = unsafe { dev.as_immdevice().Activate(CLSCTX_ALL, None) }.ok()?;
    let muted = unsafe { vol.GetMute() }.ok()?.as_bool();
    let level = unsafe { vol.GetMasterVolumeLevelScalar() }.unwrap_or(1.0);
    Some(muted || level <= 0.0001)
}

/// Plain-language reason an exclusive open failed, from Windows' error text.
fn exclusive_reason(name: &str, channels: usize, err: &str) -> String {
    let e = err.to_ascii_uppercase();
    if e.contains("8889000E") || e.contains("EXCLUSIVE_MODE_NOT_ALLOWED") {
        format!("Windows is set to block exclusive use of \"{name}\". Turn on \"Allow applications to take exclusive control\" in Sound settings > the mic > Properties > Advanced, or use LOW LATENCY.")
    } else if e.contains("8889000A") || e.contains("DEVICE_IN_USE") {
        format!("Another app is using \"{name}\", so it can't be taken over. Close apps that use the mic (calls, recorders, other audio tools), or use LOW LATENCY.")
    } else {
        format!("\"{name}\" doesn't offer a 48 kHz, {channels}-channel format in exclusive mode ({err}). Use LOW LATENCY instead; it's almost as fast.")
    }
}

fn exclusive_hint(name: &str, err: &wasapi::WasapiError) -> String {
    format!(
        "couldn't open \"{name}\" in exclusive mode ({err}). Close other apps using the mic, or allow \
         exclusive control in Sound settings > the mic > Properties > Advanced, or use Low-latency mode."
    )
}

/// Ask Windows to schedule this thread like a pro-audio thread (MMCSS).
pub(crate) fn set_pro_audio_priority() {
    #[link(name = "avrt")]
    extern "system" {
        fn AvSetMmThreadCharacteristicsW(task: *const u16, index: *mut u32) -> isize;
    }
    let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
    let mut idx = 0u32;
    unsafe {
        AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut idx);
    }
}
