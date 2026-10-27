//! Conversión de UTC a hora local con las reglas de zona horaria de Windows vigentes en la
//! fecha convertida (ADR-0006). `SystemTimeToTzSpecificLocalTimeEx` con la zona dinámica
//! aplica las reglas de horario de verano del año correspondiente, no las de hoy.

use acervo_meta::DateTime;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Time::{
    FileTimeToSystemTime, GetDynamicTimeZoneInformation, SystemTimeToFileTime,
    SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTimeEx,
    DYNAMIC_TIME_ZONE_INFORMATION,
};

/// Segundos entre 1601-01-01 (época de FILETIME) y 1970-01-01.
const EPOCH_DIFF: i64 = 11_644_473_600;

fn unix_to_systemtime(unix: i64) -> Option<SYSTEMTIME> {
    let ticks = (unix.checked_add(EPOCH_DIFF)?).checked_mul(10_000_000)?;
    if ticks < 0 {
        return None;
    }
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut st = SYSTEMTIME::default();
    unsafe { FileTimeToSystemTime(&ft, &mut st) }.ok()?;
    Some(st)
}

fn systemtime_to_unix(st: &SYSTEMTIME) -> Option<i64> {
    let mut ft = FILETIME::default();
    unsafe { SystemTimeToFileTime(st, &mut ft) }.ok()?;
    let ticks = ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64;
    Some(ticks / 10_000_000 - EPOCH_DIFF)
}

fn to_dt(st: &SYSTEMTIME) -> DateTime {
    DateTime {
        year: st.wYear as i32,
        month: st.wMonth as u8,
        day: st.wDay as u8,
        hour: st.wHour as u8,
        minute: st.wMinute as u8,
        second: st.wSecond as u8,
    }
}

fn current_zone() -> DYNAMIC_TIME_ZONE_INFORMATION {
    let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
    unsafe { GetDynamicTimeZoneInformation(&mut tz) };
    tz
}

/// Hora de pared local del instante UTC `unix`. Si Windows no puede convertir (fechas
/// anteriores a 1601), devuelve la hora UTC tal cual.
pub fn utc_to_local(unix: i64) -> DateTime {
    let Some(utc) = unix_to_systemtime(unix) else {
        return DateTime::from_unix(unix);
    };
    let tz = current_zone();
    let mut local = SYSTEMTIME::default();
    if unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(&tz), &utc, &mut local) }.is_ok() {
        to_dt(&local)
    } else {
        DateTime::from_unix(unix)
    }
}

/// Inversa de [`utc_to_local`] (para pruebas y para el ajuste de fechas).
pub fn local_to_utc(dt: &DateTime) -> Option<i64> {
    let local = SYSTEMTIME {
        wYear: dt.year as u16,
        wMonth: dt.month as u16,
        wDayOfWeek: 0,
        wDay: dt.day as u16,
        wHour: dt.hour as u16,
        wMinute: dt.minute as u16,
        wSecond: dt.second as u16,
        wMilliseconds: 0,
    };
    let tz = current_zone();
    let mut utc = SYSTEMTIME::default();
    unsafe { TzSpecificLocalTimeToSystemTimeEx(Some(&tz), &local, &mut utc) }.ok()?;
    systemtime_to_unix(&utc)
}
