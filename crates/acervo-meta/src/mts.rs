//! AVCHD (`.MTS`, `.M2TS`): fecha de grabación del bloque MDPM.
//!
//! Las cámaras AVCHD (Sony a6000 incluida) guardan la fecha en un SEI H.264 de tipo
//! `user_data_unregistered` con el UUID 17ee8c60-f84d-11d9-8cd6-0800200c9a66 seguido de
//! "MDPM" ("ModifiedDVPackMeta"): un byte con la cantidad de entradas y entradas de 5 bytes
//! (etiqueta + 4 datos). Referencia: ExifTool, `lib/Image/ExifTool/H264.pm`
//! (`%Image::ExifTool::H264::MDPM`, etiquetas 0x18 y 0x19, y `ProcessSEI`):
//! - 0x18: [zona, año alto BCD, año bajo BCD, mes BCD]
//! - 0x19: [día, hora, minuto, segundo] en BCD
//! - Byte de zona: 0x40 horario de verano, 0x20 signo negativo, `(zona >> 1) & 0x0f` horas,
//!   0x01 media hora. ExifTool muestra el desfase sin sumar el horario de verano; aquí se
//!   hace lo mismo. La hora es de pared local, que es lo único que se usa para nombrar.
//!
//! El NAL viaja fragmentado en paquetes TS, así que se concatenan los payloads de cada PID
//! antes de buscar, y se quitan los bytes de prevención de emulación (00 00 03 → 00 00).

use crate::reader::{find, read_upto, Src};
use crate::{DateTime, MediaMeta, MetaError, TimeBasis, TimeOrigin, Timestamp};

const UUID_MDPM: [u8; 20] = [
    0x17, 0xee, 0x8c, 0x60, 0xf8, 0x4d, 0x11, 0xd9, 0x8c, 0xd6, 0x08, 0x00, 0x20, 0x0c, 0x9a, 0x66, b'M', b'D',
    b'P', b'M',
];
const WINDOW: u64 = 4 * 1024 * 1024;
const MAX_PIDS: usize = 64;

/// Tamaño de paquete (188 TS o 192 M2TS) y desplazamiento del byte de sincronía.
pub(crate) fn packet_layout(b: &[u8]) -> Option<(usize, usize)> {
    let sync = |off: usize, step: usize| (0..3).all(|i| b.get(off + i * step) == Some(&0x47));
    if sync(0, 188) {
        Some((188, 0))
    } else if sync(4, 192) {
        Some((192, 4))
    } else {
        None
    }
}

/// Payloads concatenados por PID de una ventana de paquetes alineados.
fn payloads(window: &[u8], pkt: usize, sync_off: usize) -> Vec<(u16, Vec<u8>)> {
    let mut pids: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut p = 0usize;
    while p + pkt <= window.len() {
        let s = &window[p + sync_off..p + sync_off + 188];
        p += pkt;
        if s[0] != 0x47 {
            continue;
        }
        let pid = (((s[1] & 0x1f) as u16) << 8) | s[2] as u16;
        let afc = (s[3] >> 4) & 0x03;
        if afc & 0x01 == 0 || pid == 0x1fff {
            continue;
        }
        let mut start = 4usize;
        if afc & 0x02 != 0 {
            start += 1 + s[4] as usize;
        }
        if start >= 188 {
            continue;
        }
        let payload = &s[start..];
        if let Some((_, buf)) = pids.iter_mut().find(|(id, _)| *id == pid) {
            buf.extend_from_slice(payload);
        } else if pids.len() < MAX_PIDS {
            pids.push((pid, payload.to_vec()));
        }
    }
    pids
}

/// Quita los bytes de prevención de emulación de H.264.
pub(crate) fn unescape(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut zeros = 0;
    for &x in b {
        if zeros >= 2 && x == 0x03 {
            zeros = 0;
            continue;
        }
        zeros = if x == 0 { zeros + 1 } else { 0 };
        out.push(x);
    }
    out
}

fn bcd(b: u8) -> Option<u8> {
    let (hi, lo) = (b >> 4, b & 0x0f);
    (hi <= 9 && lo <= 9).then_some(hi * 10 + lo)
}

/// Interpreta el bloque que empieza justo después de "MDPM".
pub(crate) fn parse_mdpm(b: &[u8]) -> Option<Timestamp> {
    let n = *b.first()? as usize;
    let mut date: Option<[u8; 4]> = None;
    let mut time: Option<[u8; 4]> = None;
    for i in 0..n {
        let e = b.get(1 + i * 5..1 + i * 5 + 5)?;
        let data = [e[1], e[2], e[3], e[4]];
        match e[0] {
            0x18 => date = Some(data),
            0x19 => time = Some(data),
            _ => {}
        }
    }
    let (d, t) = (date?, time?);
    let year = bcd(d[1])? as i32 * 100 + bcd(d[2])? as i32;
    let dt = DateTime::new(year, bcd(d[3])?, bcd(t[0])?, bcd(t[1])?, bcd(t[2])?, bcd(t[3])?)?;
    let tz = d[0];
    let offset = if tz == 0xff {
        None
    } else {
        let minutes = ((tz >> 1) & 0x0f) as i16 * 60 + if tz & 0x01 != 0 { 30 } else { 0 };
        Some(if tz & 0x20 != 0 { -minutes } else { minutes })
    };
    Some(Timestamp { dt, basis: TimeBasis::Local, offset_minutes: offset, subsec_ms: None, origin: TimeOrigin::AvchdMdpm })
}

fn search(window: &[u8]) -> Option<Timestamp> {
    let (pkt, sync) = packet_layout(window)?;
    for (_, buf) in payloads(window, pkt, sync) {
        let clean = unescape(&buf);
        let mut from = 0;
        while let Some(i) = find(&clean[from..], &UUID_MDPM) {
            let at = from + i + UUID_MDPM.len();
            if let Some(ts) = parse_mdpm(&clean[at..]) {
                return Some(ts);
            }
            from = at;
        }
    }
    None
}

pub(crate) fn parse(src: &mut dyn Src, meta: &mut MediaMeta) -> Result<(), MetaError> {
    let first = read_upto(src, 0, WINDOW);
    let (pkt, _) = packet_layout(&first).ok_or_else(|| MetaError::Corrupt("flujo TS sin sincronía".into()))?;
    if let Some(ts) = search(&first) {
        meta.capture = Some(ts);
        return Ok(());
    }
    // Segunda ventana alineada a paquete.
    let start = (WINDOW / pkt as u64) * pkt as u64;
    let second = read_upto(src, start, WINDOW);
    if let Some(ts) = search(&second) {
        meta.capture = Some(ts);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod build {
    use super::UUID_MDPM;

    /// SEI con el bloque MDPM de una fecha dada (BCD), con bytes de emulación donde toque.
    pub fn mdpm_sei(tz: u8, y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> Vec<u8> {
        let b = |v: u8| (v / 10) << 4 | (v % 10);
        let mut payload = UUID_MDPM.to_vec();
        payload.push(3);
        payload.extend_from_slice(&[0x13, 0x00, 0x00, 0x00, 0x01]);
        payload.extend_from_slice(&[0x18, tz, b((y / 100) as u8), b((y % 100) as u8), b(mo)]);
        payload.extend_from_slice(&[0x19, b(d), b(h), b(mi), b(s)]);
        // NAL SEI: start code, tipo 6, payloadType 5, tamaño, payload.
        let mut nal = vec![0, 0, 0, 1, 0x06, 0x05, payload.len() as u8];
        // Inserta prevención de emulación como lo haría un codificador.
        let mut zeros = 0;
        for x in payload {
            if zeros >= 2 && x <= 3 {
                nal.push(3);
                zeros = 0;
            }
            zeros = if x == 0 { zeros + 1 } else { 0 };
            nal.push(x);
        }
        nal.push(0x80);
        nal
    }

    /// Flujo TS (188) o M2TS (192) con `data` repartido en paquetes del PID 0x1011, precedido
    /// de `lead` bytes de relleno para que el SEI caiga donde se quiera.
    pub fn ts(data: &[u8], lead: usize, m2ts: bool) -> Vec<u8> {
        let mut stream = vec![0xaa; lead];
        stream.extend_from_slice(data);
        stream.extend(std::iter::repeat_n(0xaau8, 184 * 3));
        let mut out = Vec::new();
        for (i, chunk) in stream.chunks(184).enumerate() {
            if m2ts {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
            let mut p = vec![0x47, 0x50, 0x11, 0x10 | (i as u8 & 0x0f)];
            p.extend_from_slice(chunk);
            p.resize(188, 0xff);
            out.extend(p);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;
    use crate::reader::SliceSrc;
    use crate::Format;

    fn run(bytes: &[u8]) -> Option<Timestamp> {
        let mut m = MediaMeta::empty(Format::Mts);
        parse(&mut SliceSrc(bytes), &mut m).unwrap();
        m.capture
    }

    #[test]
    fn mdpm_across_packet_boundary_in_ts_and_m2ts() {
        let sei = mdpm_sei(0x06, 2016, 7, 2, 10, 11, 12);
        for m2ts in [false, true] {
            for lead in [0usize, 170, 180, 183, 184, 400] {
                let f = ts(&sei, lead, m2ts);
                let t = run(&f).unwrap_or_else(|| panic!("lead {lead} m2ts {m2ts}"));
                assert_eq!(t.dt, DateTime::new(2016, 7, 2, 10, 11, 12).unwrap());
                assert_eq!(t.origin, TimeOrigin::AvchdMdpm);
                assert_eq!(t.basis, TimeBasis::Local);
            }
        }
    }

    #[test]
    fn zone_byte_sign_hours_and_half_hour() {
        // El bloque empieza 27 bytes después del inicio del NAL: 4 start code + 3 SEI + 20 UUID+MDPM.
        let t = |tz| parse_mdpm(&unescape(&mdpm_sei(tz, 2020, 1, 1, 0, 0, 0))[27..]).map(|t| t.offset_minutes);
        assert_eq!(t(0x06), Some(Some(180)));
        assert_eq!(t(0x26), Some(Some(-180)));
        assert_eq!(t(0x2b), Some(Some(-330)));
        assert_eq!(t(0x46), Some(Some(180)));
        assert_eq!(t(0xff), Some(None));
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(unescape(&[0, 0, 3, 1, 5, 0, 0, 3, 0]), vec![0, 0, 1, 5, 0, 0, 0]);
        assert_eq!(unescape(&[0, 3, 0]), vec![0, 3, 0]);
        // Fecha con ceros que fuerzan prevención de emulación: 2000-01-01 00:00:00.
        let sei = mdpm_sei(0x00, 2000, 1, 1, 0, 0, 0);
        assert!(sei.windows(3).any(|w| w == [0, 0, 3]), "la muestra debe contener emulación");
        let t = run(&ts(&sei, 10, false)).unwrap();
        assert_eq!(t.dt, DateTime::new(2000, 1, 1, 0, 0, 0).unwrap());
    }

    #[test]
    fn invalid_bcd_or_missing_time_yields_none() {
        let mut sei = mdpm_sei(0x06, 2016, 7, 2, 10, 11, 12);
        let pos = sei.iter().position(|&b| b == 0x19).unwrap();
        sei[pos + 2] = 0x1a; // hora no BCD
        assert!(run(&ts(&sei, 0, false)).is_none());
        let only_date = [&UUID_MDPM[..], &[1, 0x18, 0x06, 0x20, 0x16, 0x07]].concat();
        assert!(parse_mdpm(&only_date[20..]).is_none());
    }

    #[test]
    fn mdpm_found_in_second_window() {
        let sei = mdpm_sei(0x06, 2015, 12, 31, 23, 59, 58);
        let f = ts(&sei, 4 * 1024 * 1024 + 1000, false);
        let t = run(&f).unwrap();
        assert_eq!(t.dt, DateTime::new(2015, 12, 31, 23, 59, 58).unwrap());
    }

    #[test]
    fn adaptation_field_is_skipped() {
        // Paquetes con campo de adaptación (afc = 3) de 170 bytes: quedan 13 de payload, así
        // que el bloque MDPM cruza varios paquetes y el relleno lo cortaría si no se salta.
        let sei = mdpm_sei(0x06, 2014, 5, 6, 7, 8, 9);
        let mut f = Vec::new();
        for (i, chunk) in sei.chunks(13).chain(std::iter::repeat_n(&[0xaau8; 13][..], 3)).enumerate() {
            let mut p = vec![0x47, 0x40, 0x11, 0x30 | (i as u8 & 0x0f), 170];
            p.extend_from_slice(&[0xff; 170]);
            p.extend_from_slice(chunk);
            p.resize(188, 0xaa);
            f.extend(p);
        }
        let t = run(&f).unwrap();
        assert_eq!(t.dt, DateTime::new(2014, 5, 6, 7, 8, 9).unwrap());
    }

    #[test]
    fn non_ts_is_corrupt() {
        let mut m = MediaMeta::empty(Format::Mts);
        assert!(parse(&mut SliceSrc(&[0u8; 1000]), &mut m).is_err());
    }
}
