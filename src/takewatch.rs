//! Notices when recordings leave the save folder, or come back to it, while their list is shown.
//! One thread looks once a second, so a slow or sleeping disk never holds up the window; it
//! waits without doing anything while there is no list to look after.

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(1);
/// Some programs save by deleting a file and writing it again: missing only counts after this.
const AGAIN: Duration = Duration::from_millis(150);

pub struct TakeWatch {
    tx: Sender<Vec<PathBuf>>,
    rx: Receiver<HashSet<PathBuf>>,
    files: Vec<PathBuf>,
}

/// Only what is certain: a disk that does not answer says nothing about the file.
fn missing(p: &Path) -> Option<bool> {
    match std::fs::metadata(p) {
        Ok(_) => Some(false),
        Err(e) if e.kind() == ErrorKind::NotFound => Some(true),
        Err(_) => None,
    }
}

impl TakeWatch {
    /// `news` is called when there is something to `poll`.
    pub fn new(news: impl Fn() + Send + 'static) -> Self {
        let (tx, jobs) = unbounded::<Vec<PathBuf>>();
        let (out, rx) = unbounded();
        let _ = std::thread::Builder::new().name("voice-take-watch".into()).spawn(move || {
            let mut files: Vec<PathBuf> = Vec::new();
            // A file that was never there cannot have left.
            let mut seen = HashSet::new();
            let mut told = HashSet::new();
            loop {
                let next = if files.is_empty() { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { jobs.recv_timeout(EVERY) };
                match next {
                    Ok(f) => files = f,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if files.is_empty() {
                    continue;
                }
                let mut gone = HashSet::new();
                for f in &files {
                    let mut m = missing(f);
                    if m == Some(true) && seen.contains(f) && !told.contains(f) {
                        std::thread::sleep(AGAIN);
                        m = missing(f);
                    }
                    match m {
                        Some(false) => {
                            seen.insert(f.clone());
                        }
                        Some(true) if seen.contains(f) => {
                            gone.insert(f.clone());
                        }
                        None if told.contains(f) => {
                            gone.insert(f.clone());
                        }
                        _ => {}
                    }
                }
                if gone != told {
                    told = gone.clone();
                    if out.send(gone).is_err() {
                        return;
                    }
                    news();
                }
            }
        });
        TakeWatch { tx, rx, files: Vec::new() }
    }

    /// The files to look after from now on; none = rest.
    pub fn look_after(&mut self, files: Vec<PathBuf>) {
        if files != self.files {
            self.files = files.clone();
            let _ = self.tx.send(files);
        }
    }

    /// The files that are gone, when that changed.
    pub fn poll(&self) -> Option<HashSet<PathBuf>> {
        self.rx.try_iter().last()
    }
}
