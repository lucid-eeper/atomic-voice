//! Finding the block: named shared memory, and an event that wakes the app for every new piece.
//!
//! The plugin creates both, because it runs as a Windows service and an ordinary program may not
//! create global names. People signed in to the PC may open them; they can record the mic anyway.

use crate::block::Block;
use windows::core::{Error, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_ALREADY_EXISTS, ERROR_REVISION_MISMATCH, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, SYNCHRONIZATION_SYNCHRONIZE};

macro_rules! service_access {
    () => {
        "D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA)(A;;GA;;;S-1-5-33)(A;;GA;;;S-1-5-80-2676549577-1911656217-2625096541-4178041876-1366760775)"
    };
}

/// System and the audio service: everything. The audio service may only write where its own name
/// (the long one, NT SERVICE\Audiosrv) or "write restricted" (S-1-5-33) is allowed as well.
/// Signed-in people: read and write the memory...
const MEMORY_ACCESS: &str = concat!(service_access!(), "(A;;GRGW;;;IU)");
/// ...and wait for the event (SYNCHRONIZE).
const EVENT_ACCESS: &str = concat!(service_access!(), "(A;;0x100000;;;IU)");
#[cfg(feature = "trace")]
pub(crate) const SERVICE_ACCESS: &str = MEMORY_ACCESS;

/// Trying out which named memory can be made and reached from where. For trials only.
#[cfg(feature = "trace")]
pub mod probe {
    use super::*;

    /// Keeps the memory in existence.
    pub struct Held(HANDLE);

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: made in `create` and closed only here.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    pub fn create(name: &str, access: Option<&str>) -> Result<Held> {
        let access = access.map(Access::new).transpose()?;
        let attributes = access.as_ref().map(Access::attributes);
        // SAFETY: the attributes outlive the call.
        unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, attributes.as_ref().map(|a| a as *const _), PAGE_READWRITE, 0, 4096, &HSTRING::from(name)) }.map(Held)
    }

    pub fn open(name: &str) -> Result<()> {
        // SAFETY: a plain call; the handle is closed at once.
        unsafe { CloseHandle(OpenFileMappingW((FILE_MAP_READ | FILE_MAP_WRITE).0, false, &HSTRING::from(name))?) }
    }

    /// Memory for the plugin to look for, made by the program that runs the trial.
    pub fn offer() -> Vec<Result<Held>> {
        [r"Global\AtomicVoiceMicProbe", r"Local\AtomicVoiceMicProbe"].map(|n| create(n, Some(MEMORY_ACCESS))).into()
    }
}

fn names() -> (HSTRING, HSTRING) {
    // The version is in the name: an app from before an update never meets a newer layout.
    let v = crate::block::VERSION;
    let place = if cfg!(feature = "local-names") { "Local" } else { "Global" };
    (HSTRING::from(format!(r"{place}\AtomicVoiceMic.v{v}")), HSTRING::from(format!(r"{place}\AtomicVoiceMicWake.v{v}")))
}

pub struct Shared {
    block: *const Block,
    wake: HANDLE,
    memory: HANDLE,
}

// SAFETY: the block holds only atomics, and the handles are used through thread-safe calls.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

pub(crate) struct Access(PSECURITY_DESCRIPTOR);

impl Access {
    pub(crate) fn new(sddl: &str) -> Result<Access> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `sd` receives memory that `drop` frees.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None)? };
        Ok(Access(sd))
    }

    pub(crate) fn descriptor(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }

    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0 .0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(Some(HLOCAL(self.0 .0))) };
    }
}

impl Shared {
    /// The plugin's side. The memory may still be there from before, held open by the app.
    pub fn create() -> Result<Shared> {
        let (memory_name, wake_name) = names();
        let memory_access = Access::new(MEMORY_ACCESS)?;
        let wake_access = Access::new(EVENT_ACCESS)?;
        // SAFETY: the attributes outlive the calls, and `map` checks the size of the memory.
        unsafe {
            let memory = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                Some(&memory_access.attributes()),
                PAGE_READWRITE,
                0,
                size_of::<Block>() as u32,
                PCWSTR(memory_name.as_ptr()),
            )?;
            let existed = Error::from_thread().code() == ERROR_ALREADY_EXISTS.to_hresult();
            let wake = match CreateEventW(Some(&wake_access.attributes()), false, false, PCWSTR(wake_name.as_ptr())) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(memory);
                    return Err(e);
                }
            };
            Self::map(memory, wake, !existed)
        }
    }

    /// The app's side. Fails while no plugin has run since Windows' audio started.
    pub fn open() -> Result<Shared> {
        let (memory_name, wake_name) = names();
        // SAFETY: plain calls with valid names.
        unsafe {
            let memory = OpenFileMappingW((FILE_MAP_READ | FILE_MAP_WRITE).0, false, PCWSTR(memory_name.as_ptr()))?;
            let wake = match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(wake_name.as_ptr())) {
                Ok(h) => h,
                Err(e) => {
                    let _ = CloseHandle(memory);
                    return Err(e);
                }
            };
            Self::map(memory, wake, false)
        }
    }

    /// Takes over both handles.
    unsafe fn map(memory: HANDLE, wake: HANDLE, fresh: bool) -> Result<Shared> {
        // Asking for the full size fails if the memory is smaller, so the block always fits.
        let view = MapViewOfFile(memory, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, size_of::<Block>());
        if view.Value.is_null() {
            let e = Error::from_thread();
            let _ = CloseHandle(memory);
            let _ = CloseHandle(wake);
            return Err(e);
        }
        let shared = Shared { block: view.Value as *const Block, wake, memory };
        if fresh {
            shared.block().init();
        } else if !shared.block().matches() {
            return Err(ERROR_REVISION_MISMATCH.into());
        }
        Ok(shared)
    }

    pub fn block(&self) -> &Block {
        // SAFETY: mapped until drop, page aligned, large enough, and made of atomics only.
        unsafe { &*self.block }
    }

    /// Tell the app there is new sound. Never blocks.
    pub fn wake(&self) {
        // SAFETY: the handle is open until drop.
        let _ = unsafe { SetEvent(self.wake) };
    }

    /// Sleep until there is new sound, at most `ms`. True when woken.
    pub fn wait(&self, ms: u32) -> bool {
        // SAFETY: the handle is open until drop.
        unsafe { WaitForSingleObject(self.wake, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: made in `map` and released only here.
        unsafe {
            let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.block as *mut _ });
            let _ = CloseHandle(self.wake);
            let _ = CloseHandle(self.memory);
        }
    }
}
