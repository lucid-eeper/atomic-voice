//! Puts the plugin for cable-free mode on a mic and takes it off again. The work needs
//! administrator rights, so a small program beside ours, mic-setup.exe, does it. It carries the
//! plugin inside itself. Our folder can be written to by every program of the user, so what is
//! started is a checked copy in a closed folder (see locked.rs), never the file beside us.
//! The copy is named "Atomic Voice.exe", because Windows shows that name when it asks.

/// What mic-setup.exe is asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Job {
    Install { mic: String },
    /// Off and on again, after Windows or a driver undid part of it.
    Repair { mic: String },
    Remove,
    /// The headphone effect on the playback device `id`; `again` when it is on some device already.
    Phones { id: String, name: String, again: bool },
    /// Off and on again on the device it is on: it was damaged, or came with an older version.
    PhonesRepair { id: String, name: String },
    PhonesOff,
}

impl Job {
    /// About the headphones, not the mic.
    pub(crate) fn phones(&self) -> bool {
        matches!(self, Job::Phones { .. } | Job::PhonesRepair { .. } | Job::PhonesOff)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The person chose No when Windows asked.
    Refused,
    /// This mic can't take the plugin; nothing was changed.
    Unfit(String),
    /// It did not work, and everything is back as it was.
    Undone,
    /// It did not work, and part of the plugin is still there.
    Left,
}

/// The mics the plugin may go on. On a virtual cable it would only change what the cable carries.
pub(crate) fn real_mics(inputs: &[String]) -> Vec<String> {
    let virtual_one = |n: &str| ["cable", "virtual", "voicemeeter", "vb-audio", "stereo mix"].iter().any(|w| n.to_lowercase().contains(w));
    inputs.iter().filter(|n| !virtual_one(n)).cloned().collect()
}

/// Which of these the person most likely speaks into: the one in use now, or the one that shares
/// a maker's name with the ASIO driver in use. Empty when that is not clear.
pub(crate) fn likely_mic(mics: &[String], in_use: &str) -> String {
    if let Some(m) = mics.iter().find(|m| *m == in_use) {
        return m.clone();
    }
    let words = |n: &str| -> Vec<String> {
        n.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 3 && !["asio", "audio", "driver", "device", "microphone"].contains(w))
            .map(str::to_string)
            .collect()
    };
    let wanted = words(in_use);
    let mut like = mics.iter().filter(|m| words(m).iter().any(|w| wanted.contains(w)));
    match (like.next(), like.next(), mics) {
        (Some(m), None, _) | (None, _, [m]) => m.clone(),
        _ => String::new(),
    }
}

/// The exit codes of mic-setup.exe.
fn outcome(code: u32) -> Outcome {
    match code {
        0 => Outcome::Done,
        1 => Outcome::Undone,
        _ => Outcome::Left,
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    const NO_WINDOW: u32 = 0x0800_0000;

    /// What mic-setup.exe must be, from build.rs. Empty in a build without one.
    const SETUP: &str = env!("MIC_SETUP_SHA256");

    /// The setup program beside us. Not to be started as administrator.
    fn tool() -> Option<PathBuf> {
        tool_in(std::env::current_exe().ok()?.parent()?)
    }

    fn tool_in(dir: &Path) -> Option<PathBuf> {
        let tool = dir.join("mic-setup.exe");
        (!SETUP.is_empty() && tool.is_file()).then_some(tool)
    }

    pub fn available() -> bool {
        tool().is_some()
    }

    /// For the uninstaller: takes both plugins off with one question from Windows, with the setup
    /// program in `dir`. `Err` if it is missing or not the right one: then nothing was started.
    pub fn take_all_off(dir: &Path) -> Result<Outcome, String> {
        start(&tool_in(dir).ok_or("the setup program is missing")?, "everything remove")
    }

    /// Asks without administrator rights. `Err` holds the reason, if there is one.
    fn ask(args: &[&str]) -> Result<(), String> {
        let tool = tool().ok_or("")?;
        let out = std::process::Command::new(tool).args(args).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        Err(text.lines().rev().find_map(|l| l.strip_prefix("FAILED: ")).unwrap_or_default().to_string())
    }

    pub fn needs_repair() -> bool {
        available() && ask(&["intact"]).is_err()
    }

    pub fn phones_need_repair() -> bool {
        available() && ask(&["headphones", "intact"]).is_err()
    }

    pub fn run(job: &Job) -> Outcome {
        let Some(tool) = tool() else { return Outcome::Undone };
        let args = match job {
            Job::Install { mic } | Job::Repair { mic } => {
                let Some(id) = crate::wasapi_in::id_of_mic(mic) else {
                    return Outcome::Unfit("Windows can't find this mic right now".into());
                };
                if let Err(why) = ask(&["fits", &id]) {
                    return Outcome::Unfit(why);
                }
                let verb = if matches!(job, Job::Repair { .. }) { "repair" } else { "install" };
                format!("{verb} {id}")
            }
            Job::Remove => "remove".to_string(),
            Job::Phones { id, .. } | Job::PhonesRepair { id, .. } => {
                if let Err(why) = ask(&["headphones", "fits", id]) {
                    return Outcome::Unfit(why);
                }
                let verb = if matches!(job, Job::Phones { again: false, .. }) { "install" } else { "repair" };
                format!("headphones {verb} {id}")
            }
            Job::PhonesOff => "headphones remove".to_string(),
        };
        start(&tool, &args).unwrap_or_else(|why| {
            crate::applog::event("plugin", format!("not started: {why}"));
            Outcome::Undone
        })
    }

    /// Starts a checked copy of `tool` as administrator and waits for it. `Err` if it is not the
    /// one that came with this version.
    fn start(tool: &Path, args: &str) -> Result<Outcome, String> {
        let safe = crate::locked::program_data().and_then(|base| crate::locked::stage(tool, &base, SETUP))?;
        let (file, args) = (HSTRING::from(safe.exe().as_path()), HSTRING::from(args));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            // So that Windows' question comes to the front, also for the uninstaller.
            hwnd: unsafe { GetForegroundWindow() },
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: 0, // no console window
            ..Default::default()
        };
        // SAFETY: the strings live until the call returns, and the handle is ours to close.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let started = ShellExecuteExW(&mut info);
            let result = match started {
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Outcome::Refused,
                Err(_) => Outcome::Undone,
                Ok(()) => {
                    let mut code = u32::MAX;
                    WaitForSingleObject(info.hProcess, INFINITE);
                    let _ = GetExitCodeProcess(info.hProcess, &mut code);
                    let _ = CloseHandle(info.hProcess);
                    outcome(code)
                }
            };
            if com {
                CoUninitialize();
            }
            // Until here nobody could change or swap the program.
            drop(safe);
            Ok(result)
        }
    }
}

#[cfg(windows)]
pub use win::take_all_off;
#[cfg(windows)]
pub(crate) use win::{available, needs_repair, phones_need_repair, run};

#[cfg(not(windows))]
pub(crate) fn available() -> bool {
    false
}

#[cfg(not(windows))]
pub(crate) fn needs_repair() -> bool {
    false
}

#[cfg(not(windows))]
pub(crate) fn run(_: &Job) -> Outcome {
    Outcome::Undone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_never_suggests_a_cable_or_guesses_between_two_mics() {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let all = list(&["CABLE Output (VB-Audio Virtual Cable)", "Analogue 1 + 2 (3- Maker USB Audio)", "Microphone Array (Laptop(R) Audio)"]);
        let mics = real_mics(&all);
        assert_eq!(mics, all[1..]);
        assert_eq!(likely_mic(&mics, &all[2]), all[2]);
        assert_eq!(likely_mic(&mics, "Maker USB ASIO"), all[1], "the ASIO driver of the same maker");
        assert_eq!(likely_mic(&mics, &all[0]), "");
        assert_eq!(likely_mic(&mics, ""), "");
        assert_eq!(likely_mic(&mics[..1], ""), all[1], "the only one there is");
        assert_eq!(likely_mic(&[], ""), "");
        let twins = list(&["Microphone (Maker One)", "Microphone (Maker Two)"]);
        assert_eq!(likely_mic(&twins, "Maker ASIO"), "", "two of the same maker");
    }

    #[test]
    fn only_a_clean_end_counts_as_done() {
        assert_eq!(outcome(0), Outcome::Done);
        assert_eq!(outcome(1), Outcome::Undone);
        // Unfinished undo, a crash, or a program that was ended from outside.
        for code in [2, 101, 0xC000_0005, u32::MAX] {
            assert_eq!(outcome(code), Outcome::Left);
        }
    }
}
