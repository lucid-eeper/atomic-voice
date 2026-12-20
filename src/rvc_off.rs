//! Stand-in for `rvc.rs` in builds without the `ai-voice` feature (public builds).
//! AI Voice is paused there while its legal requirements are reviewed: no setup
//! script, no Python worker and no voice models. The engine keeps an
//! `Option<Arc<RvcBridge>>` that is always `None`, so these methods never run.

/// Never constructed in builds without the `ai-voice` feature.
pub struct RvcBridge {
    _private: (),
}

impl RvcBridge {
    pub fn update_params(&self, _pitch_st: f32, _index_rate: f32, _chunk_ms: f32, _protect: f32) {}

    pub fn process_frame(&self, _frame: &mut [f32; 480], _enabled: bool, _mix: f32) {}
}
