//! Keeps the random-clicks test (`ui_monkey.rs`) away from the PC it runs on: while it is on,
//! nothing opens a window or an audio device, downloads, or changes the user's files or Windows.

#[cfg(test)]
thread_local! { static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// Only this thread, so tests beside it are not affected.
#[cfg(test)]
pub(crate) fn keep_off() {
    OFF.with(|o| o.set(true));
}

#[cfg(test)]
pub(crate) fn off() -> bool {
    OFF.with(|o| o.get())
}

#[cfg(not(test))]
#[inline(always)]
pub(crate) const fn off() -> bool {
    false
}
