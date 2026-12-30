//! The time of an event as RFC 3339 text in UTC, for example `2026-12-24T10:40:00.123456Z`.

use std::time::{SystemTime, UNIX_EPOCH};

const DAY: u64 = 86_400;

/// The time now.
pub(crate) fn now() -> String {
    format(SystemTime::now())
}

/// The text of a time. A time before 1970 gives the start of 1970.
pub(crate) fn format(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, rest) = (since.as_secs() / DAY, since.as_secs() % DAY);
    let (year, month, day) = date(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:06}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60,
        since.subsec_micros()
    )
}

/// True for a text such as `2026-12-24T10:40:00.123Z` or `2026-12-24T10:40:00-06:00`.
pub(crate) fn is_valid(text: &str) -> bool {
    let has_form = |text: &str, form: &str| {
        text.len() == form.len()
            && text.bytes().zip(form.bytes()).all(|(byte, form)| {
                if form == b'0' {
                    byte.is_ascii_digit()
                } else {
                    byte == form
                }
            })
    };
    let Some((time, rest)) = text.split_at_checked(19) else {
        return false;
    };
    let fraction = rest.strip_prefix('.').map_or(Some(rest), |digits| {
        let count = digits.bytes().take_while(u8::is_ascii_digit).count();
        (1..=9).contains(&count).then(|| digits.get(count..))?
    });
    has_form(time, "0000-00-00T00:00:00")
        && fraction.is_some_and(|zone| zone == "Z" || has_form(zone, "+00:00") || has_form(zone, "-00:00"))
}

/// The seconds from 1970 of an HTTP date, for example `Thu, 24 Dec 2026 10:40:00 GMT`.
pub(crate) fn parse_http_date(text: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (_, rest) = text.trim().split_once(", ")?;
    let mut parts = rest.split(' ');
    let day: u64 = parts.next()?.parse().ok()?;
    let name = parts.next()?;
    let month = MONTHS.iter().position(|month| *month == name)? as u64 + 1;
    let year: u64 = parts.next()?.parse().ok()?;
    let mut clock = parts.next()?.split(':').map(|part| part.parse::<u64>().ok());
    let (hour, minute, second) = (clock.next()??, clock.next()??, clock.next()??);
    if parts.next() != Some("GMT") || !(1970..=9999).contains(&year) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days(year, month, day) * DAY + hour.min(23) * 3600 + minute.min(59) * 60 + second.min(60))
}

/// The date of a number of days after 1970-01-01, in the Gregorian calendar.
///
/// A year starts in March here, so the day that a leap year adds is the last one.
fn date(days: u64) -> (u64, u64, u64) {
    const ERA: u64 = 146_097; // The days of 400 years.
    let days = days + 719_468; // The days from 0000-03-01 to 1970-01-01.
    let (era, day_of_era) = (days / ERA, days % ERA);
    let year = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (era * 400 + year + u64::from(month <= 2), month, day)
}

/// The number of days from 1970-01-01 to a date. It is the inverse of [`date`].
fn days(year: u64, month: u64, day: u64) -> u64 {
    let year = if month <= 2 { year - 1 } else { year };
    let month = if month > 2 { month - 3 } else { month + 9 };
    let (era, year) = (year / 400, year % 400);
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    (era * 146_097 + year * 365 + year / 4 - year / 100 + day_of_year).saturating_sub(719_468)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_form_of_a_time() {
        for text in [
            "2026-12-24T10:40:00Z",
            "2026-12-24T10:40:00.123456Z",
            "2026-12-24T10:40:00.1-06:00",
        ] {
            assert!(is_valid(text), "{text}");
        }
        assert!(is_valid(&now()));
        for text in [
            "",
            "now",
            "2026-12-24",
            "2026-12-24T10:40:00",
            "2026-12-24T10:40:00.Z",
            "2026-12-24 10:40:00Z",
            "2026-12-24T10:40:00.1234567890Z",
            "2026-12-24T10:40:00+0600",
            "\u{e9}026-12-24T10:40:0\u{e9}Z",
        ] {
            assert!(!is_valid(text), "{text}");
        }
    }

    fn at(seconds: u64, micros: u32) -> String {
        format(UNIX_EPOCH + Duration::new(seconds, micros * 1000))
    }

    #[test]
    fn a_time_is_rfc_3339_text() {
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000000Z");
        assert_eq!(at(1_798_108_800, 123_456), "2026-12-24T10:40:00.123456Z");
        // The two days around the leap day of a year that divides by 400.
        assert_eq!(at(951_782_399, 999_999), "2000-02-28T23:59:59.999999Z");
        assert_eq!(at(951_782_400, 0), "2000-02-29T00:00:00.000000Z");
        assert_eq!(at(951_868_800, 0), "2000-03-01T00:00:00.000000Z");
        // 2100 is not a leap year.
        assert_eq!(at(4_107_542_400, 0), "2100-03-01T00:00:00.000000Z");
        assert_eq!(at(4_107_542_399, 0), "2100-02-28T23:59:59.000000Z");
        assert_eq!(
            format(UNIX_EPOCH - Duration::from_secs(5)),
            "1970-01-01T00:00:00.000000Z"
        );
    }

    #[test]
    fn each_day_of_400_years_goes_to_text_and_back() {
        for day in 0..146_097 {
            let (year, month, date) = date(day);
            assert_eq!(days(year, month, date), day);
        }
    }

    #[test]
    fn an_http_date_gives_the_seconds() {
        assert_eq!(parse_http_date("Thu, 24 Dec 2026 10:40:00 GMT"), Some(1_798_108_800));
        assert_eq!(parse_http_date("Tue, 29 Feb 2000 00:00:00 GMT"), Some(951_782_400));
        for text in [
            "",
            "soon",
            "Thu, 24 Dec 2026 10:40:00",
            "Thu, 24 Foo 2026 10:40:00 GMT",
            "Thu, x Dec 2026 1:2:3 GMT",
        ] {
            assert_eq!(parse_http_date(text), None, "{text}");
        }
    }
}
