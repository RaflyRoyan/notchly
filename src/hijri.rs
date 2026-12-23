//! Hijri dates, calculated offline with the MABIMS criteria that Kemenag uses: a
//! month begins after the first evening with the new moon at least 3 degrees high and
//! 6.4 degrees away from the sun, somewhere in Indonesia.

use crate::prayer::{mean_longitude, sun};

const MONTHS: [&str; 12] = [
    "Muharam",
    "Safar",
    "Rabiulawal",
    "Rabiulakhir",
    "Jumadilawal",
    "Jumadilakhir",
    "Rajab",
    "Syakban",
    "Ramadan",
    "Syawal",
    "Zulkaidah",
    "Zulhijah",
];
/// The first day of 1448, 2026-06-16, in days since 1970-01-01.
const YEAR_1448: i32 = 20_620;
/// Mean length of a month in days.
const MONTH_LENGTH: f64 = 29.530_588;

/// Sabang, where the sun sets last in Indonesia.
const LATITUDE: f64 = 5.89;
const LONGITUDE: f64 = 95.32;

/// The date of `day` (days since 1970-01-01), such as "13 Rajab 1448 H".
pub fn format(day: i32) -> String {
    let start = month_start(day);
    let months = (f64::from(start - YEAR_1448) / MONTH_LENGTH).round() as i32;
    let name = MONTHS[months.rem_euclid(12) as usize];
    let year = 1448 + months.div_euclid(12);
    format!("{} {name} {year} H", day - start + 1)
}

/// The first day of the month that `day` is in.
fn month_start(day: i32) -> i32 {
    // The evening before a month begins is the first with a visible moon.
    let mut start = day;
    while !(is_new_moon_visible(start - 1) && !is_new_moon_visible(start - 2)) {
        start -= 1;
    }
    start
}

/// Whether the growing moon meets the criteria at sunset of `day`. Later in the month
/// it stays so until about full moon.
fn is_new_moon_visible(day: i32) -> bool {
    let latitude = LATITUDE.to_radians();
    // In days since the epoch J2000, which was at noon UTC.
    let midnight = f64::from(day) - 10_957.5;
    let mut sunset = 11.5;
    for _ in 0..3 {
        let (declination, ahead) = sun(midnight + sunset / 24.0);
        let cosine = ((-0.833_f64).to_radians().sin() - latitude.sin() * declination.sin())
            / (latitude.cos() * declination.cos());
        sunset = 12.0 - LONGITUDE / 15.0 - ahead + cosine.acos().to_degrees() / 15.0;
    }
    let days = midnight + sunset / 24.0;
    let (declination, ahead) = sun(days);
    let ascension = (mean_longitude(days) - ahead * 15.0).to_radians();
    let moon = Moon::at(days);

    // Positive while the moon follows the sun.
    let behind = (moon.ascension - ascension).sin();
    let elongation = (declination.sin() * moon.declination.sin()
        + declination.cos() * moon.declination.cos() * (moon.ascension - ascension).cos())
    .acos()
    .to_degrees();
    if behind <= 0.0 {
        return false;
    }
    let sidereal = mean_longitude(days) + 180.0 + sunset * 15.0 + LONGITUDE;
    let hour_angle = sidereal.to_radians() - moon.ascension;
    let altitude = (latitude.sin() * moon.declination.sin()
        + latitude.cos() * moon.declination.cos() * hour_angle.cos())
    .asin();
    // Seen from the surface of the earth instead of its centre.
    let altitude = altitude.to_degrees() - moon.parallax * altitude.cos();
    // Around full moon it can rise after sunset.
    elongation > 90.0 || (altitude >= 3.0 && elongation >= 6.4)
}

struct Moon {
    /// In radians.
    ascension: f64,
    declination: f64,
    /// In degrees.
    parallax: f64,
}

impl Moon {
    /// The low-precision formula of the Astronomical Almanac, good to about 0.3
    /// degrees. `days` counts from J2000.
    fn at(days: f64) -> Moon {
        let t = days / 36_525.0;
        let angle = |start: f64, speed: f64| (start + speed * t).to_radians();
        let longitude = angle(218.32, 481_267.881)
            + (6.29 * angle(135.0, 477_198.87).sin() - 1.27 * angle(259.3, -413_335.36).sin()
                + 0.66 * angle(235.7, 890_534.22).sin()
                + 0.21 * angle(269.9, 954_397.74).sin()
                - 0.19 * angle(357.5, 35_999.05).sin()
                - 0.11 * angle(186.5, 966_404.03).sin())
            .to_radians();
        let latitude = (5.13 * angle(93.3, 483_202.02).sin()
            + 0.28 * angle(228.2, 960_400.89).sin()
            - 0.28 * angle(318.3, 6_003.15).sin()
            - 0.17 * angle(217.6, -407_332.21).sin())
        .to_radians();
        let parallax = 0.9508
            + 0.0518 * angle(135.0, 477_198.87).cos()
            + 0.0095 * angle(259.3, -413_335.36).cos()
            + 0.0078 * angle(235.7, 890_534.22).cos()
            + 0.0028 * angle(269.9, 954_397.74).cos();
        let tilt = 23.439_f64.to_radians();
        let (x, y, z) = (
            latitude.cos() * longitude.cos(),
            latitude.cos() * longitude.sin(),
            latitude.sin(),
        );
        Moon {
            ascension: (tilt.cos() * y - tilt.sin() * z).atan2(x),
            declination: (tilt.sin() * y + tilt.cos() * z).asin(),
            parallax,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prayer::day_number;

    /// Decided by Kemenag, since it uses these criteria (2022).
    #[test]
    fn official_dates() {
        let mut wrong = vec![];
        for (year, month, day, expected) in [
            (2023, 3, 23, "1 Ramadan 1444 H"),
            (2023, 4, 22, "1 Syawal 1444 H"),
            (2023, 6, 29, "10 Zulhijah 1444 H"),
            (2023, 7, 19, "1 Muharam 1445 H"),
            (2024, 3, 12, "1 Ramadan 1445 H"),
            (2024, 4, 10, "1 Syawal 1445 H"),
            (2024, 6, 17, "10 Zulhijah 1445 H"),
            (2025, 3, 1, "1 Ramadan 1446 H"),
            (2025, 3, 31, "1 Syawal 1446 H"),
            (2025, 6, 6, "10 Zulhijah 1446 H"),
            (2025, 6, 27, "1 Muharam 1447 H"),
            (2026, 2, 19, "1 Ramadan 1447 H"),
            (2026, 3, 21, "1 Syawal 1447 H"),
            (2026, 5, 27, "10 Zulhijah 1447 H"),
            (2026, 6, 16, "1 Muharam 1448 H"),
        ] {
            let ours = format(day_number(year, month, day));
            if ours != expected {
                wrong.push((expected, ours));
            }
        }
        assert_eq!(wrong, []);
    }

    #[test]
    fn months_follow_each_other() {
        let mut starts = vec![month_start(day_number(2020, 1, 31))];
        while starts.last().unwrap() < &day_number(2050, 1, 1) {
            let last = *starts.last().unwrap();
            let next = (last + 1..).find(|day| month_start(*day) != last).unwrap();
            assert!((29..=30).contains(&(next - last)), "{last} {next}");
            assert!(format(next).starts_with("1 "));
            assert_eq!(month_start(next), next);
            starts.push(next);
        }
        let mut names: Vec<_> = starts.iter().map(|day| format(*day)).collect();
        names.dedup();
        assert_eq!(names.len(), starts.len());
    }
}
