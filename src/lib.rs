//! Voice: low-latency mic processing for a Shure MV7X on a Focusrite Scarlett Solo.

/// `eprintln!` that carries on when nobody can read it: started from a program that has closed
/// since, the real one would end the thread it is called from (seen on the audio thread).
#[macro_export]
macro_rules! say {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($t)*);
    }};
}

pub mod bookout;
pub mod addons;
pub mod applog;
pub mod audio_watch;
pub mod autoeq;
#[cfg(windows)]
pub mod asio_in;
pub mod denoisers;
pub mod devices;
pub mod dsp;
pub mod edit;
pub mod engine;
pub mod flexasio;
pub mod file;
pub mod front_app;
mod hands;
#[cfg(test)]
mod hostile;
pub mod fx;
mod shift;
#[cfg(test)]
mod fx_eval;
pub mod logo;
pub mod measure;
pub mod meters;
pub(crate) mod mic_link;
pub mod mic_setup;
#[cfg(windows)]
mod locked;
pub(crate) mod phones;
pub mod room3d;
pub mod models;
pub mod mp3;
pub mod ns;
#[cfg(windows)]
pub mod muted_ear;
pub mod nvafx;
#[cfg(windows)]
pub mod nvprofile;
pub mod ocr;
pub mod params;
pub mod pdf;
pub mod playback;
pub mod proof;
pub mod reader;
pub mod readskip;
pub mod record;
pub mod redo;
#[cfg(feature = "ai-voice")]
pub mod rvc;
/// Without the ai-voice feature: a bridge type that does nothing, so the engine needs no changes.
#[cfg(not(feature = "ai-voice"))]
#[path = "rvc_off.rs"]
pub mod rvc;
pub mod settings;
pub mod shot;
pub mod chain;
pub mod stages;
pub mod takebook;
pub mod tidy;
pub mod voicecheck;
pub mod wordnotes;
pub mod takepic;
pub mod takewatch;
pub mod sysfont;
pub mod spectrum;
pub mod test_build;
pub mod speech;
#[cfg(windows)]
pub mod tray;
pub mod ui;
pub mod updater;
#[cfg(windows)]
pub mod uninstall;
#[cfg(windows)]
pub mod wasapi_in;
#[cfg(windows)]
pub mod wasapi_out;
pub mod startup;
