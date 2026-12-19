//! Windows-only WASAPI Exclusive render output for VB-Cable (`CABLE Input`).
//!
//! Bypassing the Windows Audio Engine mixer (`audiosrv`) prevents Windows Process
//! Loopback (used by Discord Entire Screen Share) from capturing the processed mic,
//! and cuts output buffering down to a single ~2.67 ms driver period.

use crate::engine::{peak_hold, DriftResampler, Stats};
use crate::ns::SAMPLE_RATE;
use anyhow::{anyhow, bail, Context, Result};
use rtrb::Consumer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use wasapi::{
    calculate_period_100ns, initialize_mta, DeviceEnumerator, Direction, SampleType, StreamMode,
    WaveFormat,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            (t, b) => bail!("unsupported render format {t:?} {b}-bit"),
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
    fn write(self, v: f32, out: &mut [u8]) {
        let v = v.clamp(-1.0, 1.0);
        match self {
            Fmt::F32 => out.copy_from_slice(&v.to_le_bytes()),
            Fmt::I32 => {
                let s = (v * 2_147_483_647.0) as i32;
                out.copy_from_slice(&s.to_le_bytes());
            }
            Fmt::I24 => {
                let s = (v * 8_388_607.0) as i32;
                let b = s.to_le_bytes();
                out[0] = b[0];
                out[1] = b[1];
                out[2] = b[2];
            }
            Fmt::I16 => {
                let s = (v * 32_767.0) as i16;
                out.copy_from_slice(&s.to_le_bytes());
            }
        }
    }
}

/// Start rendering to `name` in WASAPI Exclusive event-driven mode.
/// On failure, returns `(error, rx)` so the caller can fall back to shared `cpal`.
pub(crate) fn spawn(
    name: &str,
    rx: Consumer<f32>,
    target: usize,
    stats: Arc<Stats>,
    stop: Arc<AtomicBool>,
) -> std::result::Result<(JoinHandle<()>, String), (anyhow::Error, Consumer<f32>)> {
    let name_owned = name.to_string();
    let (tx, ready_rx) = crossbeam_channel::bounded::<std::result::Result<String, (anyhow::Error, Consumer<f32>)>>(1);
    let rx_slot = Arc::new(std::sync::Mutex::new(Some(rx)));
    let rx_slot_thread = rx_slot.clone();

    let handle = match thread::Builder::new()
        .name("voice-cable-out".into())
        .spawn(move || {
            let mut rx = rx_slot_thread.lock().unwrap().take().expect("rx");
            let _ = initialize_mta();
            set_pro_audio_priority();
            let opened = open(&name_owned);
            let (client, render, event, fmt, channels, buf_frames, desc) = match opened {
                Ok(v) => v,
                Err(e) => {
                    let _ = tx.send(Err((e, rx)));
                    return;
                }
            };
            let _ = tx.send(Ok(desc));

            let frame_bytes = fmt.bytes() * channels;
            let sample_bytes = fmt.bytes();
            let mut buf = vec![0u8; buf_frames * frame_bytes];
            let mut resampler = DriftResampler::new();
            let mut write_errs: u32 = 0;

            while !stop.load(Ordering::Relaxed) {
                if event.wait_for_event(50).is_err() {
                    continue;
                }
                let frames = buf_frames;
                let (dropped, underrun, peak, rms) = resampler.read_block(&mut rx, frames, target, |f, v| {
                    let base = f * frame_bytes;
                    for c in 0..channels {
                        let off = base + c * sample_bytes;
                        fmt.write(v, &mut buf[off..off + sample_bytes]);
                    }
                });
                if dropped > 0 {
                    stats.cable_dropped.fetch_add(dropped, Ordering::Relaxed);
                }
                if underrun {
                    stats.cable_underruns.fetch_add(1, Ordering::Relaxed);
                }
                peak_hold(&stats.output_peak, peak);
                stats.output_rms.set(rms);
                stats.cable_fill.store(rx.slots() as u64, Ordering::Relaxed);
                stats.cable_fill_min.fetch_min(rx.slots() as u64, Ordering::Relaxed);
                stats.cable_cb_frames.store(frames as u64, Ordering::Relaxed);

                match render.write_to_device(&buf, None) {
                    Ok(()) => write_errs = 0,
                    Err(e) => {
                        write_errs += 1;
                        // A removed or reset device fails on every event: report it once
                        // and stop, instead of logging hundreds of errors a second.
                        if write_errs == 1 || write_errs >= 200 {
                            eprintln!("[cable-excl] write error: {e}");
                            crate::applog::once("error", format!("Virtual mic (exclusive) write error: {e}"));
                        }
                        if write_errs >= 200 {
                            if let Ok(mut g) = stats.stream_error.lock() {
                                if g.is_none() {
                                    *g = Some(format!("Virtual mic output stopped ({e})"));
                                }
                            }
                            break;
                        }
                    }
                }
            }
            let _ = client.stop_stream();
        }) {
        Ok(h) => h,
        Err(e) => {
            let rx = rx_slot.lock().unwrap().take().expect("rx");
            return Err((anyhow!("spawning cable output thread: {e}"), rx));
        }
    };

    match ready_rx.recv() {
        Ok(Ok(desc)) => Ok((handle, desc)),
        Ok(Err((e, rx_back))) => {
            let _ = handle.join();
            Err((e, rx_back))
        }
        Err(_) => {
            let _ = handle.join();
            bail_unreachable_rx()
        }
    }
}

fn bail_unreachable_rx() -> ! {
    unreachable!("cable-out thread exited before returning Consumer")
}

type Opened = (
    wasapi::AudioClient,
    wasapi::AudioRenderClient,
    wasapi::Handle,
    Fmt,
    usize,
    usize,
    String,
);

fn open(name: &str) -> Result<Opened> {
    let e = |x: wasapi::WasapiError| anyhow!("{x}");
    let enumerator = DeviceEnumerator::new().map_err(e)?;
    let device = find_render_device(&enumerator, name)?;
    let mut client = device.get_iaudioclient().map_err(e)?;
    let mix = client.get_mixformat().map_err(e)?;
    let channels = (mix.get_nchannels() as usize).max(1);

    let candidates = [
        (32, 32, SampleType::Float),
        (32, 24, SampleType::Int),
        (32, 32, SampleType::Int),
        (24, 24, SampleType::Int),
        (16, 16, SampleType::Int),
    ];
    let mut chosen = None;
    for (store, valid, t) in candidates {
        let want = WaveFormat::new(store, valid, t, SAMPLE_RATE as usize, channels, None);
        if let Ok(f) = client.is_supported_exclusive_with_quirks(&want) {
            chosen = Some(f);
            break;
        }
    }
    let f = chosen.ok_or_else(|| {
        anyhow!("\"{name}\" does not accept 48 kHz in exclusive mode")
    })?;

    let (def, min) = client.get_device_period().map_err(e)?;
    let period = client
        .calculate_aligned_period_near(def, Some(128), &f)
        .map_err(e)?;
    let res = client.initialize_client(
        &f,
        Direction::Render,
        StreamMode::EventsExclusive { period_hns: period },
        None,
    );
    if let Err(err) = res {
        let fallback_period = client
            .calculate_aligned_period_near(min, Some(128), &f)
            .ok()
            .filter(|&p| p != period);
        let aligned = if let Some(p) = fallback_period {
            p
        } else {
            let frames = client.get_buffer_size().unwrap_or(0);
            if frames == 0 {
                return Err(err).context("initializing exclusive render stream");
            }
            calculate_period_100ns(frames as i64, SAMPLE_RATE as i64)
        };
        client = device.get_iaudioclient().map_err(e)?;
        client
            .initialize_client(
                &f,
                Direction::Render,
                StreamMode::EventsExclusive {
                    period_hns: aligned,
                },
                None,
            )
            .map_err(e)?;
    }

    let fmt = Fmt::of(&f)?;
    let ch = f.get_nchannels() as usize;
    let buf_frames = client.get_buffer_size().map_err(e)? as usize;
    let event = client.set_get_eventhandle().map_err(e)?;
    let render = client.get_audiorenderclient().map_err(e)?;

    // Pre-fill one silent period before starting the exclusive render stream.
    let silence = vec![0u8; buf_frames * fmt.bytes() * ch];
    render.write_to_device(&silence, None).map_err(e)?;
    client.start_stream().map_err(e)?;

    let desc = format!(
        "exclusive, {}-bit, {} frames ({:.2} ms)",
        f.get_validbitspersample(),
        buf_frames,
        buf_frames as f32 / 48.0
    );
    Ok((client, render, event, fmt, ch, buf_frames, desc))
}

fn find_render_device(en: &DeviceEnumerator, name: &str) -> Result<wasapi::Device> {
    let col = en
        .get_device_collection(Direction::Render)
        .map_err(|e| anyhow!("{e}"))?;
    let n = col.get_nbr_devices().map_err(|e| anyhow!("{e}"))?;
    let mut partial = None;
    let want = name.to_lowercase();
    for i in 0..n {
        let d = col.get_device_at_index(i).map_err(|e| anyhow!("{e}"))?;
        let f = d.get_friendlyname().unwrap_or_default();
        if f == name {
            return Ok(d);
        }
        let fl = f.to_lowercase();
        if partial.is_none() && (fl.contains(&want) || want.contains(&fl)) {
            partial = Some(d);
        }
    }
    partial.ok_or_else(|| anyhow!("can't find the output \"{name}\" in Windows' device list"))
}

fn set_pro_audio_priority() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_write_encodes_all_sample_formats() {
        let mut b4 = [0u8; 4];
        Fmt::F32.write(0.5, &mut b4);
        assert!((f32::from_le_bytes(b4) - 0.5).abs() < 1e-6);

        Fmt::I32.write(-1.0, &mut b4);
        assert_eq!(i32::from_le_bytes(b4), i32::MIN);

        let mut b3 = [0u8; 3];
        Fmt::I24.write(1.0, &mut b3);
        let v24 = i32::from_le_bytes([0, b3[0], b3[1], b3[2]]) >> 8;
        assert_eq!(v24, 8_388_607);

        let mut b2 = [0u8; 2];
        Fmt::I16.write(0.5, &mut b2);
        assert!((i16::from_le_bytes(b2) as f32 / 32_767.0 - 0.5).abs() < 1e-4);
    }
}
