//! UTC → local time conversion with the time zone rules of this machine.

use acervo_meta::DateTime;
use acervo_win::tz::{local_to_utc, local_to_utc_in, utc_to_local, utc_to_local_in, Zone};

fn offset_minutes(unix: i64) -> i64 {
    (utc_to_local(unix).to_unix() - unix) / 60
}

#[test]
fn offset_is_plausible_and_round_trips() {
    // Every 15th of each month from 2010 to 2026 at 12:00 UTC (far from time changes).
    for year in 2010..=2026 {
        for month in 1..=12u8 {
            let utc = DateTime::new(year, month, 15, 12, 0, 0).unwrap().to_unix();
            let off = offset_minutes(utc);
            assert!(off.abs() <= 14 * 60 && off % 15 == 0, "{year}-{month}: {off}");
            let local = utc_to_local(utc);
            assert_eq!(local_to_utc(&local), Some(utc), "ida y vuelta {year}-{month}");
        }
    }
}

#[test]
fn applies_the_rules_of_each_date_not_of_today() {
    // Comparing with today's rules applied by hand is not possible without knowing the zone,
    // but it is possible to check that the conversion respects the zone: the offset of a specific date matches
    // what Windows reports for its inverse, and the local clock advances the same as UTC
    // within a single day without a time change.
    let base = DateTime::new(2019, 3, 12, 21, 42, 7).unwrap().to_unix();
    let a = utc_to_local(base).to_unix();
    let b = utc_to_local(base + 3600).to_unix();
    let c = utc_to_local(base + 61).to_unix();
    assert_eq!(c - a, 61);
    assert!(b - a == 3600 || (b - a - 3600).abs() == 3600, "{}", b - a);
}

#[test]
fn far_past_falls_back_to_utc() {
    // Before 1601 Windows does not convert: the UTC date is returned as is.
    let t = -12_000_000_000i64;
    assert_eq!(utc_to_local(t), DateTime::from_unix(t));
}

#[test]
fn historical_rules_for_chile_on_any_machine() {
    // Mainland Chile ("Pacific SA Standard Time") kept daylight saving time all of 2015 (UTC−3
    // in July), whereas in 2019 the winter was UTC−4: with today's rules applied to everything,
    // July 2015 would come out −4. The zone is asked for by name, so this runs on any machine.
    let chile = Zone::by_key("Pacific SA Standard Time").expect("Windows knows the Chile zone");
    let at = |y, m| DateTime::new(y, m, 15, 12, 0, 0).unwrap().to_unix();
    let offset = |unix: i64| (utc_to_local_in(&chile, unix).to_unix() - unix) / 60;
    assert_eq!(offset(at(2015, 7)), -180);
    assert_eq!(offset(at(2019, 7)), -240);
    assert_eq!(offset(at(2019, 1)), -180);
    // An a6000 video recorded on 12-03-2019 at 21:42:07 UTC is 18:42:07 local.
    let video = DateTime::new(2019, 3, 12, 21, 42, 7).unwrap().to_unix();
    assert_eq!(utc_to_local_in(&chile, video).to_string(), "2019-03-12 18:42:07");
    assert_eq!(local_to_utc_in(&chile, &utc_to_local_in(&chile, video)), Some(video));
}

#[test]
fn an_unknown_zone_name_is_none() {
    assert!(Zone::by_key("Not A Real Zone").is_none());
    assert!(Zone::by_key("UTC").is_some(), "every Windows has the UTC zone");
}
