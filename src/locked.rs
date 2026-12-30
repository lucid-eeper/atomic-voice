//! A copy of a program that can be started as administrator although it comes from a folder every
//! program of the user can write to.
//!
//! What others could do between our look at the file and Windows' start of it, and what stops it:
//!
//! - change the file: it is made with rules that let nobody but an administrator write to it, so
//!   no one gets a way to write, not even one kept from before the check;
//! - delete it and put another in its place, or move the folder: both are held open;
//! - lead us elsewhere with a link: the folder is new, with a name nobody can guess, right in
//!   ProgramData, and a link in its place is seen;
//! - plant a DLL beside it: the folder is closed and must hold nothing else, and mic-setup.exe
//!   takes DLLs from System32 only.
//!
//! The check comes last, on the copy and with all of that in place.
//!
//! Known: if the app is ended while the program runs, the copy stays behind in ProgramData. Only
//! an administrator can delete it: letting the user do so would let others change it too.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{LocalFree, GENERIC_WRITE, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{SetKernelObjectSecurity, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{CreateDirectoryW, CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE};

/// The owner (this app) may do everything, and other people on the PC nothing.
const OPEN: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;OW)";
/// Without an administrator, the owner may only read and start what is there. Naming the owner
/// here also takes away the right every owner has, to change these rules again.
const SHUT: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;OW)";
/// The name of the copy. Windows shows it when it asks, as the program is not signed.
const NAME: &str = "Atomic Voice.exe";
const READ_CONTROL_AND_WRITE_DAC: u32 = 0x6_0000;

/// `C:\ProgramData`, from Windows itself: an environment variable can be changed by anyone.
pub fn program_data() -> Result<PathBuf, String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    // SAFETY: the text is ours to free, and is copied before.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None).map_err(|e| e.to_string())?;
        let s = p.to_string().map_err(|e| e.to_string());
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Calls `f` with the security descriptor for `sddl`.
fn with_rules<T>(sddl: &str, f: impl FnOnce(PSECURITY_DESCRIPTOR) -> windows::core::Result<T>) -> Result<T, String> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: Windows allocates the descriptor, and it lives until `f` has returned.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None).map_err(|e| e.to_string())?;
        let r = f(sd).map_err(|e| e.to_string());
        LocalFree(Some(HLOCAL(sd.0)));
        r
    }
}

fn attributes(sd: PSECURITY_DESCRIPTOR) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() }
}

fn set_rules(at: &File, sddl: &str) -> Result<(), String> {
    // SAFETY: the handle is open for as long as `at` lives.
    with_rules(sddl, |sd| unsafe { SetKernelObjectSecurity(HANDLE(at.as_raw_handle()), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, sd) })
}

/// Makes the folder and holds it, so that it cannot be renamed, removed or swapped.
fn new_folder(dir: &Path) -> Result<File, String> {
    const LIST_AND_READ_ATTRIBUTES: u32 = 0x81;
    const BACKUP_SEMANTICS_AND_OPEN_LINK: u32 = 0x0220_0000;
    const LINK: u32 = 0x400;
    let name = HSTRING::from(dir);
    // SAFETY: the strings and rules live through the call. Fails if anything has that name.
    with_rules(OPEN, |sd| unsafe { CreateDirectoryW(PCWSTR(name.as_ptr()), Some(&attributes(sd))) })?;
    let held = std::fs::OpenOptions::new()
        .access_mode(READ_CONTROL_AND_WRITE_DAC | LIST_AND_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(BACKUP_SEMANTICS_AND_OPEN_LINK)
        .open(dir)
        .map_err(|e| e.to_string())?;
    if held.metadata().map_err(|e| e.to_string())?.file_attributes() & LINK != 0 {
        return Err("the folder was swapped".into());
    }
    Ok(held)
}

fn open(file: &Path, share: u32) -> Result<File, String> {
    std::fs::OpenOptions::new().read(true).share_mode(share).open(file).map_err(|e| format!("{}: {e}", file.display()))
}

/// Writes a file that is closed to everyone from its first moment, and hands it back held for
/// reading, so that it cannot be written to, renamed or deleted.
fn new_file(file: &Path, data: &[u8]) -> Result<File, String> {
    let name = HSTRING::from(file);
    // The one who makes a file may write through this first handle, whatever the rules say.
    // SAFETY: the strings and rules live through the call, and the handle is ours alone.
    let mut first = with_rules(SHUT, |sd| unsafe {
        CreateFileW(PCWSTR(name.as_ptr()), GENERIC_WRITE.0, FILE_SHARE_READ, Some(&attributes(sd)), CREATE_NEW, FILE_ATTRIBUTE_NORMAL, None).map(|h| File::from_raw_handle(h.0))
    })?;
    first.write_all(data).and_then(|()| first.sync_all()).map_err(|e| e.to_string())?;
    // Windows starts no program that is open for writing. There is no moment without a handle.
    let between = open(file, FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)?;
    drop(first);
    let held = open(file, FILE_SHARE_READ.0)?;
    drop(between);
    Ok(held)
}

/// The checked copy. Removed when dropped.
pub struct Stage {
    dir: PathBuf,
    exe: PathBuf,
    file: Option<File>,
    folder: Option<File>,
}

impl Stage {
    pub fn exe(&self) -> &PathBuf {
        &self.exe
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.file = None;
        if let Some(folder) = self.folder.take() {
            let _ = set_rules(&folder, OPEN);
            drop(folder);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// Copies the program `source` into a new closed folder in `base`, and checks the copy.
pub fn stage(source: &Path, base: &Path, sha256: &str) -> Result<Stage, String> {
    stage_while(source, base, sha256, |_| ())
}

/// `meanwhile` is what someone else does right before the folder is closed.
fn stage_while(source: &Path, base: &Path, sha256: &str, meanwhile: impl FnOnce(&Path)) -> Result<Stage, String> {
    use ring::rand::SecureRandom;
    let mut r = [0u8; 16];
    ring::rand::SystemRandom::new().fill(&mut r).map_err(|_| "Windows gave no random numbers")?;
    let dir = base.join(format!("AtomicVoice-{}", r.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    let data = std::fs::read(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let exe = dir.join(NAME);
    // From here on, the folder is removed again if anything fails.
    let mut s = Stage { folder: Some(new_folder(&dir)?), dir, exe, file: None };
    s.file = Some(new_file(&s.exe, &data)?);
    meanwhile(&s.dir);
    set_rules(s.folder.as_ref().unwrap(), SHUT)?;
    for e in std::fs::read_dir(&s.dir).map_err(|e| e.to_string())? {
        let found = e.map_err(|e| e.to_string())?.file_name();
        if found != NAME {
            return Err(format!("{} was put beside the program", found.to_string_lossy()));
        }
    }
    let mut copy = Vec::new();
    s.file.as_mut().unwrap().read_to_end(&mut copy).map_err(|e| e.to_string())?;
    let got: String = Sha256::digest(&copy).iter().map(|b| format!("{b:02x}")).collect();
    if got != sha256 {
        return Err(format!("{} is not the one that came with this version", source.display()));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &[u8] = b"the program";

    fn sha(data: &[u8]) -> String {
        Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// An administrator may do all of it, and needs no trick.
    fn admin() -> bool {
        unsafe { windows::Win32::UI::Shell::IsUserAnAdmin().as_bool() }
    }

    /// A folder with the program in it, as the app's own one.
    fn place(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("av-locked-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // The path of an account with a Thai name.
        std::fs::create_dir_all(base.join("สมชาย")).unwrap();
        let source = base.join("สมชาย").join("mic-setup.exe");
        std::fs::write(&source, GOOD).unwrap();
        (base, source)
    }

    fn staged(base: &Path) -> usize {
        std::fs::read_dir(base).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("AtomicVoice-")).count()
    }

    /// Every way to get at the file or its folder that a program of the same user has.
    fn attack(dir: &Path) -> Vec<&'static str> {
        let exe = dir.join(NAME);
        let rules = |p: &Path, access| std::fs::OpenOptions::new().access_mode(access).custom_flags(0x0200_0000).open(p).is_ok();
        let mut done = vec![];
        let mut tried = |what, worked: bool| if worked { done.push(what) };
        tried("write", std::fs::OpenOptions::new().write(true).open(&exe).is_ok());
        tried("the file's rules", rules(&exe, 0x4_0000));
        tried("the file's owner", rules(&exe, 0x8_0000));
        tried("rename", std::fs::rename(&exe, dir.join("other.exe")).is_ok());
        tried("delete", std::fs::remove_file(&exe).is_ok());
        tried("move the folder", std::fs::rename(dir, dir.with_extension("moved")).is_ok());
        done
    }

    #[test]
    fn a_swapped_program_is_not_started() {
        let (base, source) = place("swapped");
        std::fs::write(&source, b"the pr0gram").unwrap();
        assert!(stage(&source, &base, &sha(GOOD)).err().unwrap().contains("not the one"));
        assert!(stage(&source, &base, "").is_err(), "a build that knows no program starts none");
        assert_eq!(staged(&base), 0, "no folder is left behind");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn nothing_can_be_changed_after_the_check() {
        let (base, source) = place("after");
        let s = stage(&source, &base, &sha(GOOD)).unwrap();
        // The file it came from no longer matters.
        std::fs::write(&source, b"bad").unwrap();
        if !admin() {
            assert_eq!(attack(&s.dir), Vec::<&str>::new());
            assert!(std::fs::write(s.dir.join("version.dll"), "x").is_err());
            assert!(std::fs::create_dir(s.dir.join(format!("{NAME}.local"))).is_err());
            assert!(std::fs::OpenOptions::new().access_mode(0x4_0000).custom_flags(0x0200_0000).open(&s.dir).is_err(), "the folder's rules");
        }
        assert_eq!(std::fs::read(s.exe()).unwrap(), GOOD, "it can still be read and started");
        let dir = s.dir.clone();
        drop(s);
        assert!(!dir.exists(), "removed afterwards");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// While the folder still takes files, nobody gets a hold on the program that lasts.
    #[test]
    fn nothing_can_be_changed_before_the_check_either() {
        let (base, source) = place("before");
        let mut done = vec![];
        let s = stage_while(&source, &base, &sha(GOOD), |dir| done = attack(dir)).unwrap();
        if !admin() {
            assert_eq!(done, Vec::<&str>::new());
        }
        drop(s);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_dll_planted_in_time_stops_the_start() {
        let (base, source) = place("planted");
        let r = stage_while(&source, &base, &sha(GOOD), |dir| std::fs::write(dir.join("version.dll"), "x").unwrap());
        assert!(r.err().unwrap().contains("version.dll"));
        assert_eq!(staged(&base), 0);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_folder_or_junction_that_is_there_already_is_not_used() {
        let (base, _) = place("junction");
        let there = base.join("there");
        std::fs::create_dir(&there).unwrap();
        assert!(new_folder(&there).is_err());
        let link = base.join("link");
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&there).stdout(std::process::Stdio::null()).status().unwrap();
        assert!(made.success());
        assert!(new_folder(&link).is_err());
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// A real program from the closed folder, started as any other: held like this, it can run.
    #[test]
    fn the_copy_can_be_started() {
        let (base, _) = place("start");
        let source = base.join("stand-in.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &source).unwrap();
        let s = stage(&source, &base, &sha(&std::fs::read(&source).unwrap())).unwrap();
        let out = std::process::Command::new(s.exe()).args(["--list", "no-such-test"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        drop(s);
        assert_eq!(staged(&base), 0);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn program_data_is_where_windows_says() {
        assert!(program_data().unwrap().is_dir());
    }
}
