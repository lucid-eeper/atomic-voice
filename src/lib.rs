//! Voice: low-latency mic processing for a Shure MV7X on a Focusrite Scarlett Solo.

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
pub mod fx;
#[cfg(test)]
mod fx_eval;
pub mod logo;
pub mod measure;
pub mod meters;
pub mod models;
pub mod ns;
#[cfg(windows)]
pub mod nvafx;
#[cfg(windows)]
pub mod nvprofile;
pub mod ocr;
pub mod params;
pub mod pdf;
pub mod playback;
pub mod reader;
pub mod readskip;
pub mod record;
pub mod rvc;
pub mod settings;
pub mod shot;
pub mod takebook;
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
