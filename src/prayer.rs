//! Prayer times, calculated offline with the angles and the margin of Kemenag.

/// How long a prayer counts as current, in minutes.
const CURRENT_MINUTES: u32 = 10;
/// Safety margin of Kemenag, in minutes.
const MARGIN: f64 = 2.0;
const DZUHUR_MARGIN: f64 = 3.0;
const DAY_MINUTES: u32 = 24 * 60;

#[derive(Debug, PartialEq)]
pub struct City {
    pub name: &'static str,
    latitude: f64,
    longitude: f64,
}

const fn city(name: &'static str, latitude: f64, longitude: f64) -> City {
    City {
        name,
        latitude,
        longitude,
    }
}

/// In alphabetical order.
pub static CITIES: [City; 28] = [
    city("Ambon", -3.695, 128.181),
    city("Balikpapan", -1.265, 116.831),
    city("Banda Aceh", 5.548, 95.324),
    city("Bandar Lampung", -5.429, 105.262),
    city("Bandung", -6.917, 107.619),
    city("Banjarmasin", -3.319, 114.591),
    city("Batam", 1.130, 104.053),
    city("Bogor", -6.597, 106.799),
    city("Denpasar", -8.657, 115.217),
    city("Jakarta", -6.175, 106.827),
    city("Jayapura", -2.533, 140.717),
    city("Kupang", -10.178, 123.607),
    city("Makassar", -5.147, 119.432),
    city("Malang", -7.977, 112.634),
    city("Manado", 1.475, 124.842),
    city("Mataram", -8.583, 116.117),
    city("Medan", 3.595, 98.672),
    city("Padang", -0.949, 100.354),
    city("Palembang", -2.991, 104.757),
    city("Palu", -0.900, 119.870),
    city("Pekanbaru", 0.507, 101.448),
    city("Pontianak", -0.026, 109.342),
    city("Samarinda", -0.502, 117.154),
    city("Semarang", -6.967, 110.417),
    city("Surabaya", -7.257, 112.752),
    city("Surakarta", -7.571, 110.829),
    city("Ternate", 0.790, 127.384),
    city("Yogyakarta", -7.797, 110.370),
];

pub fn find_city(name: &str) -> Option<&'static City> {
    let name = name.trim();
    CITIES.iter().find(|c| c.name.eq_ignore_ascii_case(name))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Prayer {
    Subuh,
    Dzuhur,
    Asar,
    Maghrib,
    Isya,
}

impl Prayer {
    pub fn name(self) -> &'static str {
        match self {
            Prayer::Subuh => "Subuh",
            Prayer::Dzuhur => "Dzuhur",
            Prayer::Asar => "Asar",
            Prayer::Maghrib => "Maghrib",
            Prayer::Isya => "Isya",
        }
    }
}

/// Local date and time, to the minute.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Moment {
    /// Days since 1970-01-01.
    pub day: i32,
    /// Minutes since midnight.
    pub minute: u32,
    /// Local time minus UTC, in minutes.
    pub utc_offset: i32,
}

/// Days from 1970-01-01 to a date of the Gregorian calendar.
pub fn day_number(year: i32, month: u32, day: u32) -> i32 {
    // Counted in years that start in March, so that a leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let month = (month as i32 + 9) % 12;
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
    days + (153 * month + 2) / 5 + day as i32 - 1 - 719_468
}

/// Mean longitude of the sun in degrees. `days` counts from the epoch J2000.
pub(crate) fn mean_longitude(days: f64) -> f64 {
    (280.459 + 0.985_647_36 * days).rem_euclid(360.0)
}

/// Declination of the sun in radians, and the equation of time in hours.
/// `days` counts from the epoch J2000.
pub(crate) fn sun(days: f64) -> (f64, f64) {
    let anomaly = (357.529 + 0.985_600_28 * days).to_radians();
    let mean = mean_longitude(days);
    let longitude = (mean + 1.915 * anomaly.sin() + 0.020 * (2.0 * anomaly).sin()).to_radians();
    let tilt = (23.439 - 0.000_000_36 * days).to_radians();
    let ascension = (tilt.cos() * longitude.sin()).atan2(longitude.cos());
    let ahead = (mean - ascension.to_degrees() + 180.0).rem_euclid(360.0) - 180.0;
    ((tilt.sin() * longitude.sin()).asin(), ahead / 15.0)
}

/// The times of a day in minutes since midnight, in order.
fn times(city: &City, day: i32, utc_offset: i32) -> [(Prayer, u32); 5] {
    let latitude = city.latitude.to_radians();
    let offset = f64::from(utc_offset) / 60.0;
    // The hour when the sun is at `altitude` (radians), `side` hours from noon being
    // negative in the morning. The altitude can depend on the declination.
    let hour = |guess: f64, side: f64, altitude: &dyn Fn(f64) -> f64| {
        let mut hour = guess;
        // The sun moves little during a day, so this settles at once.
        for _ in 0..3 {
            let (declination, ahead) = sun(f64::from(day) - 10_957.5 + (hour - offset) / 24.0);
            let noon = 12.0 + offset - city.longitude / 15.0 - ahead;
            let cosine = (altitude(declination).sin() - latitude.sin() * declination.sin())
                / (latitude.cos() * declination.cos());
            hour = noon + side * cosine.clamp(-1.0, 1.0).acos().to_degrees() / 15.0;
        }
        hour
    };
    let below = |degrees: f64| move |_: f64| -degrees.to_radians();
    // The shadow is as much longer than at noon as the object is high.
    let asar = |declination: f64| (1.0 / (1.0 + (latitude - declination).abs().tan())).atan();
    [
        (Prayer::Subuh, hour(5.0, -1.0, &below(20.0))),
        (Prayer::Dzuhur, hour(12.0, 0.0, &below(0.0))),
        (Prayer::Asar, hour(15.0, 1.0, &asar)),
        (Prayer::Maghrib, hour(18.0, 1.0, &below(1.0))),
        (Prayer::Isya, hour(19.0, 1.0, &below(18.0))),
    ]
    .map(|(prayer, hour)| {
        let margin = match prayer {
            Prayer::Dzuhur => DZUHUR_MARGIN,
            _ => MARGIN,
        };
        let minute = (hour * 60.0 + margin).ceil() as i32;
        (prayer, minute.rem_euclid(DAY_MINUTES as i32) as u32)
    })
}

/// The prayer whose time began within the last minutes.
pub fn current(city: &City, now: Moment) -> Option<Prayer> {
    let begun = |at: u32| (at..at + CURRENT_MINUTES).contains(&now.minute);
    times(city, now.day, now.utc_offset)
        .into_iter()
        .find_map(|(prayer, at)| begun(at).then_some(prayer))
}

/// The next prayer, today or tomorrow, and its time in minutes since midnight.
pub fn next(city: &City, now: Moment) -> (Prayer, u32) {
    times(city, now.day, now.utc_offset)
        .into_iter()
        .find(|(_, at)| *at > now.minute)
        .unwrap_or_else(|| times(city, now.day + 1, now.utc_offset)[0])
}

/// The next prayer if it begins within `lead` minutes, and the minutes until then.
pub fn soon(city: &City, now: Moment, lead: u32) -> Option<(Prayer, u32)> {
    let (prayer, at) = next(city, now);
    let left = at.checked_sub(now.minute)?;
    (left <= lead).then_some((prayer, left))
}

/// Minutes until the next prayer begins, or comes within `lead` minutes, or the day
/// ends, whichever is first.
pub fn minutes_to_change(city: &City, now: Moment, lead: u32) -> u32 {
    let (_, at) = next(city, now);
    let end = if at <= now.minute {
        DAY_MINUTES
    } else if at.saturating_sub(lead) > now.minute {
        at - lead
    } else {
        at
    };
    end - now.minute
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i32, hour: u32, minute: u32) -> Moment {
        Moment {
            day,
            minute: hour * 60 + minute,
            utc_offset: 7 * 60,
        }
    }

    #[test]
    fn day_numbers() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 1, 1), 10_957);
        assert_eq!(day_number(2000, 3, 1), 11_017);
        assert_eq!(day_number(2026, 12, 23), 20_810);
    }

    /// Published by Kemenag, read through api.myquran.com on 2026-12-23. Their
    /// coordinates and rounding differ a little.
    #[test]
    fn close_to_the_times_of_kemenag() {
        let dates = [(3, 20), (6, 21), (12, 23)];
        #[rustfmt::skip]
        let published = [
            ("Surabaya", 7, ["04:18 11:40 14:51 17:43 18:52", "04:19 11:34 14:54 17:25 18:39", "03:48 11:32 14:58 17:48 19:04"]),
            ("Jakarta", 7, ["04:42 12:04 15:13 18:07 19:15", "04:40 11:58 15:19 17:51 19:05", "04:14 11:55 15:21 18:09 19:25"]),
            ("Medan", 7, ["05:15 12:36 15:42 18:39 19:47", "04:55 12:31 15:56 18:40 19:55", "05:05 12:28 15:51 18:25 19:39"]),
            ("Banda Aceh", 7, ["05:29 12:50 15:59 18:53 20:01", "05:04 12:44 16:10 18:57 20:13", "05:22 12:41 16:03 18:35 19:49"]),
            ("Makassar", 8, ["04:52 12:13 15:21 18:16 19:25", "04:48 12:08 15:29 18:02 19:16", "04:26 12:05 15:31 18:17 19:32"]),
            ("Jayapura", 9, ["04:27 11:48 14:52 17:51 18:59", "04:18 11:42 15:06 17:41 18:56", "04:06 11:40 15:05 17:47 19:02"]),
        ];
        let mut wrong = vec![];
        for (name, hours, days) in published {
            for ((month, day), line) in dates.into_iter().zip(days) {
                let city = find_city(name).unwrap();
                let ours = times(city, day_number(2026, month, day), hours * 60);
                for ((prayer, minute), text) in ours.into_iter().zip(line.split(' ')) {
                    let (h, m) = text.split_once(':').unwrap();
                    let theirs = h.parse::<i32>().unwrap() * 60 + m.parse::<i32>().unwrap();
                    let difference = minute as i32 - theirs;
                    if difference.abs() > 1 {
                        wrong.push((name, month, prayer, difference));
                    }
                }
            }
        }
        assert_eq!(wrong, []);
    }

    #[test]
    fn day_goes_from_prayer_to_prayer() {
        let city = find_city("surabaya").unwrap();
        let day = day_number(2026, 12, 23);
        let [subuh, .., isya] = times(city, day, 420).map(|(_, at)| at);
        let clock = |minute: u32| at(day, minute / 60, minute % 60);
        assert_eq!(next(city, clock(0)), (Prayer::Subuh, subuh));
        assert_eq!(minutes_to_change(city, clock(0), 0), subuh);
        assert_eq!(minutes_to_change(city, clock(0), 10), subuh - 10);
        assert_eq!(minutes_to_change(city, clock(subuh - 10), 10), 10);
        assert_eq!(soon(city, clock(subuh - 11), 10), None);
        assert_eq!(soon(city, clock(subuh - 10), 10), Some((Prayer::Subuh, 10)));
        assert_eq!(soon(city, clock(subuh), 10), None);
        assert_eq!(soon(city, clock(isya), 10), None);
        assert_eq!(current(city, clock(subuh - 1)), None);
        assert_eq!(current(city, clock(subuh)), Some(Prayer::Subuh));
        assert_eq!(current(city, clock(subuh + 9)), Some(Prayer::Subuh));
        assert_eq!(current(city, clock(subuh + 10)), None);
        assert_eq!(next(city, clock(subuh)).0, Prayer::Dzuhur);
        // After Isya comes the Subuh of tomorrow, and first the end of the day.
        assert_eq!(next(city, clock(isya)).0, Prayer::Subuh);
        assert_eq!(minutes_to_change(city, clock(isya), 10), 1440 - isya);
        assert_eq!(minutes_to_change(city, clock(1439), 10), 1);
    }

    #[test]
    fn cities_are_sorted_and_found() {
        assert!(CITIES.is_sorted_by_key(|c| c.name));
        assert_eq!(find_city(" banda aceh ").unwrap().name, "Banda Aceh");
        assert_eq!(find_city("Atlantis"), None);
        // Every city has its prayers in order, all year.
        for city in &CITIES {
            let offset = (city.longitude / 15.0).round() as i32 * 60;
            for day in 20_800..21_166 {
                assert!(times(city, day, offset).is_sorted_by(|a, b| a.1 < b.1));
            }
        }
    }
}
