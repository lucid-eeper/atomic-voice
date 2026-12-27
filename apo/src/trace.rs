//! What the plugin did inside Windows' audio engine, written to the Application event log under
//! the name "Atomic Voice Mic". Only in builds with the `trace` feature, for a trial: the engine
//! says nothing when an effect does not start, and it may not write files.
//!
//! Never call this from `APOProcess`: it waits for another process.

use crate::shared::{probe, SERVICE_ACCESS};
use std::ffi::c_void;
use std::sync::Once;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::*;
use windows::Win32::System::EventLog::{DeregisterEventSource, RegisterEventSourceW, ReportEventW, EVENTLOG_INFORMATION_TYPE};
use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, OpenProcessToken};

pub fn say(text: &str) {
    let text = HSTRING::from(text);
    // SAFETY: plain calls; the text outlives them.
    unsafe {
        if let Ok(log) = RegisterEventSourceW(PCWSTR::null(), w!("Atomic Voice Mic")) {
            let _ = ReportEventW(log, EVENTLOG_INFORMATION_TYPE, 0, 1, None, 0, Some(&[PCWSTR(text.as_ptr())]), None);
            let _ = DeregisterEventSource(log);
        }
    }
}

/// Once per process: who we are, and which ways to reach the app are open.
pub fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
        say(&format!("loaded by {exe}\n{}", token().unwrap_or_else(|e| format!("token: {e}"))));
        // SAFETY: a plain question.
        let session = unsafe { WTSGetActiveConsoleSessionId() };
        let mut lines = vec![];
        for name in [r"Global\AtomicVoiceMicProbe".to_string(), format!(r"Session\{session}\AtomicVoiceMicProbe")] {
            lines.push(format!("open {name}: {}", show(probe::open(&name))));
        }
        for (what, access) in [("our access list", Some(SERVICE_ACCESS)), ("no access list", None)] {
            for place in ["Global", "Local"] {
                lines.push(format!("create in {place}, {what}: {}", show(probe::create(&format!(r"{place}\AtomicVoiceMicProbe2"), access).map(drop))));
            }
        }
        say(&lines.join("\n"));
    });
}

pub fn show<T>(r: windows::core::Result<T>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => e.to_string(),
    }
}

/// SAFETY: `sid` is valid.
unsafe fn name(sid: PSID) -> String {
    let mut text = PWSTR::null();
    if ConvertSidToStringSidW(sid, &mut text).is_err() {
        return "?".into();
    }
    let s = text.to_string().unwrap_or_default();
    LocalFree(Some(HLOCAL(text.0.cast())));
    s
}

fn token() -> windows::core::Result<String> {
    // SAFETY: every answer is read from a buffer of the size Windows asked for, aligned for
    // pointers, as the structure that belongs to the question.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let ask = |what: TOKEN_INFORMATION_CLASS| {
            let mut size = 0;
            let _ = GetTokenInformation(token, what, None, 0, &mut size);
            let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(8)];
            let room = (buffer.len() * 8) as u32;
            GetTokenInformation(token, what, Some(buffer.as_mut_ptr().cast::<c_void>()), room, &mut size).map(|()| buffer)
        };
        let sids = |b: &[u64]| {
            let g = &*b.as_ptr().cast::<TOKEN_GROUPS>();
            std::slice::from_raw_parts(g.Groups.as_ptr(), g.GroupCount as usize).iter().map(|s| name(s.Sid)).collect::<Vec<_>>().join(" ")
        };
        let mut lines = vec![];
        let mut line = |what: &str, r: windows::core::Result<String>| lines.push(format!("{what}: {}", r.unwrap_or_else(|e| e.to_string())));
        let mut session = 0;
        line("session", ProcessIdToSessionId(GetCurrentProcessId(), &mut session).map(|()| session.to_string()));
        line("user", ask(TokenUser).map(|b| name((*b.as_ptr().cast::<TOKEN_USER>()).User.Sid)));
        line("integrity", ask(TokenIntegrityLevel).map(|b| name((*b.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid)));
        line("app container", ask(TokenIsAppContainer).map(|b| (b[0] as u32).to_string()));
        line("groups", ask(TokenGroups).map(|b| sids(&b)));
        line("restricted to", ask(TokenRestrictedSids).map(|b| sids(&b)));
        line("privileges", ask(TokenPrivileges).map(|b| {
            let p = &*b.as_ptr().cast::<TOKEN_PRIVILEGES>();
            let all = std::slice::from_raw_parts(p.Privileges.as_ptr(), p.PrivilegeCount as usize);
            all.iter().map(|p| format!("{}:{}", p.Luid.LowPart, p.Attributes.0)).collect::<Vec<_>>().join(" ")
        }));
        let _ = CloseHandle(token);
        Ok(lines.join("\n"))
    }
}
