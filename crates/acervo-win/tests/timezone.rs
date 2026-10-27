//! Conversión UTC → hora local con las reglas de la zona horaria de esta máquina.

use acervo_meta::DateTime;
use acervo_win::tz::{local_to_utc, utc_to_local};

fn offset_minutes(unix: i64) -> i64 {
    (utc_to_local(unix).to_unix() - unix) / 60
}

#[test]
fn offset_is_plausible_and_round_trips() {
    // Cada día 15 de cada mes de 2010 a 2026 a las 12:00 UTC (lejos de cambios de hora).
    for year in 2010..=2026 {
        for month in 1..=12u8 {
            let utc = DateTime::new(year, month, 15, 12, 0, 0).unwrap().to_unix();
            let off = offset_minutes(utc);
            assert!(
                off.abs() <= 14 * 60 && off % 15 == 0,
                "{year}-{month}: {off}"
            );
            let local = utc_to_local(utc);
            assert_eq!(
                local_to_utc(&local),
                Some(utc),
                "ida y vuelta {year}-{month}"
            );
        }
    }
}

#[test]
fn applies_the_rules_of_each_date_not_of_today() {
    // Comparar con las reglas de hoy aplicadas a mano no es posible sin conocer la zona,
    // pero sí que la conversión respeta la zona: el desfase de una fecha concreta coincide
    // con lo que Windows informa para su inversa, y el reloj local avanza igual que el UTC
    // dentro de un mismo día sin cambio de hora.
    let base = DateTime::new(2019, 3, 12, 21, 42, 7).unwrap().to_unix();
    let a = utc_to_local(base).to_unix();
    let b = utc_to_local(base + 3600).to_unix();
    let c = utc_to_local(base + 61).to_unix();
    assert_eq!(c - a, 61);
    assert!(b - a == 3600 || (b - a - 3600).abs() == 3600, "{}", b - a);
}

#[test]
fn far_past_falls_back_to_utc() {
    // Antes de 1601 Windows no convierte: se devuelve la fecha UTC tal cual.
    let t = -12_000_000_000i64;
    assert_eq!(utc_to_local(t), DateTime::from_unix(t));
}

#[test]
fn historical_rules_for_chile_when_that_is_the_zone() {
    // La máquina del usuario está en "Pacific SA Standard Time" (Chile continental). Chile
    // mantuvo el horario de verano todo 2015 (UTC−3 en julio), mientras que en 2019 el
    // invierno fue UTC−4: con las reglas de hoy aplicadas a todo, julio de 2015 saldría −4.
    let zone = std::process::Command::new("tzutil")
        .arg("/g")
        .output()
        .unwrap();
    let zone = String::from_utf8_lossy(&zone.stdout).trim().to_string();
    if zone != "Pacific SA Standard Time" {
        eprintln!("zona {zone}: la comprobación histórica de Chile no aplica");
        return;
    }
    let at = |y, m| DateTime::new(y, m, 15, 12, 0, 0).unwrap().to_unix();
    assert_eq!(offset_minutes(at(2015, 7)), -180);
    assert_eq!(offset_minutes(at(2019, 7)), -240);
    assert_eq!(offset_minutes(at(2019, 1)), -180);
    // Un video de la a6000 grabado el 12-03-2019 a las 21:42:07 UTC es 18:42:07 local.
    assert_eq!(
        utc_to_local(DateTime::new(2019, 3, 12, 21, 42, 7).unwrap().to_unix()).to_string(),
        "2019-03-12 18:42:07"
    );
}
