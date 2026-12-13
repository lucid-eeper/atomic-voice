//! Phase 0 measurement: how much delay does VB-Cable add?
//!
//! Plays short clicks into "CABLE Input", records "CABLE Output", and compares
//! the time each click was played with the time it was captured, using the
//! timestamps Windows gives each audio buffer.

use crate::devices::{self, Backend};
use crate::ns::SAMPLE_RATE;
use anyhow::{bail, Result};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use crossbeam_channel::{unbounded, Sender};
use std::time::Duration;

const CLICK_EVERY: usize = SAMPLE_RATE as usize / 2; // 0.5 s
const CLICK_LEN: usize = 48; // 1 ms burst
const THRESHOLD: f32 = 0.2;

pub fn cable_delay(backend: Backend, out_name: &str, in_name: &str, clicks: usize) -> Result<()> {
    let host = devices::host(backend)?;
    let out_dev = devices::find(&host, out_name, false)?;
    let in_dev = devices::find(&host, in_name, true)?;
    let out_sup = devices::pick_config(&out_dev, false)?;
    let in_sup = devices::pick_config(&in_dev, true)?;
    let out_cfg = devices::stream_config(&out_sup, None);
    let in_cfg = devices::stream_config(&in_sup, None);

    println!(
        "Measuring: {} -> {}",
        devices::device_name(&out_dev),
        devices::device_name(&in_dev)
    );

    let (play_tx, play_rx) = unbounded::<u128>();
    let (cap_tx, cap_rx) = unbounded::<u128>();

    let out_stream = match out_sup.sample_format() {
        SampleFormat::F32 => out_stream::<f32>(&out_dev, &out_cfg, play_tx)?,
        SampleFormat::I16 => out_stream::<i16>(&out_dev, &out_cfg, play_tx)?,
        SampleFormat::I32 => out_stream::<i32>(&out_dev, &out_cfg, play_tx)?,
        f => bail!("unsupported output format {f:?}"),
    };
    let in_stream = match in_sup.sample_format() {
        SampleFormat::F32 => in_stream::<f32>(&in_dev, &in_cfg, cap_tx)?,
        SampleFormat::I16 => in_stream::<i16>(&in_dev, &in_cfg, cap_tx)?,
        SampleFormat::I32 => in_stream::<i32>(&in_dev, &in_cfg, cap_tx)?,
        f => bail!("unsupported input format {f:?}"),
    };
    in_stream.play()?;
    out_stream.play()?;

    let mut plays: Vec<u128> = Vec::new();
    let mut delays_ms: Vec<f64> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs_f32(clicks as f32 * 0.5 + 3.0);
    while delays_ms.len() < clicks && std::time::Instant::now() < deadline {
        while let Ok(t) = play_rx.try_recv() {
            plays.push(t);
        }
        match cap_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(c) => {
                while let Ok(t) = play_rx.try_recv() {
                    plays.push(t);
                }
                // Match with the latest click played before this capture.
                if let Some(&p) = plays.iter().rev().find(|&&p| p <= c) {
                    let d = (c - p) as f64 / 1e6;
                    if d < 400.0 {
                        delays_ms.push(d);
                        println!("  click {:>2}: {:.1} ms", delays_ms.len(), d);
                    }
                }
            }
            Err(_) => continue,
        }
    }
    drop(in_stream);
    drop(out_stream);

    if delays_ms.is_empty() {
        bail!("no clicks came back. Check the device names and that VB-Cable is not muted.");
    }
    delays_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = delays_ms[delays_ms.len() / 2];
    let avg = delays_ms.iter().sum::<f64>() / delays_ms.len() as f64;
    println!(
        "\nVB-Cable delay over {} clicks: median {:.1} ms, average {:.1} ms, min {:.1} ms, max {:.1} ms",
        delays_ms.len(),
        median,
        avg,
        delays_ms[0],
        delays_ms[delays_ms.len() - 1]
    );
    println!("(Includes the playback and recording buffers of the test streams themselves.)");
    Ok(())
}

fn out_stream<T>(dev: &cpal::Device, cfg: &StreamConfig, tx: Sender<u128>) -> Result<cpal::Stream>
where
    T: SizedSample + Sample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let sr = cfg.sample_rate as u128;
    let mut pos: usize = 0;
    Ok(dev.build_output_stream::<T, _, _>(
        cfg.clone(),
        move |out: &mut [T], info| {
            let t0 = info.timestamp().playback.as_nanos();
            for f in 0..out.len() / ch {
                let phase = pos % CLICK_EVERY;
                let v = if phase < CLICK_LEN { 0.5 } else { 0.0 };
                if phase == 0 {
                    let _ = tx.send(t0 + (f as u128) * 1_000_000_000 / sr);
                }
                for c in 0..ch {
                    out[f * ch + c] = T::from_sample(v);
                }
                pos += 1;
            }
        },
        |e| eprintln!("[measure out] {e}"),
        None,
    )?)
}

fn in_stream<T>(dev: &cpal::Device, cfg: &StreamConfig, tx: Sender<u128>) -> Result<cpal::Stream>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let sr = cfg.sample_rate as u128;
    let mut quiet_for: usize = usize::MAX;
    Ok(dev.build_input_stream::<T, _, _>(
        cfg.clone(),
        move |data: &[T], info| {
            let t0 = info.timestamp().capture.as_nanos();
            for f in 0..data.len() / ch {
                let v: f32 = data[f * ch].to_sample::<f32>();
                if v.abs() > THRESHOLD {
                    if quiet_for > CLICK_EVERY / 2 {
                        let _ = tx.send(t0 + (f as u128) * 1_000_000_000 / sr);
                    }
                    quiet_for = 0;
                } else {
                    quiet_for = quiet_for.saturating_add(1);
                }
            }
        },
        |e| eprintln!("[measure in] {e}"),
        None,
    )?)
}
