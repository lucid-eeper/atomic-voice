//! Voice: low-latency mic processing for a Shure MV7X on a Focusrite Scarlett Solo.

pub mod devices;
pub mod dsp;
pub mod engine;
pub mod file;
pub mod measure;
pub mod ns;
pub mod params;
pub mod reader;
pub mod record;
pub mod settings;
pub mod ui;
#[cfg(windows)]
pub mod wasapi_in;
pub mod startup;
