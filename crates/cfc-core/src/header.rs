//! The header of an output document, and the time it names.

use crate::one_line::spaced_on_one_line;
use std::borrow::Cow;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What an output document says about itself before its content: when it was
/// generated and how many entries were selected for it.
///
/// The time is the one thing in a document that does not follow from the project.
/// For documents that are to be the same whenever they are generated (to compare
/// them, to cache them, to test with them), name the time
/// ([`Header::Timestamp`]) or leave the header out ([`Header::None`]).
///
/// More variants may follow: match with a wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Header {
    /// The header with the time at which the generation begins, in UTC, as
    /// `2026-12-05T14:03:11Z`. The default; it needs no time zone data and no
    /// feature.
    #[default]
    Now,
    /// The header with this text as the time. The text is kept on its line: every
    /// line break and every other control character in it is shown as a space (and
    /// so is a character that changes the direction of the text; they are the
    /// characters [`on_one_line`](crate::on_one_line) escapes), so that a text
    /// from elsewhere cannot add lines to the header or begin a part of the
    /// document. Apart from that it is shown as it is (the format
    /// [`Xml`](crate::Format::Xml) escapes it as an attribute value).
    Timestamp(String),
    /// No header: the document begins with its tree or its first file.
    None,
}

impl Header {
    /// The header with the local time of this call, as `2026-12-05 15:03:11`: what
    /// the desktop application shows.
    ///
    /// The time is read here, not when the generation begins, and the result is a
    /// [`Header::Timestamp`].
    ///
    /// Available with the feature `local-time`.
    #[cfg(feature = "local-time")]
    pub fn local_now() -> Self {
        Self::Timestamp(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string())
    }

    /// This header with its time read from the clock now, if it is
    /// [`Header::Now`]: for a document whose header has to be known before the
    /// generation begins (one that is fitted into a budget of tokens, of which the
    /// header takes its part).
    pub(crate) fn at_this_moment(self) -> Self {
        match self {
            Header::Now => Header::Timestamp(utc_timestamp(SystemTime::now())),
            other => other,
        }
    }

    /// The time the header names, read from the clock if it is [`Header::Now`].
    /// `None` if there is no header.
    pub(crate) fn generated_at(&self) -> Option<Cow<'_, str>> {
        match self {
            Header::Now => Some(Cow::Owned(utc_timestamp(SystemTime::now()))),
            Header::Timestamp(text) => Some(spaced_on_one_line(text)),
            Header::None => None,
        }
    }
}

/// `time` in UTC as `YYYY-MM-DDThh:mm:ssZ` (ISO 8601). A time before 1970 is shown
/// as the beginning of 1970.
fn utc_timestamp(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let (days, second_of_day) = (seconds / 86_400, seconds % 86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3600,
        second_of_day % 3600 / 60,
        second_of_day % 60
    )
}

/// The date (year, month, day) of the day that lies `days` days after 1970-01-01, in
/// the proleptic Gregorian calendar.
///
/// The calendar repeats every 400 years (146,097 days). Counted from a 1st of March,
/// the leap day is the last day of a year, which makes the day of the year a matter
/// of division, and so the month (Howard Hinnant, "chrono-Compatible Low-Level Date
/// Algorithms", `civil_from_days`).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // Days since 0000-03-01.
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // The month counted from March (0) to February (11).
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> String {
        utc_timestamp(UNIX_EPOCH + Duration::from_secs(seconds))
    }

    #[test]
    fn known_moments_are_shown_in_utc() {
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(86_399), "1970-01-01T23:59:59Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(at(1_709_251_200), "2024-03-01T00:00:00Z");
        assert_eq!(at(1_796_479_391), "2026-12-05T14:03:11Z");
        assert_eq!(at(4_107_542_399), "2100-02-28T23:59:59Z");
        assert_eq!(at(4_107_542_400), "2100-03-01T00:00:00Z");
        assert_eq!(
            utc_timestamp(UNIX_EPOCH - Duration::from_secs(1)),
            "1970-01-01T00:00:00Z"
        );
    }

    /// Every day from 1970 to 2400 follows the day before it, months and leap years
    /// as the Gregorian calendar has them.
    #[test]
    fn the_days_follow_each_other_as_in_the_calendar() {
        let is_leap = |year: u64| {
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
        };
        let (mut year, mut month, mut day) = (1970, 1, 1);
        for days in 0..157_000 {
            assert_eq!(civil_from_days(days), (year, month, day), "day {days}");
            let days_in_month = match month {
                2 if is_leap(year) => 29,
                2 => 28,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            day += 1;
            if day > days_in_month {
                (day, month) = (1, month + 1);
            }
            if month > 12 {
                (month, year) = (1, year + 1);
            }
        }
        assert_eq!(year, 2399);
    }

    #[test]
    fn a_header_names_the_time_it_was_given_or_the_clock() {
        assert_eq!(Header::None.generated_at(), None);
        assert_eq!(
            Header::Timestamp("then".to_string())
                .generated_at()
                .as_deref(),
            Some("then")
        );

        let before = utc_timestamp(SystemTime::now());
        let now = Header::default().generated_at().unwrap().into_owned();
        let after = utc_timestamp(SystemTime::now());
        assert!(
            before <= now && now <= after,
            "{before} <= {now} <= {after}"
        );
    }

    #[test]
    fn a_given_time_stays_on_its_line() {
        let shown = |text: &str| {
            Header::Timestamp(text.to_string())
                .generated_at()
                .unwrap()
                .into_owned()
        };
        assert_eq!(shown("2026-01-02 03:04:05"), "2026-01-02 03:04:05");
        assert_eq!(shown("morgen früh ☕"), "morgen früh ☕");
        assert_eq!(shown("a\nb\r\nc\td"), "a b  c d");
        assert_eq!(shown("a\u{1b}[31mb\u{0}\u{7f}\u{85}c"), "a [31mb   c");
        assert_eq!(shown("a\u{2028}b\u{2029}c"), "a b c");
        // What needs no change is not copied.
        let plain = Header::Timestamp("then".to_string());
        assert!(matches!(plain.generated_at(), Some(Cow::Borrowed("then"))));
    }

    #[cfg(feature = "local-time")]
    #[test]
    fn the_local_time_has_the_form_the_application_shows() {
        let Header::Timestamp(text) = Header::local_now() else {
            panic!("the local time is a timestamp");
        };
        let shape: String = text
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(shape, "0000-00-00 00:00:00");
    }
}
