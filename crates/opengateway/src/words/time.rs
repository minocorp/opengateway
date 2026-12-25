use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

const MINUTE: i64 = 60_000;

// What a server calls its time: hardly anybody lives by it.
pub(crate) fn is_utc(zone: &str) -> bool {
    matches!(zone, "UTC" | "UCT" | "Zulu" | "Universal") || zone.starts_with("Etc/")
}

// Times as one reader sees them. Without a zone they are UTC and say so.
#[derive(Debug, Clone)]
pub(crate) struct Clock {
    now: i64,
    zone: TimeZone,
    is_known: bool,
}

pub(crate) fn plural(n: usize, word: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {word}{s}")
}

impl Clock {
    pub(crate) fn new(now: i64, zone: Option<&str>) -> Self {
        let known = zone
            .filter(|name| !is_utc(name))
            .and_then(|name| TimeZone::get(name).ok());
        Self {
            now,
            is_known: known.is_some(),
            zone: known.unwrap_or(TimeZone::UTC),
        }
    }

    fn at(&self, at: i64) -> ZonedDateTime {
        Timestamp::from_millisecond(at)
            .unwrap_or(Timestamp::UNIX_EPOCH)
            .to_zoned_datetime(self.zone.clone())
    }

    fn format(&self, at: i64, format: &str) -> String {
        self.at(at).strftime(format).to_string()
    }

    fn days_from_now(&self, at: i64) -> i64 {
        let (today, day) = (self.at(self.now).date(), self.at(at).date());
        today
            .until(day)
            .map_or(0, |span| i64::from(span.get_days()))
    }

    // "16:05"
    pub(crate) fn time(&self, at: i64) -> String {
        let utc = if self.is_known { "" } else { " UTC" };
        format!("{}{utc}", self.format(at, "%H:%M"))
    }

    pub(crate) fn time_with_seconds(&self, at: i64) -> String {
        self.format(at, "%H:%M:%S")
    }

    // "16:05", "Monday 01:33", "8 January 09:00"
    pub(crate) fn when(&self, at: i64) -> String {
        match self.days_from_now(at) {
            0 => self.time(at),
            -6..=6 => format!("{} {}", self.format(at, "%A"), self.time(at)),
            _ => format!("{} {}", self.date(at), self.time(at)),
        }
    }

    // "16:05" today, else "Wed"
    pub(crate) fn short(&self, at: i64) -> String {
        match self.days_from_now(at) {
            0 => self.time(at),
            -6..=6 => self.format(at, "%a"),
            _ => self.format(at, "%-d %b"),
        }
    }

    // "8 January", and "25 December 2027" where the year is not plain
    pub(crate) fn date(&self, at: i64) -> String {
        let is_far = self.days_from_now(at).abs() > 300;
        self.format(at, if is_far { "%-d %B %Y" } else { "%-d %B" })
    }

    // "Today", "Yesterday", "Wednesday 23 December"
    pub(crate) fn day(&self, at: i64) -> String {
        match self.days_from_now(at) {
            0 => "Today".to_owned(),
            -1 => "Yesterday".to_owned(),
            _ => self.format(at, "%A %-d %B"),
        }
    }

    // "in 2 hours", and "in 1 h 30 min" while the difference counts
    pub(crate) fn distance(&self, at: i64) -> String {
        let minutes = (at - self.now).max(0).saturating_add(MINUTE - 1) / MINUTE;
        let minutes = usize::try_from(minutes).unwrap_or(0).max(1);
        let rounded = |of: usize| (minutes + of / 2) / of;
        match minutes {
            0..60 => format!("in {}", plural(minutes, "minute")),
            60..180 if !rounded(5).is_multiple_of(12) => {
                let fives = rounded(5);
                format!("in {} h {} min", fives / 12, fives % 12 * 5)
            }
            60..2_880 => format!("in {}", plural(rounded(60), "hour")),
            _ => format!("in {}", plural(rounded(1_440), "day")),
        }
    }

    // Where the day before `days` days began.
    pub(crate) fn midnight(&self, days_ago: i32) -> i64 {
        let today = self.at(self.now).date();
        today
            .checked_sub(jiff::Span::new().days(days_ago))
            .and_then(|day| day.to_zoned_datetime(self.zone.clone()))
            .map_or(self.now, |start| start.timestamp().as_millisecond())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Friday, 25 December 2026, 01:34 in Seoul.
    const NOW: i64 = 1_798_130_040_000;
    const HOUR: i64 = 60 * MINUTE;

    #[test]
    fn times_are_the_readers_own() {
        let seoul = Clock::new(NOW, Some("Asia/Seoul"));
        assert_eq!(seoul.when(NOW + 2 * HOUR), "03:34");
        assert_eq!(seoul.when(NOW + 72 * HOUR), "Monday 01:34");
        assert_eq!(seoul.when(NOW + 14 * 24 * HOUR), "8 January 01:34");
        assert_eq!(seoul.date(NOW + 365 * 24 * HOUR), "25 December 2027");
        assert_eq!(seoul.short(NOW + 5 * 24 * HOUR), "Wed");
        assert_eq!(seoul.day(NOW - 2 * HOUR), "Yesterday");
        assert_eq!(seoul.midnight(0), NOW - 94 * MINUTE);
        assert_eq!(Clock::new(NOW, Some("Etc/UTC")).when(NOW), "16:34 UTC");
        let unknown = Clock::new(NOW, Some("Nowhere/Land"));
        assert_eq!(unknown.when(NOW), "16:34 UTC");
    }

    #[test]
    fn distances_are_rounded_like_a_person_would() {
        let clock = Clock::new(NOW, None);
        assert_eq!(clock.distance(NOW + 30_000), "in 1 minute");
        assert_eq!(clock.distance(NOW + 61 * MINUTE), "in 1 hour");
        assert_eq!(clock.distance(NOW + 90 * MINUTE), "in 1 h 30 min");
        assert_eq!(clock.distance(NOW + 119 * MINUTE), "in 2 hours");
        assert_eq!(clock.distance(NOW + 170 * MINUTE), "in 2 h 50 min");
        assert_eq!(clock.distance(NOW + 200 * MINUTE), "in 3 hours");
        assert_eq!(clock.distance(NOW + 71 * HOUR), "in 3 days");
    }
}
