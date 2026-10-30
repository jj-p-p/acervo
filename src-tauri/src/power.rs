//! Evita que el equipo entre en suspensión mientras corre un trabajo largo (análisis,
//! importación, verificación, liberar espacio, conversión de video).
//!
//! `SetThreadExecutionState` vale por hilo: el guardián se crea y se suelta en el mismo hilo
//! que hace el trabajo. Al soltarlo (también durante un pánico, porque `Drop` corre al
//! desenrollar) se vuelve al estado normal; si el hilo terminara sin soltarlo, Windows
//! también lo limpia. La pantalla sí puede apagarse: solo se mantiene despierto el sistema.

const ES_CONTINUOUS: u32 = 0x8000_0000;
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

#[cfg(windows)]
fn set_state(flags: u32) {
    // SAFETY: función de Win32 sin punteros; solo cambia el estado de energía del hilo.
    unsafe {
        SetThreadExecutionState(flags);
    }
}

#[cfg(not(windows))]
fn set_state(_flags: u32) {}

/// Flags que pide el guardián mientras existe y al soltarse.
pub const AWAKE_FLAGS: u32 = ES_CONTINUOUS | ES_SYSTEM_REQUIRED;
pub const RELEASE_FLAGS: u32 = ES_CONTINUOUS;

/// Mantiene el sistema despierto mientras exista. No es `Send`: se suelta en su mismo hilo.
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
        // Continuo + sistema requerido mientras dura; al soltar, solo continuo (estado normal).
        assert_eq!(AWAKE_FLAGS, 0x8000_0001);
        assert_eq!(RELEASE_FLAGS, 0x8000_0000);
        assert_eq!(AWAKE_FLAGS & 0x0000_0002, 0, "no fuerza la pantalla encendida");
    }

    #[cfg(windows)]
    #[test]
    fn the_guard_sets_and_clears_the_thread_state() {
        // SetThreadExecutionState devuelve el estado anterior: así se observa el efecto.
        std::thread::spawn(|| {
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            {
                let _g = KeepAwake::new();
                let during = unsafe { SetThreadExecutionState(AWAKE_FLAGS) };
                assert_eq!(during & AWAKE_FLAGS, AWAKE_FLAGS, "el guardián pidió mantener despierto");
            }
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
            let after = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            assert_eq!(after & ES_SYSTEM_REQUIRED, 0);
        })
        .join()
        .unwrap();
    }
}
