//! Loads the built plugin the way Windows' audio engine does and checks it, with a second
//! process as the app. Opens no audio device and changes nothing on the PC.
//!
//!     cargo build --release --features local-names --target-dir target/check --lib --example check
//!     target/check/release/examples/check target/check/release/atomic_voice_apo.dll
//!
//! `local-names` lets it run without administrator rights. The DLL that ships is built without.

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--app") => win::app(&args[2]),
        Some(dll) => win::host(dll),
        None => eprintln!("usage: check <atomic_voice_apo.dll>"),
    }
}

#[cfg(windows)]
mod win {
    use atomic_voice_apo::block::mode;
    use atomic_voice_apo::link::AppEnd;
    use atomic_voice_apo::shared::Shared;
    use atomic_voice_apo::sound::Sound;
    use atomic_voice_apo::{keep, room, CLSID, PHONES, ROOM};
    use std::ffi::c_void;
    use std::mem::ManuallyDrop;
    use std::process::{Child, Command};
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    use windows::core::{implement, IUnknown, Interface, Result, BOOL, GUID, HRESULT, HSTRING, PCSTR};
    use windows::Win32::Foundation::{CLASS_E_NOAGGREGATION, E_NOTIMPL};
    use windows::Win32::Media::Audio::Apo::*;
    use windows::Win32::Media::Audio::WAVEFORMATEX;
    use windows::Win32::System::Com::{CoTaskMemFree, IClassFactory};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    const RATE: usize = 48_000;
    const N: usize = 480;

    /// The app: answers with the voice upside down, so it can be told from the plain mic.
    pub fn app(how: &str) {
        let m = if how == "muted" { mode::MUTED } else { mode::ON };
        let shared = loop {
            match Shared::open() {
                Ok(s) => break s,
                Err(_) => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        let mut end = AppEnd::default();
        let mut x = [0f32; N];
        loop {
            shared.wait(50);
            end.poll(shared.block(), m);
            while end.read(shared.block(), &mut x) {
                x.iter_mut().for_each(|v| *v = -*v);
                end.write(shared.block(), &x);
            }
        }
    }

    #[implement(IAudioMediaType)]
    struct Media(UNCOMPRESSEDAUDIOFORMAT);

    impl IAudioMediaType_Impl for Media_Impl {
        fn IsCompressedFormat(&self) -> Result<BOOL> {
            Ok(false.into())
        }
        fn IsEqual(&self, _: windows::core::Ref<IAudioMediaType>) -> Result<u32> {
            Err(E_NOTIMPL.into())
        }
        fn GetAudioFormat(&self) -> *mut WAVEFORMATEX {
            std::ptr::null_mut()
        }
        fn GetUncompressedAudioFormat(&self, out: *mut UNCOMPRESSEDAUDIOFORMAT) -> Result<()> {
            unsafe { *out = self.0 };
            Ok(())
        }
    }

    fn media(rate: usize, channels: u32, bits: u32) -> IAudioMediaType {
        Media(UNCOMPRESSEDAUDIOFORMAT {
            guidFormatType: GUID::from_u128(0x00000003_0000_0010_8000_00AA00389B71),
            dwSamplesPerFrame: channels,
            dwBytesPerSampleContainer: bits / 8,
            dwValidBitsPerSample: bits,
            fFramesPerSecond: rate as f32,
            dwChannelMask: 0,
        })
        .into()
    }

    struct Plugin {
        apo: IAudioProcessingObject,
        rt: IAudioProcessingObjectRT,
        config: IAudioProcessingObjectConfiguration,
        /// Released last: the plugin counts on its outer object.
        _inner: IUnknown,
        _outer: IUnknown,
        at: usize,
        out: Vec<f32>,
        slowest: Duration,
    }

    impl Plugin {
        fn new(factory: &IClassFactory) -> Plugin {
            unsafe {
                let outer: IUnknown = media(RATE, 1, 32).cast().unwrap();
                // Inside another object only its bare identity may be asked for.
                let refused: Result<IAudioProcessingObject> = factory.CreateInstance(&outer);
                assert_eq!(refused.err().unwrap().code(), CLASS_E_NOAGGREGATION);
                let inner: IUnknown = factory.CreateInstance(&outer).unwrap();
                let apo: IAudioProcessingObject = inner.cast().unwrap();
                // A public interface must answer with the outer object's identity.
                assert_eq!(apo.cast::<IUnknown>().unwrap(), outer);
                assert!(inner.cast::<IAudioSystemEffects>().is_ok());
                let init = 0u32;
                apo.Initialize(std::slice::from_raw_parts((&init as *const u32).cast(), 4)).unwrap();
                Plugin {
                    rt: inner.cast().unwrap(),
                    config: inner.cast().unwrap(),
                    apo,
                    _inner: inner,
                    _outer: outer,
                    at: 0,
                    out: vec![],
                    slowest: Duration::ZERO,
                }
            }
        }

        fn lock(&mut self, rate: usize, period: usize) {
            self.lock_wide(rate, 1, period);
        }

        fn lock_wide(&mut self, rate: usize, channels: u32, period: usize) {
            let d = APO_CONNECTION_DESCRIPTOR {
                u32MaxFrameCount: period as u32,
                pFormat: ManuallyDrop::new(Some(media(rate, channels, 32))),
                ..Default::default()
            };
            let list = [&d as *const _];
            unsafe { self.config.LockForProcess(&list, &list) }.unwrap();
            drop(ManuallyDrop::into_inner(d.pFormat));
            self.at = 0;
            self.out.clear();
        }

        fn unlock(&mut self) {
            unsafe { self.config.UnlockForProcess() }.unwrap();
        }

        /// Calls at the pace of a real microphone.
        fn run(&mut self, calls: usize) {
            let start = Instant::now();
            for k in 0..calls {
                let mut b = tone(self.at, N);
                let mut p = APO_CONNECTION_PROPERTY {
                    pBuffer: b.as_mut_ptr() as usize,
                    u32ValidFrameCount: N as u32,
                    u32BufferFlags: BUFFER_VALID,
                    u32Signature: 0,
                };
                let t = Instant::now();
                let mut out = &mut p as *mut _;
                let input = out as *const _;
                unsafe { self.rt.APOProcess(1, &input, 1, &mut out) };
                self.slowest = self.slowest.max(t.elapsed());
                assert_eq!(p.u32ValidFrameCount, N as u32);
                self.at += N;
                self.out.extend(b);
                let due = start + Duration::from_millis(10 * (k as u64 + 1));
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        }

        /// The last `calls` blocks compared with the mic `delay` samples earlier, times `sign`.
        fn is(&self, calls: usize, delay: usize, sign: f32) -> bool {
            let from = self.at - calls * N;
            self.out[from..].iter().zip(tone(from - delay, calls * N)).all(|(a, b)| (a - b * sign).abs() < 1e-5)
        }
    }

    /// The last calls carried the app's voice, at the delay the plugin says. That may be more
    /// than one block: on a busy PC a late answer makes it wait longer, as it should.
    fn voice(p: &Plugin, calls: usize) {
        let shared = Shared::open().unwrap();
        let (wait, late) = (shared.block().wait.load(Relaxed) as usize, shared.block().late.load(Relaxed));
        assert!(p.is(calls, wait, -1.0), "voice not found at {wait}, {late} late; found at {:?}", (0..6).map(|k| k * N).find(|&d| p.is(calls, d, -1.0)));
    }

    fn tone(at: usize, n: usize) -> Vec<f32> {
        // A slow sweep, so that no other moment looks the same.
        (at..at + n).map(|i| { let t = i as f64 / RATE as f64; (0.5 * (std::f64::consts::TAU * (200.0 + 7.0 * t) * t).sin()) as f32 }).collect()
    }

    struct App(Child);

    impl App {
        fn start(how: &str) -> App {
            App(Command::new(std::env::current_exe().unwrap()).args(["--app", how]).spawn().unwrap())
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The bare answer code (0 yes, 1 no but take this), and the rate, channels and bits offered.
    fn asked(apo: &IAudioProcessingObject, other: Option<&IAudioMediaType>, wanted: &IAudioMediaType) -> (i32, Option<(f32, u32, u32)>) {
        unsafe {
            let mut out = std::ptr::null_mut();
            let raw = |m: Option<&IAudioMediaType>| m.map_or(std::ptr::null_mut(), |m| m.as_raw());
            let code = (Interface::vtable(apo).IsInputFormatSupported)(apo.as_raw(), raw(other), raw(Some(wanted)), &mut out);
            let offer = (!out.is_null()).then(|| {
                let m = IAudioMediaType::from_raw(out);
                let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
                m.GetUncompressedAudioFormat(&mut f).unwrap();
                assert_eq!(f.guidFormatType, GUID::from_u128(0x00000003_0000_0010_8000_00AA00389B71));
                if code.0 == 1 {
                    let w = &*m.GetAudioFormat();
                    assert_eq!(({ w.nSamplesPerSec } as f32, { w.nChannels } as u32, { w.wBitsPerSample }), (f.fFramesPerSecond, f.dwSamplesPerFrame, 32));
                    assert_eq!(m.IsEqual(&m).unwrap(), 14);
                    assert_eq!(m.IsEqual(wanted).unwrap(), 0);
                }
                (f.fFramesPerSecond, f.dwSamplesPerFrame, f.dwValidBitsPerSample)
            });
            (code.0, offer)
        }
    }

    fn ok(what: &str) {
        println!("ok   {what}");
    }

    /// The headphone effect: takes its settings, follows changes, and rests in silence.
    /// Deletes the made-up settings of this check. Their key has the permissions of the real one,
    /// which keep people from deleting it, so take those off first: whoever made a key may.
    fn forget() -> std::io::Result<()> {
        use windows::Win32::Security::{Authorization::*, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        use windows::Win32::System::Registry::{RegSetKeySecurity, HKEY};
        const WRITE_DAC: u32 = 0x4_0000;
        let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let key = user.open_subkey_with_flags(keep::PATH, WRITE_DAC)?;
        let mut open = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the key is open, and `open` receives a descriptor that is only read.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(windows::core::w!("D:(A;;KA;;;WD)"), SDDL_REVISION_1, &mut open, None)?;
            RegSetKeySecurity(HKEY(key.raw_handle() as _), DACL_SECURITY_INFORMATION, open).ok()?;
        }
        drop(key);
        user.delete_subkey_all(keep::PATH)
    }

    fn phones(factory: &IClassFactory) {
        let _ = forget();
        let mut p = Plugin::new(factory);
        unsafe {
            let r = p.apo.GetRegistrationProperties().unwrap();
            assert_eq!((*r).clsid, PHONES);
            CoTaskMemFree(Some(r as *const c_void));
        }
        // A quiet 1 kHz tone, and its level as it comes out.
        let level = |p: &Plugin, blocks: usize, flags: APO_BUFFER_FLAGS| {
            let (mut last, mut out) = (0f32, flags);
            for k in 0..blocks {
                let mut b: Vec<f32> = (0..N * 2).map(|i| ((((k * N + i / 2) % 48) as f64 / 48.0 * std::f64::consts::TAU).sin() * 0.1) as f32).collect();
                let mut c = APO_CONNECTION_PROPERTY { pBuffer: b.as_mut_ptr() as usize, u32ValidFrameCount: N as u32, u32BufferFlags: flags, u32Signature: 0 };
                let mut to = &mut c as *mut _;
                let from = to as *const _;
                unsafe { p.rt.APOProcess(1, &from, 1, &mut to) };
                last = b.iter().map(|v| v * v).sum::<f32>() / b.len() as f32;
                out = c.u32BufferFlags;
            }
            (10.0 * (last * 2.0 / 0.01).log10(), out)
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.05;

        p.lock_wide(RATE, 2, N);
        assert!(near(level(&p, 10, BUFFER_VALID).0, 0.0));
        p.unlock();
        ok("headphones without settings: the plain sound");

        keep::create().unwrap();
        assert_eq!(keep::read().unwrap(), Sound::default());
        let mut sound = Sound::default();
        sound.eq[2].gain = -6.0;
        keep::write(&sound).unwrap();
        p.lock_wide(RATE, 2, N);
        assert!(near(level(&p, 50, BUFFER_VALID).0, -6.0), "{:?}", level(&p, 50, BUFFER_VALID));
        assert_eq!(unsafe { p.apo.GetLatency() }.unwrap(), 10_000);
        ok("headphones: settings are there from the first sound, 1 ms of delay");

        for gain in [-12.0, 0.0, -3.0] {
            sound.eq[2].gain = gain;
            keep::write(&sound).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            let now = level(&p, 50, BUFFER_VALID).0;
            assert!(near(now, gain), "{now} dB, not {gain}");
        }
        ok("headphones: a change is heard while playing");

        winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey_with_flags(keep::PATH, winreg::enums::KEY_SET_VALUE).unwrap().set_value("Sound", &"nonsense").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(near(level(&p, 50, BUFFER_VALID).0, -3.0));
        ok("headphones: nonsense in the settings changes nothing");

        assert_eq!(level(&p, 20, BUFFER_SILENT).1, BUFFER_VALID);
        assert_eq!(level(&p, 100, BUFFER_SILENT).1, BUFFER_SILENT);
        assert!(near(level(&p, 50, BUFFER_VALID).0, -3.0));
        ok("headphones: rests in silence and wakes again");

        for _ in 0..200 {
            p.unlock();
            p.lock_wide(RATE, 2, N);
            level(&p, 1, BUFFER_VALID);
        }
        p.unlock();
        p.lock_wide(RATE, 12, N);
        p.unlock();
        ok("headphones: 200 streams in a row, and more channels than it takes");
        forget().unwrap();
    }

    /// How many channels the 3D effect wants, asked as Windows does.
    fn preferred(factory: &IClassFactory) -> u32 {
        const IID: GUID = GUID::from_u128(0x51CBD3C4_F1F3_4D2F_A0E1_7E9C4DD0FEB3);
        type Ask = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> windows::core::HRESULT;
        // SAFETY: the interface has the three functions of IUnknown and then this one.
        unsafe {
            let mut this = std::ptr::null_mut();
            let apo: windows::core::IUnknown = factory.CreateInstance(None::<&windows::core::IUnknown>).unwrap();
            apo.query(&IID, &mut this).ok().unwrap();
            let ask: Ask = std::mem::transmute(*(*(this as *const *const *const c_void)).add(3));
            let (given, mut out) = (media(RATE, 2, 32), std::ptr::null_mut());
            ask(this, given.as_raw(), &mut out).ok().unwrap();
            drop(windows::core::IUnknown::from_raw(this));
            let mut f = UNCOMPRESSEDAUDIOFORMAT::default();
            IAudioMediaType::from_raw(out).GetUncompressedAudioFormat(&mut f).unwrap();
            f.dwSamplesPerFrame
        }
    }

    /// The 3D effect: any channels in, two out, and the same sound as the engine it is made from.
    fn around(factory: &IClassFactory) {
        let _ = forget();
        keep::create().unwrap();
        let sound = Sound { room_on: true, head: 1, ..Sound::default() };
        keep::write(&sound).unwrap();
        let mut p = Plugin::new(factory);
        unsafe {
            let r = p.apo.GetRegistrationProperties().unwrap();
            assert_eq!(((*r).clsid, (*r).Flags.0), (ROOM, 12));
            CoTaskMemFree(Some(r as *const c_void));
        }
        assert_eq!(asked(&p.apo, None, &media(RATE, 8, 32)).0, 0, "7.1 as it is");
        assert_eq!(asked(&p.apo, Some(&media(RATE, 2, 32)), &media(RATE, 6, 32)).0, 0, "with stereo behind it");
        assert_eq!(asked(&p.apo, None, &media(RATE, 4, 32)), (1, Some((RATE as f32, 2, 32))));
        ok("3D: takes 7.1 and 5.1, and says so");

        // Windows offers apps what this names, and recorders can't use more than stereo.
        for (on, room_on, channels) in [(true, true, 8), (true, false, 2), (false, true, 2)] {
            keep::write(&Sound { on, room_on, ..Sound::default() }).unwrap();
            assert_eq!(preferred(factory), channels, "effects {on}, 3D {room_on}");
        }
        keep::write(&sound).unwrap();
        ok("3D: asks for 7.1 only while it is on");

        fn lock(p: &Plugin, from: u32, to: u32) -> Result<()> {
            let side = |n| APO_CONNECTION_DESCRIPTOR { u32MaxFrameCount: N as u32, pFormat: ManuallyDrop::new(Some(media(RATE, n, 32))), ..Default::default() };
            let (i, o) = (side(from), side(to));
            let end = unsafe { p.config.LockForProcess(&[&i as *const _], &[&o as *const _]) };
            drop((ManuallyDrop::into_inner(i.pFormat), ManuallyDrop::into_inner(o.pFormat)));
            end
        }
        assert!(lock(&p, 8, 8).is_err() && lock(&p, 8, 6).is_err());
        for (n, mask, same_place) in [(8u32, 0x63F, false), (8, 0x63F, true), (6, 0x3F, false), (2, 3, true), (1, 4, false)] {
            lock(&p, n, 2).unwrap();
            let mut reference = room::Room::new(RATE as f32, n as usize, mask, sound.room());
            for k in 0..60 {
                let mut from: Vec<f32> = (0..N * n as usize).map(|i| tone((k * N + i / n as usize) * (i % n as usize + 1), 1)[0] * 0.2).collect();
                let mut want = vec![0f32; N * 2];
                match &mut reference {
                    Some(r) => r.run(&from, &mut want),
                    None => want.chunks_exact_mut(2).zip(&from).for_each(|(w, v)| w.fill(*v)),
                }
                let mut to = vec![9f32; N * 2];
                let i = APO_CONNECTION_PROPERTY { pBuffer: from.as_mut_ptr() as usize, u32ValidFrameCount: N as u32, u32BufferFlags: BUFFER_VALID, u32Signature: 0 };
                // Windows may give the same memory for both; it never writes past the stereo there.
                let mut o = APO_CONNECTION_PROPERTY { pBuffer: if same_place && n > 1 { from.as_mut_ptr() } else { to.as_mut_ptr() } as usize, u32ValidFrameCount: 0, ..i };
                unsafe { p.rt.APOProcess(1, &(&i as *const _), 1, &mut (&mut o as *mut _)) };
                if same_place && n > 1 {
                    to.copy_from_slice(&from[..N * 2]);
                }
                assert_eq!((o.u32ValidFrameCount, o.u32BufferFlags), (N as u32, BUFFER_VALID));
                assert!(to == want, "{n} channels, block {k}");
            }
            assert_eq!(unsafe { p.apo.GetLatency() }.unwrap(), 0);
            assert_eq!(unsafe { p.apo.GetInputChannelCount() }.unwrap(), n);
            p.unlock();
        }
        ok("3D: 7.1, 5.1, stereo and mono come out as they should, without delay");
        forget().unwrap();
    }

    pub fn host(dll: &str) {
        type GetClass = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
        let path = std::fs::canonicalize(dll).unwrap();
        let factory = |class: GUID| -> IClassFactory { unsafe {
            let lib = LoadLibraryW(&HSTRING::from(path.as_os_str())).unwrap();
            let get: GetClass = std::mem::transmute(GetProcAddress(lib, PCSTR(c"DllGetClassObject".as_ptr().cast())).unwrap());
            let mut out = std::ptr::null_mut();
            get(&class, &IClassFactory::IID, &mut out).ok().unwrap();
            IClassFactory::from_raw(out)
        } };
        phones(&factory(PHONES));
        around(&factory(ROOM));
        let factory = factory(CLSID);
        let mut p = Plugin::new(&factory);
        ok("made inside another object, as Windows does");

        unsafe {
            let r = p.apo.GetRegistrationProperties().unwrap();
            assert_eq!((*r).clsid, CLSID);
            CoTaskMemFree(Some(r as *const c_void));
            assert!(p.apo.IsInputFormatSupported(None, &media(RATE, 2, 32)).is_ok());
            // Whole numbers, or another rate than the other side: it offers what it can take.
            assert_eq!(asked(&p.apo, None, &media(RATE, 2, 16)), (1, Some((RATE as f32, 2, 32))));
            assert_eq!(asked(&p.apo, Some(&media(44_100, 1, 32)), &media(RATE, 4, 32)), (1, Some((44_100.0, 1, 32))));
            assert_eq!(asked(&p.apo, None, &media(RATE, 4, 32)), (0, Some((RATE as f32, 4, 32))));
            assert_eq!(asked(&p.apo, None, &media(1_000, 1, 16)), (APOERR_FORMAT_NOT_SUPPORTED.0, None));
            assert!(p.config.UnlockForProcess().is_err());
        }
        ok("formats and wrong calls are answered properly");

        p.lock(RATE, N);
        p.run(100);
        assert!(p.out == tone(0, 100 * N));
        ok("no app: the mic passes bit for bit");
        if let Err(e) = Shared::open() {
            println!("The plugin could not make its shared memory ({e}). Build with --features local-names, or run as administrator.");
            std::process::exit(1);
        }

        let app = App::start("on");
        p.run(300);
        let wait = Shared::open().unwrap().block().wait.load(Relaxed) as usize;
        assert!(p.is(20, wait, -1.0), "voice not found at {wait}");
        ok(&format!("the app's voice arrives {} ms later", wait * 1000 / RATE));

        let before = Shared::open().unwrap().block().late.load(Relaxed);
        p.run(1500);
        let late = Shared::open().unwrap().block().late.load(Relaxed) - before;
        println!("     15 s at the pace of a mic: {late} late samples, slowest call {} us", p.slowest.as_micros());

        drop(app);
        p.run(120);
        assert!(p.is(20, 0, 1.0));
        ok("app killed: the plain mic is back without delay");

        let app = App::start("on");
        p.run(150);
        assert!(!p.is(20, 0, 1.0));
        drop(app);
        ok("app started again: joined in the running stream");

        let app = App::start("muted");
        p.run(150);
        drop(app);
        p.run(150);
        assert!(p.out[p.at - 100 * N..].iter().all(|v| *v == 0.0));
        p.unlock();
        p.lock(RATE, N);
        p.run(20);
        assert!(p.out.iter().all(|v| *v == 0.0));
        ok("app killed while muted: silent, also in the next stream");

        let app = App::start("on");
        p.run(150);
        let mut second = Plugin::new(&factory);
        second.lock(RATE, N);
        for _ in 0..150 {
            p.run(1);
            second.run(1);
        }
        voice(&second, 20);
        assert!(p.is(100, 0, 1.0));
        second.unlock();
        p.run(150);
        voice(&p, 20);
        ok("a newer stream takes the voice over, and hands it back when it ends");
        drop(app);
        let app = App::start("muted");
        second.lock(RATE, N);
        for _ in 0..150 {
            p.run(1);
            second.run(1);
        }
        assert!([&p, &second].iter().all(|p| p.out[p.at - 20 * N..].iter().all(|v| *v == 0.0)));
        second.unlock();
        drop(second);
        drop(app);
        let app = App::start("on");
        ok("a mute closes both");

        for _ in 0..200 {
            p.unlock();
            p.lock(RATE, N);
            p.run(1);
        }
        p.run(150);
        voice(&p, 20);
        ok("200 streams in a row: still linked");
        drop(app);
        p.unlock();
        println!("all passed");
    }
}
