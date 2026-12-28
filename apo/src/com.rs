//! The plugin as Windows sees it: a COM object the audio engine creates, sets up and calls.
//!
//! The engine makes its effects *aggregated*: the object lives inside one of the engine's own,
//! and its public interfaces hand all questions about identity to that outer object. The
//! `implement` macro of windows-rs cannot do that, so the tables are written out here.
//!
//! The engine never calls the set-up functions while `APOProcess` runs, and `APOProcess` must not
//! allocate, lock or wait. No panic may leave this file: it would end Windows' audio engine.

use crate::link::PluginEnd;
use crate::keep::Watch;
use crate::media::{self, FLOAT};
use crate::player::{Player, MAX_CHANNELS};
use crate::room::{Room, Settings};
use crate::shared::Shared;
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::mem::offset_of;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, S_FALSE, S_OK};
use windows::Win32::Media::Audio::Apo::*;
use windows::Win32::System::Com::{CoTaskMemAlloc, IClassFactory, IClassFactory_Impl};
use windows_core::{implement, IUnknown, IUnknown_Vtbl, Interface, Ref, BOOL, GUID, HRESULT};

/// `{C2C6A4F1-6E0B-4D0C-9A53-7D1E5B8F2A94}`. Never change it: installed PCs refer to it.
pub const CLSID: GUID = GUID::from_u128(0xC2C6A4F1_6E0B_4D0C_9A53_7D1E5B8F2A94);

/// The headphone effect. Never change it either.
pub const PHONES: GUID = GUID::from_u128(0x7B1F0C5E_2D64_4E8B_A7C9_16E3D05B4F38);

/// 3D sound for headphones whose driver brings a list of effects: stands ahead of the maker's
/// ones, where a game's 7.1 is still whole, and hands them stereo. Never change it either.
pub const ROOM: GUID = GUID::from_u128(0x3D9A64B2_81F7_4C35_9E0D_52B8C61F7A49);

/// Windows asks an effect which format it would rather get, and offers apps that one.
#[repr(C)]
struct PreferredVtbl {
    base__: IUnknown_Vtbl,
    input: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
    output: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}
/// IAudioProcessingObjectPreferredFormatSupport, from audioengineextensionapo.idl.
const PREFERRED_IID: GUID = GUID::from_u128(0x51CBD3C4_F1F3_4D2F_A0E1_7E9C4DD0FEB3);

/// The effects in this DLL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Mic,
    Phones,
    Room,
}

/// A note for a trial; nothing in the DLL that ships.
macro_rules! note {
    ($($text:tt)*) => {
        #[cfg(feature = "trace")]
        crate::trace::say(&format!($($text)*));
    };
}

/// The shared memory, kept for as long as the engine keeps this DLL: a mute must outlast streams.
static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
/// The stream that talks to the app, 0 for none. The newest one wins, because Windows may start
/// the next before it ends the last; the other passes the mic on untouched, or stays silent
/// while the mic is muted.
static OWNER: AtomicU32 = AtomicU32::new(0);
static LAST_ID: AtomicU32 = AtomicU32::new(0);
/// The link hit a bug: plain mic from here on, until Windows loads the plugin again.
static BROKEN: AtomicBool = AtomicBool::new(false);

fn shared() -> Option<Arc<Shared>> {
    let mut slot = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let made = Shared::create();
        note!("shared memory: {}", crate::trace::show(made.as_ref().map_err(Clone::clone)));
        *slot = made.ok().map(Arc::new);
    }
    slot.clone()
}

struct Linked {
    shared: Arc<Shared>,
    id: u32,
    /// Only `None` while being dropped.
    end: Option<PluginEnd>,
}

impl Linked {
    fn new(rate: u32, period: usize) -> Option<Linked> {
        let shared = shared()?;
        let end = PluginEnd::new(shared.block(), rate, period)?;
        let id = LAST_ID.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1);
        OWNER.store(id, Ordering::Release);
        shared.wake();
        Some(Linked { shared, id, end: Some(end) })
    }

    /// One block. Never blocks, never allocates.
    fn run(&mut self, sound: &mut [f32], channels: usize) {
        let block = self.shared.block();
        if !BROKEN.load(Ordering::Relaxed) {
            let back = OWNER.compare_exchange(0, self.id, Ordering::AcqRel, Ordering::Relaxed).is_ok();
            if back || OWNER.load(Ordering::Relaxed) == self.id {
                let Some(end) = &mut self.end else { return };
                let done = catch_unwind(AssertUnwindSafe(|| {
                    if back {
                        // The newer stream is over: this one speaks to the app again.
                        end.restart(block);
                    }
                    end.process_frames(block, sound, channels);
                }));
                self.shared.wake();
                if done.is_ok() {
                    return;
                }
                // A bug, not a reason to take the PC's sound down.
                BROKEN.store(true, Ordering::Relaxed);
                sound.fill(0.0);
                return;
            }
        }
        if block.mode.load(Ordering::Relaxed) == crate::block::mode::MUTED {
            sound.fill(0.0);
        }
    }
}

impl Drop for Linked {
    fn drop(&mut self) {
        if let Some(end) = self.end.take() {
            end.end(self.shared.block());
        }
        let _ = OWNER.compare_exchange(self.id, 0, Ordering::AcqRel, Ordering::Relaxed);
        self.shared.wake();
    }
}

/// The headphone effect for one stream.
struct Phones {
    player: Player,
    /// `None` when the settings can't be reached: the plain sound then.
    watch: Option<Watch>,
    /// Frames of silence in a row, up to `rest`.
    quiet: usize,
    /// After this many the tails are gone and the effect rests.
    rest: usize,
    broken: bool,
}

impl Phones {
    fn new(rate: u32, channels: usize) -> Option<Phones> {
        if channels > MAX_CHANNELS {
            return None;
        }
        let (sound, watch) = match Watch::new(rate as f32) {
            Ok((s, w)) => (s, Some(w)),
            Err(_e) => {
                note!("headphone settings: {_e}");
                (crate::sound::Sound { on: false, ..Default::default() }, None)
            }
        };
        Some(Phones { player: Player::new(rate as f32, channels, &sound), watch, quiet: 0, rest: rate as usize, broken: false })
    }

    /// One block; `silent` when Windows says it holds nothing. False when silence went out.
    /// Never blocks, never allocates.
    fn run(&mut self, sound: &mut [f32], frames: usize, silent: bool) -> bool {
        self.quiet = if silent { self.quiet.saturating_add(frames) } else { 0 };
        if self.quiet > self.rest || self.broken {
            return !silent;
        }
        let done = catch_unwind(AssertUnwindSafe(|| {
            if let Some((sound, headroom)) = self.watch.as_mut().and_then(Watch::news) {
                self.player.set(&sound, headroom);
            }
            self.player.run(sound);
        }));
        if done.is_err() {
            // A bug, not a reason to take the PC's sound down: plain sound from the next block on.
            self.broken = true;
            sound.fill(0.0);
        }
        true
    }
}

/// The 3D effect for one stream: any channels in, two out.
struct Around {
    /// `None` for sound without a left and a right.
    room: Option<Room>,
    watch: Option<Watch>,
    channels: usize,
    /// The input is copied here, as the output may lie in the same place.
    input: Vec<f32>,
    quiet: usize,
    rest: usize,
    broken: bool,
}

impl Around {
    fn new(rate: u32, channels: usize, mask: u32, frames: usize) -> Option<Around> {
        let (want, watch) = match Watch::new(rate as f32) {
            Ok((s, w)) => (s.room(), Some(w)),
            Err(_e) => {
                note!("3D settings: {_e}");
                (Settings { on: false, head: 0, stereo: false }, None)
            }
        };
        let mask = if mask == 0 { places(channels as u32) } else { mask };
        Some(Around { room: Room::new(rate as f32, channels, mask, want), watch, channels, input: vec![0.0; frames * channels], quiet: 0, rest: rate as usize, broken: false })
    }

    /// One block; no `source` for silence. False when silence went out. Never blocks, never allocates.
    ///
    /// SAFETY: `source` holds `frames` frames of the stream, and no more than it was made for.
    unsafe fn run(&mut self, source: Option<*const f32>, out: &mut [f32], frames: usize) -> bool {
        self.quiet = if source.is_none() { self.quiet.saturating_add(frames) } else { 0 };
        if self.quiet > self.rest {
            out.fill(0.0);
            return false;
        }
        let input = &mut self.input[..frames * self.channels];
        match source {
            Some(s) => std::ptr::copy_nonoverlapping(s, input.as_mut_ptr(), input.len()),
            None => input.fill(0.0),
        }
        let n = self.channels;
        if let (Some(room), false) = (&mut self.room, self.broken) {
            let done = catch_unwind(AssertUnwindSafe(|| {
                if let Some((sound, _)) = self.watch.as_mut().and_then(Watch::news) {
                    room.set(sound.room());
                }
                room.run(input, out);
            }));
            if done.is_err() {
                // A bug, not a reason to take the PC's sound down: the first two channels from here on.
                self.broken = true;
                out.fill(0.0);
            }
            return true;
        }
        for (f, o) in input.chunks_exact(n).zip(out.chunks_exact_mut(2)) {
            (o[0], o[1]) = (f[0], f[1.min(n - 1)]);
        }
        true
    }
}

/// What the effect does while a stream is locked.
#[derive(Default)]
enum Work {
    /// Nothing: the sound passes as it is.
    #[default]
    Plain,
    Mic(Box<Linked>),
    Phones(Box<Phones>),
    Room(Box<Around>),
}

struct State {
    class: Class,
    initialized: bool,
    locked: bool,
    channels: usize,
    rate: u32,
    max_frames: usize,
    work: Work,
}

#[repr(C)]
struct Object {
    apo: *const IAudioProcessingObject_Vtbl,
    rt: *const IAudioProcessingObjectRT_Vtbl,
    config: *const IAudioProcessingObjectConfiguration_Vtbl,
    effects: *const IAudioSystemEffects_Vtbl,
    /// For the 3D effect only.
    preferred: *const PreferredVtbl,
    /// The object's own identity, used by whoever owns it.
    inner: *const IUnknown_Vtbl,
    refs: AtomicU32,
    /// Who answers for identity: the engine's object, or `inner` when there is none. Not
    /// counted, as COM asks for.
    outer: *mut c_void,
    state: UnsafeCell<State>,
}

const APO: usize = offset_of!(Object, apo);
const RT: usize = offset_of!(Object, rt);
const CONFIG: usize = offset_of!(Object, config);
const EFFECTS: usize = offset_of!(Object, effects);
const PREFERRED: usize = offset_of!(Object, preferred);
const INNER: usize = offset_of!(Object, inner);

/// SAFETY: `this` is a pointer to the interface at offset `AT` of a live `Object`.
unsafe fn object<'a, const AT: usize>(this: *mut c_void) -> &'a Object {
    &*(this as *const u8).sub(AT).cast::<Object>()
}

/// SAFETY: as `object`, and the engine makes no two calls on one object at the same time.
#[allow(clippy::mut_from_ref)]
unsafe fn state<'a, const AT: usize>(this: *mut c_void) -> &'a mut State {
    &mut *object::<AT>(this).state.get()
}

/// SAFETY: `unknown` is a live COM interface pointer.
unsafe fn table<'a>(unknown: *mut c_void) -> &'a IUnknown_Vtbl {
    &**unknown.cast::<*const IUnknown_Vtbl>()
}

unsafe extern "system" fn outer_query<const AT: usize>(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    let outer = object::<AT>(this).outer;
    (table(outer).QueryInterface)(outer, iid, out)
}

unsafe extern "system" fn outer_add_ref<const AT: usize>(this: *mut c_void) -> u32 {
    let outer = object::<AT>(this).outer;
    (table(outer).AddRef)(outer)
}

unsafe extern "system" fn outer_release<const AT: usize>(this: *mut c_void) -> u32 {
    let outer = object::<AT>(this).outer;
    (table(outer).Release)(outer)
}

const fn outward<const AT: usize>() -> IUnknown_Vtbl {
    IUnknown_Vtbl { QueryInterface: outer_query::<AT>, AddRef: outer_add_ref::<AT>, Release: outer_release::<AT> }
}

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = null_mut();
    let iid = *iid;
    let at = if iid == IUnknown::IID {
        INNER
    } else if iid == IAudioProcessingObject::IID {
        APO
    } else if iid == IAudioProcessingObjectRT::IID {
        RT
    } else if iid == IAudioProcessingObjectConfiguration::IID {
        CONFIG
    } else if iid == IAudioSystemEffects::IID {
        EFFECTS
    } else if iid == PREFERRED_IID && (*object::<INNER>(this).state.get()).class == Class::Room {
        PREFERRED
    } else {
        note!("asked for an interface it does not have: {iid:?}");
        return E_NOINTERFACE;
    };
    let found = this.cast::<u8>().sub(INNER).add(at).cast::<c_void>();
    // Through the interface itself, so that the public ones count on the outer object.
    (table(found).AddRef)(found);
    *out = found;
    S_OK
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    object::<INNER>(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let left = object::<INNER>(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        let whole = this.cast::<u8>().sub(INNER).cast::<Object>();
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(whole))));
    }
    left
}

static INNER_TABLE: IUnknown_Vtbl = IUnknown_Vtbl { QueryInterface: query, AddRef: add_ref, Release: release };

// --- IAudioProcessingObject ---------------------------------------------------------------

unsafe extern "system" fn reset(_this: *mut c_void) -> HRESULT {
    note!("Reset");
    S_OK
}

unsafe extern "system" fn get_latency(this: *mut c_void, time: *mut i64) -> HRESULT {
    if time.is_null() {
        return E_POINTER;
    }
    let s = state::<APO>(this);
    note!("GetLatency");
    let frames = match &s.work {
        Work::Plain | Work::Room(_) => 0,
        Work::Mic(l) => l.shared.block().wait.load(Ordering::Relaxed) as i64,
        Work::Phones(p) => p.player.delay() as i64,
    };
    *time = frames * 10_000_000 / s.rate.max(1) as i64;
    S_OK
}

fn wide(text: &str) -> [u16; 256] {
    let mut out = [0; 256];
    for (o, c) in out[..255].iter_mut().zip(text.encode_utf16()) {
        *o = c;
    }
    out
}

unsafe extern "system" fn get_registration(this: *mut c_void, out: *mut *mut APO_REG_PROPERTIES) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    *out = CoTaskMemAlloc(size_of::<APO_REG_PROPERTIES>()).cast();
    if (*out).is_null() {
        return E_OUTOFMEMORY;
    }
    note!("GetRegistrationProperties");
    // The installer writes the same values to the registry.
    let (clsid, name) = match state::<APO>(this).class {
        Class::Mic => (CLSID, "Atomic Voice microphone"),
        Class::Phones => (PHONES, "Atomic Voice headphones"),
        Class::Room => (ROOM, "Atomic Voice 3D sound"),
    };
    let class = state::<APO>(this).class;
    (*out).write(APO_REG_PROPERTIES {
        clsid,
        Flags: if class == Class::Room { APO_FLAG(APO_FLAG_FRAMESPERSECOND_MUST_MATCH.0 | APO_FLAG_BITSPERSAMPLE_MUST_MATCH.0) } else { APO_FLAG(APO_FLAG_DEFAULT.0 | APO_FLAG_INPLACE.0) },
        szFriendlyName: wide(name),
        szCopyrightInfo: wide("Atomic Voice contributors, MIT OR Apache-2.0"),
        u32MajorVersion: 1,
        u32MinorVersion: 0,
        u32MinInputConnections: 1,
        u32MaxInputConnections: 1,
        u32MinOutputConnections: 1,
        u32MaxOutputConnections: 1,
        u32MaxInstances: u32::MAX,
        u32NumAPOInterfaces: 1,
        iidAPOInterfaceList: [IAudioProcessingObject::IID],
    });
    S_OK
}

unsafe extern "system" fn initialize(this: *mut c_void, size: u32, _data: *const u8) -> HRESULT {
    let s = state::<APO>(this);
    if s.initialized {
        return APOERR_ALREADY_INITIALIZED;
    }
    s.initialized = true;
    // Which kind of effect the engine sees in us shows in the size of what it hands over.
    note!("Initialize with {size} bytes");
    let _ = size;
    S_OK
}

fn format(media: &IAudioMediaType) -> Option<UNCOMPRESSEDAUDIOFORMAT> {
    let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
    // SAFETY: `f` is valid for writing.
    unsafe { media.GetUncompressedAudioFormat(&mut f) }.ok()?;
    fits(&f).then_some(f)
}

/// Windows runs effects in 32-bit float. Anything else is not ours to touch.
fn fits(f: &UNCOMPRESSEDAUDIOFORMAT) -> bool {
    f.guidFormatType == FLOAT
        && f.dwBytesPerSampleContainer == 4
        && f.dwValidBitsPerSample == 32
        && (1..=32).contains(&f.dwSamplesPerFrame)
        && (8_000.0..=384_000.0).contains(&f.fFramesPerSecond)
}

#[cfg(feature = "trace")]
fn shape(media: &IAudioMediaType) -> String {
    let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
    // SAFETY: `f` is valid for writing.
    match unsafe { media.GetUncompressedAudioFormat(&mut f) } {
        Ok(()) => format!(
            "{} channels, {} Hz, {} of {} bits, float {}",
            f.dwSamplesPerFrame,
            f.fFramesPerSecond,
            f.dwValidBitsPerSample,
            f.dwBytesPerSampleContainer * 8,
            f.guidFormatType == FLOAT
        ),
        Err(e) => e.to_string(),
    }
}

fn same_shape(a: &UNCOMPRESSEDAUDIOFORMAT, b: &UNCOMPRESSEDAUDIOFORMAT) -> bool {
    a.dwSamplesPerFrame == b.dwSamplesPerFrame && a.fFramesPerSecond == b.fFramesPerSecond
}

/// The same question for both directions: this effect changes neither rate nor channels. The
/// answer to a format it cannot take is the nearest one it can, with S_FALSE: the engine then
/// converts. A plain error would make it leave the plugin out.
unsafe extern "system" fn is_supported<const INPUT: bool>(this: *mut c_void, opposite: *mut c_void, wanted: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    *out = null_mut();
    let Some(wanted) = IAudioMediaType::from_raw_borrowed(&wanted) else { return E_POINTER };
    let opposite = IAudioMediaType::from_raw_borrowed(&opposite);
    let room = state::<APO>(this).class == Class::Room;
    let (answer, media) = match catch_unwind(AssertUnwindSafe(|| if room { nearest_room::<INPUT>(opposite, wanted) } else { nearest(opposite, wanted) })) {
        Ok(Some((true, media))) => (S_OK, Some(media)),
        Ok(Some((false, media))) => (S_FALSE, Some(media)),
        Ok(None) => (APOERR_FORMAT_NOT_SUPPORTED, None),
        Err(_) => (E_FAIL, None),
    };
    note!(
        "{} format: asked for {}, other side {}, answer {answer:?} {}",
        if INPUT { "input" } else { "output" },
        shape(wanted),
        opposite.map_or("not set".into(), shape),
        media.as_ref().map_or("nothing".into(), shape)
    );
    if let Some(media) = media {
        *out = media.into_raw();
    }
    answer
}

fn read(m: &IAudioMediaType) -> Option<UNCOMPRESSEDAUDIOFORMAT> {
    let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
    // SAFETY: `f` is valid for writing.
    unsafe { m.GetUncompressedAudioFormat(&mut f) }.ok().map(|()| f)
}

/// Windows' usual speakers for this many channels.
fn places(channels: u32) -> u32 {
    match channels {
        1 => 0x4,
        6 => 0x3F,
        8 => 0x63F,
        _ => 0x3,
    }
}

/// The same for the 3D effect. In: 1, 2, 6 or 8 channels. Out: always 2. The rate follows the
/// other side.
fn nearest_room<const INPUT: bool>(opposite: Option<&IAudioMediaType>, wanted: &IAudioMediaType) -> Option<(bool, IAudioMediaType)> {
    let asked = read(wanted)?;
    let rate = opposite.and_then(read).map_or(asked.fFramesPerSecond, |o| o.fFramesPerSecond);
    let n = asked.dwSamplesPerFrame;
    let good = if INPUT { [1, 2, 6, 8].contains(&n) } else { n == 2 };
    if fits(&asked) && good && asked.fFramesPerSecond == rate {
        return Some((true, wanted.clone()));
    }
    let n = if good { n } else { 2 };
    let offer = media::float(rate, n, places(n));
    format(&offer).map(|_| (false, offer))
}

unsafe fn prefer(channels: u32, given: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    *out = null_mut();
    let Some(given) = IAudioMediaType::from_raw_borrowed(&given) else { return E_POINTER };
    let Some(f) = read(given) else { return APOERR_FORMAT_NOT_SUPPORTED };
    *out = media::float(f.fFramesPerSecond, channels, places(channels)).into_raw();
    S_OK
}

unsafe extern "system" fn preferred_input(_this: *mut c_void, given: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    note!("asked what it would rather get");
    // Windows offers this to every app, and refuses to let recorders have the PC's sound in it. So
    // only while 3D is on; the app has Windows ask again when that changes.
    catch_unwind(AssertUnwindSafe(|| {
        let around = crate::keep::read().is_ok_and(|s| s.room().on);
        prefer(if around { 8 } else { 2 }, given, out)
    }))
    .unwrap_or(E_FAIL)
}

unsafe extern "system" fn preferred_output(_this: *mut c_void, given: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    catch_unwind(AssertUnwindSafe(|| prefer(2, given, out))).unwrap_or(E_FAIL)
}

static PREFERRED_TABLE: PreferredVtbl = PreferredVtbl { base__: outward::<PREFERRED>(), input: preferred_input, output: preferred_output };

/// The format to use, and whether it is the one that was asked for.
fn nearest(opposite: Option<&IAudioMediaType>, wanted: &IAudioMediaType) -> Option<(bool, IAudioMediaType)> {
    let asked = read(wanted)?;
    // The other side is already settled, so rate and channels follow it.
    let lead = opposite.and_then(read).unwrap_or(asked);
    if fits(&asked) && same_shape(&asked, &lead) {
        return Some((true, wanted.clone()));
    }
    let offer = media::float(lead.fFramesPerSecond, lead.dwSamplesPerFrame, lead.dwChannelMask);
    format(&offer).map(|_| (false, offer))
}

unsafe extern "system" fn get_channels(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let s = state::<APO>(this);
    note!("GetInputChannelCount: {} {}", s.locked, s.channels);
    if !s.locked {
        return APOERR_NOT_INITIALIZED;
    }
    *out = s.channels as u32;
    S_OK
}

static APO_TABLE: IAudioProcessingObject_Vtbl = IAudioProcessingObject_Vtbl {
    base__: outward::<APO>(),
    Reset: reset,
    GetLatency: get_latency,
    GetRegistrationProperties: get_registration,
    Initialize: initialize,
    IsInputFormatSupported: is_supported::<true>,
    IsOutputFormatSupported: is_supported::<false>,
    GetInputChannelCount: get_channels,
};

// --- IAudioProcessingObjectConfiguration ----------------------------------------------------

/// SAFETY: `list` holds one valid descriptor, as the engine promises.
unsafe fn connection(count: u32, list: *const *const APO_CONNECTION_DESCRIPTOR) -> Result<(UNCOMPRESSEDAUDIOFORMAT, usize), HRESULT> {
    if count != 1 || list.is_null() || (*list).is_null() {
        return Err(APOERR_NUM_CONNECTIONS_INVALID);
    }
    let d = &**list;
    let f = (*d.pFormat).as_ref().and_then(format).ok_or(APOERR_INVALID_CONNECTION_FORMAT)?;
    Ok((f, d.u32MaxFrameCount as usize))
}

unsafe fn lock_stream(
    s: &mut State,
    n_in: u32,
    inputs: *const *const APO_CONNECTION_DESCRIPTOR,
    n_out: u32,
    outputs: *const *const APO_CONNECTION_DESCRIPTOR,
) -> Result<(), HRESULT> {
    if !s.initialized {
        return Err(APOERR_NOT_INITIALIZED);
    }
    if s.locked {
        return Err(APOERR_APO_LOCKED);
    }
    let (fi, frames_in) = connection(n_in, inputs)?;
    let (fo, frames_out) = connection(n_out, outputs)?;
    let good = if s.class == Class::Room { fo.dwSamplesPerFrame == 2 && fi.dwSamplesPerFrame <= 8 && fi.fFramesPerSecond == fo.fFramesPerSecond } else { same_shape(&fi, &fo) };
    if !good {
        return Err(APOERR_INVALID_CONNECTION_FORMAT);
    }
    if frames_out < frames_in {
        return Err(APOERR_INVALID_OUTPUT_MAXFRAMECOUNT);
    }
    s.channels = fi.dwSamplesPerFrame as usize;
    s.rate = fi.fFramesPerSecond as u32;
    s.max_frames = frames_in;
    // Without a link or settings (unusual format, no memory) the sound still passes, just plain.
    s.work = match s.class {
        Class::Mic => Linked::new(s.rate, frames_in).map(|l| Work::Mic(Box::new(l))),
        Class::Phones => Phones::new(s.rate, s.channels).map(|p| Work::Phones(Box::new(p))),
        Class::Room => Around::new(s.rate, s.channels, fi.dwChannelMask, frames_in).map(|r| Work::Room(Box::new(r))),
    }
    .unwrap_or_default();
    note!("ready: {:?}, {} channels, {} Hz, blocks of {}, working {}", s.class, s.channels, s.rate, frames_in, !matches!(s.work, Work::Plain));
    s.locked = true;
    Ok(())
}

unsafe extern "system" fn lock(
    this: *mut c_void,
    n_in: u32,
    inputs: *const *const APO_CONNECTION_DESCRIPTOR,
    n_out: u32,
    outputs: *const *const APO_CONNECTION_DESCRIPTOR,
) -> HRESULT {
    let s = state::<CONFIG>(this);
    match catch_unwind(AssertUnwindSafe(|| lock_stream(s, n_in, inputs, n_out, outputs))) {
        Ok(Ok(())) => S_OK,
        Ok(Err(e)) => {
            note!("LockForProcess refused: {e:?}");
            e
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "system" fn unlock(this: *mut c_void) -> HRESULT {
    let s = state::<CONFIG>(this);
    note!("UnlockForProcess");
    if !s.locked {
        return APOERR_ALREADY_UNLOCKED;
    }
    s.locked = false;
    let _ = catch_unwind(AssertUnwindSafe(|| s.work = Work::Plain));
    S_OK
}

static CONFIG_TABLE: IAudioProcessingObjectConfiguration_Vtbl =
    IAudioProcessingObjectConfiguration_Vtbl { base__: outward::<CONFIG>(), LockForProcess: lock, UnlockForProcess: unlock };

// --- IAudioProcessingObjectRT ---------------------------------------------------------------

unsafe extern "system" fn process(
    this: *mut c_void,
    n_in: u32,
    inputs: *const *const APO_CONNECTION_PROPERTY,
    n_out: u32,
    outputs: *mut *mut APO_CONNECTION_PROPERTY,
) {
    if n_in != 1 || n_out != 1 || inputs.is_null() || outputs.is_null() {
        return;
    }
    let (Some(input), Some(mut output)) = (NonNull::new((*inputs).cast_mut()), NonNull::new(*outputs)) else { return };
    // Read first: input and output may be the same descriptor.
    let (source, frames, flags) = {
        let i = input.as_ref();
        (i.pBuffer as *const f32, i.u32ValidFrameCount, i.u32BufferFlags)
    };
    let s = state::<RT>(this);
    let target = output.as_ref().pBuffer as *mut f32;
    if !s.locked || target.is_null() {
        return;
    }
    let frames = (frames as usize).min(s.max_frames);
    if let Work::Room(r) = &mut s.work {
        let source = (flags == BUFFER_VALID && !source.is_null()).then_some(source);
        let heard = r.run(source, std::slice::from_raw_parts_mut(target, frames * 2), frames);
        let o = output.as_mut();
        o.u32ValidFrameCount = frames as u32;
        o.u32BufferFlags = if heard { BUFFER_VALID } else { BUFFER_SILENT };
        return;
    }
    let samples = frames * s.channels;
    if flags != BUFFER_VALID || source.is_null() {
        std::ptr::write_bytes(target, 0, samples);
    } else if !std::ptr::eq(source, target) {
        std::ptr::copy(source, target, samples);
    }
    let sound = std::slice::from_raw_parts_mut(target, samples);
    // Silence stays marked as silence only when nothing could have been added to it.
    let heard = match &mut s.work {
        Work::Plain => flags == BUFFER_VALID,
        Work::Mic(l) => {
            l.run(sound, s.channels);
            true
        }
        Work::Room(_) => return,
        Work::Phones(p) => p.run(sound, frames, flags != BUFFER_VALID),
    };
    let o = output.as_mut();
    o.u32ValidFrameCount = frames as u32;
    o.u32BufferFlags = if heard { BUFFER_VALID } else { BUFFER_SILENT };
}

unsafe extern "system" fn same_frames(_this: *mut c_void, frames: u32) -> u32 {
    frames
}

static RT_TABLE: IAudioProcessingObjectRT_Vtbl = IAudioProcessingObjectRT_Vtbl {
    base__: outward::<RT>(),
    APOProcess: process,
    CalcInputFrames: same_frames,
    CalcOutputFrames: same_frames,
};

static EFFECTS_TABLE: IAudioSystemEffects_Vtbl = IAudioSystemEffects_Vtbl { base__: outward::<EFFECTS>() };

// --- Creation -------------------------------------------------------------------------------

/// Make one plugin, inside `outer` if that is not null.
///
/// # Safety
/// `iid` and `out` are valid; `outer` is null or a live `IUnknown`.
pub unsafe fn create_instance(class: Class, outer: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = null_mut();
    if !outer.is_null() && *iid != IUnknown::IID {
        return CLASS_E_NOAGGREGATION;
    }
    let object = Box::into_raw(Box::new(Object {
        apo: &APO_TABLE,
        rt: &RT_TABLE,
        config: &CONFIG_TABLE,
        effects: &EFFECTS_TABLE,
        preferred: &PREFERRED_TABLE,
        inner: &INNER_TABLE,
        refs: AtomicU32::new(1),
        outer,
        state: UnsafeCell::new(State { class, initialized: false, locked: false, channels: 0, rate: 0, max_frames: 0, work: Work::Plain }),
    }));
    let inner = object.cast::<u8>().add(INNER).cast::<c_void>();
    if outer.is_null() {
        (*object).outer = inner;
    }
    let result = query(inner, iid, out);
    release(inner);
    result
}

#[implement(IClassFactory)]
struct Factory(Class);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, iid: *const GUID, out: *mut *mut c_void) -> windows_core::Result<()> {
        let outer = outer.as_ref().map_or(null_mut(), |o| o.as_raw());
        // SAFETY: COM's promise for this call.
        let made = unsafe { create_instance(self.0, outer, iid, out) };
        note!("CreateInstance {:?}: inside another {}, {made:?}", self.0, !outer.is_null());
        made.ok()
    }

    fn LockServer(&self, _lock: BOOL) -> windows_core::Result<()> {
        Ok(())
    }
}

/// # Safety
/// Called by COM.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(class: *const GUID, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if class.is_null() || iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    *out = null_mut();
    #[cfg(feature = "trace")]
    let _ = catch_unwind(crate::trace::start);
    let class = match *class {
        CLSID => Class::Mic,
        PHONES => Class::Phones,
        ROOM => Class::Room,
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    };
    let factory: IClassFactory = Factory(class).into();
    factory.query(iid, out)
}

/// Stay loaded: the shared memory carries a mute from one stream to the next.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}
