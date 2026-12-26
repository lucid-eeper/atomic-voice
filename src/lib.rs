//! Voice: low-latency mic processing for a Shure MV7X on a Focusrite Scarlett Solo.

pub mod bookout;
pub mod addons;
pub mod applog;
pub mod audio_watch;
#[cfg(windows)]
pub mod asio_in;
pub mod devices;
pub mod dsp;
pub mod edit;
pub mod engine;
pub mod flexasio;
pub mod file;
pub mod front_app;
pub mod fx;
mod shift;
#[cfg(test)]
mod fx_eval;
pub mod logo;
pub mod measure;
pub mod meters;
pub(crate) mod mic_link;
pub(crate) mod mic_setup;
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
pub mod wasapi_in;
#[cfg(windows)]
pub mod wasapi_out;
pub mod startup;
