//! Local wall-clock time without a date library (add-ons need "what time is it here" and date arithmetic).

use std::fmt;

/// A local date and time without a zone (like Python's naive `datetime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct LocalTime {
    /// Seconds since 1970-01-01 00:00:00 *local* time.
    seconds: i64,
}

impl LocalTime {
    /// The current local time.
    pub fn now() -> LocalTime {
        let (year, month, day, hour, minute, second) = read_clock();
        LocalTime::new(year, month, day, hour, minute, second).unwrap_or(LocalTime { seconds: 0 })
    }

    /// `None` when a field is out of range.
    pub fn new(
        year: i64,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> Option<LocalTime> {
        let days = days_from_civil(year, month, day);
        if !(1..=12).contains(&month) || civil_from_days(days) != (year, month, day) {
            return None;
        }
        if hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        Some(LocalTime {
            seconds: days * 86_400 + i64::from(hour * 3600 + minute * 60 + second),
        })
    }

    /// Parses `YYYY-MM-DDTHH:MM[:SS]` (a space instead of `T` is accepted).
    pub fn parse(text: &str) -> Option<LocalTime> {
        let (date, time) = text.trim().split_once(['T', ' '])?;
        let mut date = date.splitn(3, '-').map(str::parse::<u32>);
        let mut time = time
            .splitn(3, ':')
            .map(|p| p.split('.').next().unwrap_or("").parse::<u32>());
        let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
        let (hour, minute) = (time.next()?.ok()?, time.next()?.ok()?);
        let second = match time.next() {
            Some(second) => second.ok()?,
            None => 0,
        };
        LocalTime::new(i64::from(year), month, day, hour, minute, second)
    }

    /// The same day at `hour:minute:00`.
    pub fn at(self, hour: u32, minute: u32) -> Option<LocalTime> {
        let (year, month, day) = civil_from_days(self.days());
        LocalTime::new(year, month, day, hour, minute, 0)
    }

    pub fn plus_minutes(self, minutes: i64) -> LocalTime {
        LocalTime {
            seconds: self.seconds + minutes * 60,
        }
    }

    fn days(self) -> i64 {
        self.seconds.div_euclid(86_400)
    }

    /// Monday = 0 ... Sunday = 6.
    pub fn weekday(self) -> u32 {
        (self.days() + 3).rem_euclid(7) as u32
    }

    /// `YYYY-MM-DD`.
    pub fn date(self) -> String {
        let (year, month, day) = civil_from_days(self.days());
        format!("{year:04}-{month:02}-{day:02}")
    }

    /// `HH:MM`.
    pub fn hhmm(self) -> String {
        let s = self.seconds.rem_euclid(86_400);
        format!("{:02}:{:02}", s / 3600, s / 60 % 60)
    }
}

/// `YYYY-MM-DDTHH:MM:SS`.
impl fmt::Display for LocalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}T{}:{:02}",
            self.date(),
            self.hhmm(),
            self.seconds.rem_euclid(60)
        )
    }
}

// Howard Hinnant's civil-calendar algorithms.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

#[cfg(windows)]
fn read_clock() -> (i64, u32, u32, u32, u32, u32) {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }
    let mut t = SystemTime::default();
    // SAFETY: `GetLocalTime` fills the whole structure, which has the layout of `SYSTEMTIME`.
    unsafe { GetLocalTime(&mut t) };
    (
        i64::from(t.year),
        u32::from(t.month),
        u32::from(t.day),
        u32::from(t.hour),
        u32::from(t.minute),
        u32::from(t.second),
    )
}

#[cfg(unix)]
fn read_clock() -> (i64, u32, u32, u32, u32, u32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid; a zeroed `tm` is a valid value even if the call fails.
    let tm = unsafe {
        libc::localtime_r(&now, tm.as_mut_ptr());
        tm.assume_init()
    };
    (
        i64::from(tm.tm_year) + 1900,
        tm.tm_mon as u32 + 1,
        tm.tm_mday.max(1) as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
        tm.tm_sec.min(59) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_round_trip() {
        let t = LocalTime::parse("2026-12-30T23:59:30").unwrap();
        assert_eq!(t.to_string(), "2026-12-30T23:59:30");
        assert_eq!(t.weekday(), 2); // Wednesday
        assert_eq!(t.plus_minutes(1).to_string(), "2026-12-31T00:00:30");
        assert_eq!(t.at(7, 5).unwrap().to_string(), "2026-12-30T07:05:00");
        assert!(LocalTime::new(2027, 2, 29, 0, 0, 0).is_none());
        assert!(LocalTime::new(2028, 2, 29, 0, 0, 0).is_some());
        assert!(LocalTime::parse("garbage").is_none());
        assert!(LocalTime::now() > t.plus_minutes(-60 * 24 * 365 * 10));
    }
}
