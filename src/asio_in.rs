//! Pure-Rust native Windows ASIO driver enumeration and capture host.
//! Talks directly to Steinberg ASIO COM in-proc servers (`IASIO`) on a
//! dedicated STA thread — zero LLVM/bindgen build dependency required.

use crate::engine::InputState;
use anyhow::{anyhow, bail, Context, Result};
use std::ffi::{c_char, c_void, CStr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE};
use winreg::RegKey;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct AsioChannelInfo {
    channel: i32,
    is_input: i32,
    is_active: i32,
    channel_group: i32,
    sample_type: i32,
    name: [c_char; 32],
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct AsioBufferInfo {
    is_input: i32,
    channel_num: i32,
    buffers: [*mut c_void; 2],
}

#[repr(C, packed(4))]
struct AsioCallbacks {
    buffer_switch: unsafe extern "C" fn(i32, i32),
    sample_rate_did_change: unsafe extern "C" fn(f64),
    asio_message: unsafe extern "C" fn(i32, i32, *mut c_void, *mut f64) -> i32,
    buffer_switch_time_info: unsafe extern "C" fn(*mut c_void, i32, i32) -> *mut c_void,
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<AsioChannelInfo>() == 52);
    assert!(std::mem::size_of::<AsioBufferInfo>() == 24);
    assert!(std::mem::size_of::<AsioCallbacks>() == 32);
};

#[repr(C)]
struct IAsioVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    init: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    get_driver_name: unsafe extern "system" fn(*mut c_void, *mut c_char),
    get_driver_version: unsafe extern "system" fn(*mut c_void) -> i32,
    get_error_message: unsafe extern "system" fn(*mut c_void, *mut c_char),
    start: unsafe extern "system" fn(*mut c_void) -> i32,
    stop: unsafe extern "system" fn(*mut c_void) -> i32,
    get_channels: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_latencies: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32) -> i32,
    get_buffer_size: unsafe extern "system" fn(*mut c_void, *mut i32, *mut i32, *mut i32, *mut i32) -> i32,
    can_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_sample_rate: unsafe extern "system" fn(*mut c_void, *mut f64) -> i32,
    set_sample_rate: unsafe extern "system" fn(*mut c_void, f64) -> i32,
    get_clock_sources: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32) -> i32,
    set_clock_source: unsafe extern "system" fn(*mut c_void, i32) -> i32,
    get_sample_position: unsafe extern "system" fn(*mut c_void, *mut [u32; 2], *mut [u32; 2]) -> i32,
    get_channel_info: unsafe extern "system" fn(*mut c_void, *mut AsioChannelInfo) -> i32,
    create_buffers: unsafe extern "system" fn(*mut c_void, *mut AsioBufferInfo, i32, i32, *mut AsioCallbacks) -> i32,
    dispose_buffers: unsafe extern "system" fn(*mut c_void) -> i32,
    control_panel: unsafe extern "system" fn(*mut c_void) -> i32,
    future: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> i32,
    output_ready: unsafe extern "system" fn(*mut c_void) -> i32,
}

#[repr(C)]
struct IAsio {
    vtbl: *const IAsioVtbl,
}

#[repr(C)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, co_init: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const Guid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> i32;
    fn CLSIDFromString(lpsz: *const u16, pclsid: *mut Guid) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn CreateWindowExW(
        dw_ex_style: u32,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: u32,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        hwnd_parent: isize,
        h_menu: isize,
        h_instance: isize,
        lp_param: *mut c_void,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn PeekMessageW(lp_msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
    fn TranslateMessage(lp_msg: *const c_void) -> i32;
    fn DispatchMessageW(lp_msg: *const c_void) -> isize;
}

const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const PM_REMOVE: u32 = 0x0001;
const ASE_OK: i32 = 0;

struct AsioDriverEntry {
    name: String,
    clsid: String,
}

fn enumerate_entries() -> Vec<AsioDriverEntry> {
    let mut out = Vec::new();
    let Ok(asio_root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\ASIO") else {
        return out;
    };
    let hkcr = RegKey::predef(HKEY_CLASSES_ROOT);
    for key_name in asio_root.enum_keys().flatten() {
        let Ok(sub) = asio_root.open_subkey(&key_name) else { continue; };
        let Ok(clsid) = sub.get_value::<String, _>("CLSID") else { continue; };
        let inproc_path = format!("CLSID\\{clsid}\\InprocServer32");
        let dll_exists = hkcr
            .open_subkey(&inproc_path)
            .and_then(|k| k.get_value::<String, _>(""))
            .map(|p| Path::new(p.trim_matches('"')).exists())
            .unwrap_or(false);
        if !dll_exists {
            continue;
        }
        let desc = sub
            .get_value::<String, _>("Description")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| key_name.clone());
        if !out.iter().any(|e: &AsioDriverEntry| e.name.eq_ignore_ascii_case(&desc)) {
            out.push(AsioDriverEntry { name: desc, clsid });
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// List all installed ASIO driver names whose COM DLL exists on disk.
pub fn list_drivers() -> Vec<String> {
    enumerate_entries().into_iter().map(|e| e.name).collect()
}

struct ActiveContext {
    state: InputState,
    buf_infos: Vec<AsioBufferInfo>,
    sample_types: Vec<i32>,
    active_in: usize,
    buf_size: usize,
}

static ACTIVE_CTX: AtomicPtr<ActiveContext> = AtomicPtr::new(std::ptr::null_mut());
static OPEN_PANEL_REQ: AtomicBool = AtomicBool::new(false);
/// Set by the driver's reset request. Kept outside `ActiveContext` so the driver thread
/// (which holds the context mutably in `buffer_switch`) and the control thread never alias it.
static RESET_REQ: AtomicBool = AtomicBool::new(false);
/// The driver said its sample rate changed (another app, or its own panel).
static RATE_CHANGED: AtomicBool = AtomicBool::new(false);
static ASIO_LOCK: Mutex<()> = Mutex::new(());

#[inline]
unsafe fn decode_sample(sample_type: i32, base: *const c_void, frame: usize) -> f32 {
    if base.is_null() {
        return 0.0;
    }
    match sample_type {
        // ASIOSTInt16LSB = 16
        16 => *(base as *const i16).add(frame) as f32 / 32768.0,
        // ASIOSTInt24LSB = 17 (packed 3 bytes)
        17 => {
            let p = (base as *const u8).add(frame * 3);
            let v = i32::from_le_bytes([0, *p, *p.add(1), *p.add(2)]) >> 8;
            v as f32 / 8388608.0
        }
        // ASIOSTInt32LSB = 18
        18 => *(base as *const i32).add(frame) as f32 / 2147483648.0,
        // ASIOSTInt32LSB16/18/20/24 = 24..27: 32-bit words holding 16/18/20/24-bit values
        24 => *(base as *const i32).add(frame) as f32 / 32768.0,
        25 => *(base as *const i32).add(frame) as f32 / 131072.0,
        26 => *(base as *const i32).add(frame) as f32 / 524288.0,
        27 => *(base as *const i32).add(frame) as f32 / 8388608.0,
        // ASIOSTFloat32LSB = 19
        19 => *(base as *const f32).add(frame),
        // ASIOSTFloat64LSB = 20
        20 => *(base as *const f64).add(frame) as f32,
        // ASIOSTInt16MSB = 0
        0 => {
            let p = (base as *const u8).add(frame * 2);
            i16::from_be_bytes([*p, *p.add(1)]) as f32 / 32768.0
        }
        // ASIOSTInt32MSB = 2
        2 => {
            let p = (base as *const u8).add(frame * 4);
            i32::from_be_bytes([*p, *p.add(1), *p.add(2), *p.add(3)]) as f32 / 2147483648.0
        }
        _ => *(base as *const i32).add(frame) as f32 / 2147483648.0,
    }
}

unsafe extern "C" fn cb_buffer_switch(double_buf_idx: i32, _direct: i32) {
    let ptr = ACTIVE_CTX.load(Ordering::Acquire);
    if ptr.is_null() {
        return;
    }
    let ctx = &mut *ptr;
    let buf_half = if double_buf_idx == 1 { 1 } else { 0 };
    let n_in = ctx.active_in;
    let frames = ctx.buf_size;
    let infos = &ctx.buf_infos;
    let types = &ctx.sample_types;
    ctx.state.process_block(frames, n_in, |f, c| {
        let p = infos[c].buffers[buf_half];
        decode_sample(types[c], p, f)
    });
}

unsafe extern "C" fn cb_buffer_switch_time_info(
    _time_info: *mut c_void,
    double_buf_idx: i32,
    direct: i32,
) -> *mut c_void {
    cb_buffer_switch(double_buf_idx, direct);
    std::ptr::null_mut()
}

unsafe extern "C" fn cb_sample_rate_did_change(_rate: f64) {
    RATE_CHANGED.store(true, Ordering::Release);
}

unsafe extern "C" fn cb_asio_message(
    selector: i32,
    value: i32,
    _message: *mut c_void,
    _opt: *mut f64,
) -> i32 {
    match selector {
        // kAsioSelectorSupported = 1
        1 => match value {
            1 | 2 | 3 | 6 | 7 => 1,
            _ => 0,
        },
        // kAsioEngineVersion = 2
        2 => 2,
        // kAsioResetRequest = 3
        3 => {
            RESET_REQ.store(true, Ordering::Release);
            1
        }
        // kAsioLatenciesChanged = 6 (we said we support it, so acknowledge it)
        6 => 1,
        // kAsioSupportsTimeInfo = 7
        7 => 1,
        _ => 0,
    }
}

fn create_hidden_hwnd() -> isize {
    let cls: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let title: Vec<u16> = "AtomicVoiceAsio\0".encode_utf16().collect();
    unsafe {
        CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
        )
    }
}

fn pump_win32_messages() {
    unsafe {
        let mut msg = std::mem::zeroed::<Msg>();
        while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg as *const Msg as *const c_void);
            DispatchMessageW(&msg as *const Msg as *const c_void);
        }
    }
}

unsafe fn instantiate_driver(clsid_str: &str) -> Result<*mut IAsio> {
    let wide: Vec<u16> = clsid_str.encode_utf16().chain(std::iter::once(0)).collect();
    let mut clsid = std::mem::zeroed::<Guid>();
    let hr = CLSIDFromString(wide.as_ptr(), &mut clsid);
    if hr < 0 {
        bail!("Invalid ASIO CLSID {clsid_str} (0x{hr:08x})");
    }
    let mut raw: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(
        &clsid,
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        &clsid,
        &mut raw,
    );
    if hr < 0 || raw.is_null() {
        bail!("CoCreateInstance failed for ASIO driver (0x{hr:08x})");
    }
    Ok(raw as *mut IAsio)
}

unsafe fn driver_error_str(asio: *mut IAsio) -> String {
    let mut buf = [0i8; 128];
    ((*(*asio).vtbl).get_error_message)(asio as *mut c_void, buf.as_mut_ptr());
    CStr::from_ptr(buf.as_ptr()).to_string_lossy().trim().to_string()
}

fn find_driver_entry(driver_name: &str) -> Result<AsioDriverEntry> {
    let entries = enumerate_entries();
    if entries.is_empty() {
        bail!("No ASIO drivers found in Windows Registry");
    }
    let needle = driver_name.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(entries.into_iter().next().unwrap());
    }
    entries
        .iter()
        .find(|e| e.name.to_lowercase() == needle)
        .or_else(|| entries.iter().find(|e| e.name.to_lowercase().contains(&needle)))
        .map(|e| AsioDriverEntry {
            name: e.name.clone(),
            clsid: e.clsid.clone(),
        })
        .ok_or_else(|| anyhow!("ASIO driver \"{driver_name}\" not found"))
}

/// Request opening the ASIO driver's native control panel (for buffer/sample-rate changes).
pub fn request_control_panel(driver_name: &str) {
    if crate::hands::off() {
        return;
    }
    if !ACTIVE_CTX.load(Ordering::Acquire).is_null() {
        OPEN_PANEL_REQ.store(true, Ordering::Release);
        return;
    }
    let name = driver_name.to_string();
    let _ = thread::Builder::new()
        .name("voice-asio-panel".into())
        .spawn(move || {
            let _guard = ASIO_LOCK.lock();
            if let Ok(entry) = find_driver_entry(&name) {
                unsafe {
                    let _ = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
                    let hwnd = create_hidden_hwnd();
                    if let Ok(asio) = instantiate_driver(&entry.clsid) {
                        let vtbl = &*(*asio).vtbl;
                        if (vtbl.init)(asio as *mut c_void, hwnd as *mut c_void) != 0 {
                            let _ = (vtbl.control_panel)(asio as *mut c_void);
                            for _ in 0..40 {
                                pump_win32_messages();
                                thread::sleep(std::time::Duration::from_millis(25));
                            }
                        }
                        (vtbl.release)(asio as *mut c_void);
                    }
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    CoUninitialize();
                }
            }
        });
}

/// Start native ASIO capture on a dedicated STA thread.
pub(crate) fn spawn(
    driver_name: &str,
    requested_buf: Option<u32>,
    st: InputState,
    stop: Arc<AtomicBool>,
) -> Result<(JoinHandle<()>, String)> {
    let entry = find_driver_entry(driver_name)?;
    let (tx, rx) = crossbeam_channel::bounded::<Result<String>>(1);

    let handle = thread::Builder::new()
        .name("voice-asio".into())
        .spawn(move || {
            let _guard = ASIO_LOCK.lock();
            unsafe {
                let _ = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
                let hwnd = create_hidden_hwnd();
                let asio = match instantiate_driver(&entry.clsid) {
                    Ok(a) => a,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        if hwnd != 0 {
                            DestroyWindow(hwnd);
                        }
                        CoUninitialize();
                        return;
                    }
                };
                let vtbl = &*(*asio).vtbl;
                if (vtbl.init)(asio as *mut c_void, hwnd as *mut c_void) == 0 {
                    let msg = driver_error_str(asio);
                    let _ = tx.send(Err(anyhow!("ASIO init failed for {}: {}", entry.name, msg)));
                    (vtbl.release)(asio as *mut c_void);
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    CoUninitialize();
                    return;
                }

                let mut sr = 0.0f64;
                let _ = (vtbl.get_sample_rate)(asio as *mut c_void, &mut sr);
                if (sr - 48_000.0).abs() > 1.0 {
                    let _ = (vtbl.set_sample_rate)(asio as *mut c_void, 48_000.0);
                    let _ = (vtbl.get_sample_rate)(asio as *mut c_void, &mut sr);
                }
                if (sr - 48_000.0).abs() > 1.0 {
                    let _ = tx.send(Err(anyhow!(
                        "{} is at {sr:.0} Hz. Open the ASIO panel or your audio interface's own app and set the sample rate to 48000 Hz.",
                        entry.name
                    )));
                    (vtbl.release)(asio as *mut c_void);
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    CoUninitialize();
                    return;
                }

                let (mut num_in, mut num_out) = (0i32, 0i32);
                if (vtbl.get_channels)(asio as *mut c_void, &mut num_in, &mut num_out) != ASE_OK || num_in < 1 {
                    let _ = tx.send(Err(anyhow!("{} reported no ASIO input channels", entry.name)));
                    (vtbl.release)(asio as *mut c_void);
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    CoUninitialize();
                    return;
                }

                let (mut min_b, mut max_b, mut pref_b, mut gran) = (0i32, 0i32, 0i32, 0i32);
                if (vtbl.get_buffer_size)(asio as *mut c_void, &mut min_b, &mut max_b, &mut pref_b, &mut gran) != ASE_OK {
                    pref_b = 128;
                    min_b = 32;
                    max_b = 2048;
                }
                let mut buf_size = requested_buf
                    .map(|b| (b as i32).clamp(min_b.max(16), max_b.max(min_b.max(16))))
                    .unwrap_or(pref_b.max(16));
                if gran == -1 {
                    let mut p2 = min_b.max(16);
                    while p2 * 2 <= buf_size && p2 * 2 <= max_b {
                        p2 *= 2;
                    }
                    buf_size = p2;
                } else if gran > 0 {
                    let steps = ((buf_size - min_b) / gran).max(0);
                    buf_size = (min_b + steps * gran).clamp(min_b, max_b);
                }

                let active_in = (num_in as usize).clamp(1, 8);
                let mut sample_types = Vec::with_capacity(active_in);
                let mut buf_infos = Vec::with_capacity(active_in + 2);
                for ch in 0..active_in {
                    let mut ci = AsioChannelInfo {
                        channel: ch as i32,
                        is_input: 1,
                        is_active: 0,
                        channel_group: 0,
                        sample_type: 18,
                        name: [0; 32],
                    };
                    let _ = (vtbl.get_channel_info)(asio as *mut c_void, &mut ci);
                    sample_types.push(ci.sample_type);
                    buf_infos.push(AsioBufferInfo {
                        is_input: 1,
                        channel_num: ch as i32,
                        buffers: [std::ptr::null_mut(); 2],
                    });
                }

                let mut callbacks = AsioCallbacks {
                    buffer_switch: cb_buffer_switch,
                    sample_rate_did_change: cb_sample_rate_did_change,
                    asio_message: cb_asio_message,
                    buffer_switch_time_info: cb_buffer_switch_time_info,
                };

                let mut err = (vtbl.create_buffers)(
                    asio as *mut c_void,
                    buf_infos.as_mut_ptr(),
                    active_in as i32,
                    buf_size,
                    &mut callbacks,
                );
                if err != ASE_OK && num_out > 0 {
                    let out_n = (num_out as usize).min(2);
                    for ch in 0..out_n {
                        buf_infos.push(AsioBufferInfo {
                            is_input: 0,
                            channel_num: ch as i32,
                            buffers: [std::ptr::null_mut(); 2],
                        });
                    }
                    err = (vtbl.create_buffers)(
                        asio as *mut c_void,
                        buf_infos.as_mut_ptr(),
                        (active_in + out_n) as i32,
                        buf_size,
                        &mut callbacks,
                    );
                }
                if err != ASE_OK {
                    let msg = driver_error_str(asio);
                    let _ = tx.send(Err(anyhow!("ASIO create_buffers failed ({err}): {msg}")));
                    (vtbl.release)(asio as *mut c_void);
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    CoUninitialize();
                    return;
                }

                crate::say!(
                    "[asio] {}: {num_in} in / {num_out} out, buffer {buf_size} (min {min_b}, max {max_b}, preferred {pref_b}, step {gran}), sample types {:?}",
                    entry.name, sample_types
                );
                crate::applog::event(
                    "device",
                    format!("ASIO {}: {num_in} in / {num_out} out, buffer {buf_size} (min {min_b}, max {max_b}, preferred {pref_b}, step {gran}), sample types {:?}", entry.name, sample_types),
                );
                // The control loop below only touches this, never `ctx`, while the driver runs.
                let stats = st.stats.clone();
                RESET_REQ.store(false, Ordering::Relaxed);
                RATE_CHANGED.store(false, Ordering::Relaxed);
                let mut ctx = Box::new(ActiveContext {
                    state: st,
                    buf_infos,
                    sample_types,
                    active_in,
                    buf_size: buf_size as usize,
                });
                ACTIVE_CTX.store(&mut *ctx as *mut ActiveContext, Ordering::Release);

                if (vtbl.start)(asio as *mut c_void) != ASE_OK {
                    let msg = driver_error_str(asio);
                    ACTIVE_CTX.store(std::ptr::null_mut(), Ordering::Release);
                    let _ = (vtbl.dispose_buffers)(asio as *mut c_void);
                    (vtbl.release)(asio as *mut c_void);
                    if hwnd != 0 {
                        DestroyWindow(hwnd);
                    }
                    CoUninitialize();
                    let _ = tx.send(Err(anyhow!("ASIO start failed: {msg}")));
                    return;
                }

                let desc = format!("ASIO {active_in} ch, 48000 Hz, buffer {buf_size}");
                let _ = tx.send(Ok(desc));

                while !stop.load(Ordering::Relaxed) {
                    pump_win32_messages();
                    if OPEN_PANEL_REQ.swap(false, Ordering::AcqRel) {
                        let _ = (vtbl.control_panel)(asio as *mut c_void);
                    }
                    if RESET_REQ.swap(false, Ordering::AcqRel) {
                        // Settings changed in the driver (buffer, sample rate, FlexASIO.toml):
                        // the app restarts the mic so they take effect.
                        stats.driver_reset.store(true, Ordering::Relaxed);
                    }
                    if RATE_CHANGED.swap(false, Ordering::AcqRel) {
                        // At any other rate the voice would be too slow or too fast. Opening the
                        // driver again sets 48 kHz back.
                        let mut now = 48_000.0f64;
                        let _ = (vtbl.get_sample_rate)(asio as *mut c_void, &mut now);
                        if (now - 48_000.0).abs() > 1.0 {
                            crate::engine::report_input_fault(&stats, format!("the interface changed to {now:.0} Hz"));
                        }
                    }
                    thread::sleep(std::time::Duration::from_millis(15));
                }

                let _ = (vtbl.stop)(asio as *mut c_void);
                ACTIVE_CTX.store(std::ptr::null_mut(), Ordering::Release);
                let _ = (vtbl.dispose_buffers)(asio as *mut c_void);
                (vtbl.release)(asio as *mut c_void);
                if hwnd != 0 {
                    DestroyWindow(hwnd);
                }
                CoUninitialize();
            }
        })?;

    let desc = rx
        .recv()
        .context("ASIO capture thread stopped while opening driver")??;
    Ok((handle, desc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asio_registry_enumeration_does_not_panic() {
        let drivers = list_drivers();
        // Should cleanly return installed ASIO drivers (or empty Vec if none installed)
        for d in &drivers {
            assert!(!d.trim().is_empty());
        }
    }
}
