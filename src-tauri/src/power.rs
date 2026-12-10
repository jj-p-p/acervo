//! Prevents the machine from going to sleep while a long job runs (analysis,
//! import, verification, freeing space, video conversion).
//!
//! `SetThreadExecutionState` is per thread: the guard is created and dropped on the same thread
//! that does the work. When dropped (also during a panic, because `Drop` runs on
//! unwinding) it goes back to the normal state; if the thread ended without dropping it, Windows
//! also clears it. The screen may turn off: only the system is kept awake.

const ES_CONTINUOUS: u32 = 0x8000_0000;
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

#[cfg(windows)]
fn set_state(flags: u32) {
    // SAFETY: Win32 function without pointers; it only changes the thread's power state.
    // SAFETY: SetThreadExecutionState takes only a flags value and affects the calling thread; there are no pointers to keep valid.
    unsafe {
        SetThreadExecutionState(flags);
    }
}

#[cfg(not(windows))]
fn set_state(_flags: u32) {}

/// Flags the guard requests while it exists and when dropped.
pub const AWAKE_FLAGS: u32 = ES_CONTINUOUS | ES_SYSTEM_REQUIRED;
pub const RELEASE_FLAGS: u32 = ES_CONTINUOUS;

/// Keeps the system awake while it exists. It is not `Send`: it is dropped on its own thread.
pub struct KeepAwake {
    _not_send: std::marker::PhantomData<*const ()>,
}

impl KeepAwake {
    pub fn new() -> Self {
        set_state(AWAKE_FLAGS);
        Self { _not_send: std::marker::PhantomData }
    }
}

impl Default for KeepAwake {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        set_state(RELEASE_FLAGS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_keep_the_system_awake_and_release_back_to_normal() {
        // Continuous + system required while it lasts; when dropped, continuous only (normal state).
        assert_eq!(AWAKE_FLAGS, 0x8000_0001);
        assert_eq!(RELEASE_FLAGS, 0x8000_0000);
        assert_eq!(AWAKE_FLAGS & 0x0000_0002, 0, "no fuerza la pantalla encendida");
    }

    #[cfg(windows)]
    #[test]
    fn the_guard_sets_and_clears_the_thread_state() {
        // SetThreadExecutionState returns the previous state: this is how the effect is observed.
        std::thread::spawn(|| {
            // SAFETY: ES_CONTINUOUS is a flags value with no pointers; the call only changes this thread's execution state.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            {
                let _g = KeepAwake::new();
                // SAFETY: same as above: AWAKE_FLAGS is a plain value and the return value (the previous state) is only read.
                let during = unsafe { SetThreadExecutionState(AWAKE_FLAGS) };
                assert_eq!(during & AWAKE_FLAGS, AWAKE_FLAGS, "el guardián pidió mantener despierto");
            }
            // SAFETY: plain flags value; restores the thread's normal state at the end of the test.
            let after = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            assert_eq!(after & ES_SYSTEM_REQUIRED, 0, "al soltarlo vuelve al estado normal");
        })
        .join()
        .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_panic_inside_the_job_still_releases_the_state() {
        std::thread::spawn(|| {
            let r = std::panic::catch_unwind(|| {
                let _g = KeepAwake::new();
                panic!("falla del trabajo");
            });
            assert!(r.is_err());
            // SAFETY: plain flags value on the calling thread; the previous state is only read.
            let after = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            assert_eq!(after & ES_SYSTEM_REQUIRED, 0);
        })
        .join()
        .unwrap();
    }
}
