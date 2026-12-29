//! Calendar dates without a date library.

use std::time::{SystemTime, UNIX_EPOCH};

/// A date and time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// `time` in UTC.
pub fn utc(time: SystemTime) -> Civil {
    let seconds = unix_seconds(time);
    let of_day = seconds.rem_euclid(86_400);

    // Howard Hinnant's civil_from_days: the Gregorian calendar repeats every
    // 146097 days, counted here from 0000-03-01 so leap days end a year.
    let shifted = seconds.div_euclid(86_400) + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);

    let byte = |value: i64| u8::try_from(value).expect("calendar fields fit a byte");
    Civil {
        year,
        month: byte(month),
        day: byte(day),
        hour: byte(of_day / 3_600),
        minute: byte(of_day / 60 % 60),
        second: byte(of_day % 60),
    }
}

/// `time` in the computer's time zone; UTC when that is unknown.
#[cfg(unix)]
pub fn local(time: SystemTime) -> Civil {
    let seconds: libc::time_t = unix_seconds(time);
    // SAFETY: `tm` holds only integers and a pointer, for which zero is valid.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call, and neither is kept.
    if unsafe { libc::localtime_r(&raw const seconds, &raw mut parts) }.is_null() {
        return utc(time);
    }

    let byte = |value: libc::c_int| u8::try_from(value).expect("calendar fields fit a byte");
    Civil {
        year: i64::from(parts.tm_year) + 1900,
        month: byte(parts.tm_mon + 1),
        day: byte(parts.tm_mday),
        hour: byte(parts.tm_hour),
        minute: byte(parts.tm_min),
        second: byte(parts.tm_sec),
    }
}

/// `time` in the computer's time zone; UTC when that is unknown.
#[cfg(windows)]
pub fn local(time: SystemTime) -> Civil {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

    let utc = utc(time);
    let Ok(year) = u16::try_from(utc.year) else {
        return utc;
    };
    let universal = SYSTEMTIME {
        wYear: year,
        wMonth: utc.month.into(),
        wDay: utc.day.into(),
        wHour: utc.hour.into(),
        wMinute: utc.minute.into(),
        wSecond: utc.second.into(),
        ..SYSTEMTIME::default()
    };
    let mut local = SYSTEMTIME::default();
    // SAFETY: a null zone means the current one; the other pointers are valid
    // for the call and not kept.
    let converted = unsafe {
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &raw const universal, &raw mut local)
    };
    if converted == 0 {
        return utc;
    }

    let byte = |value: u16| u8::try_from(value).expect("calendar fields fit a byte");
    Civil {
        year: i64::from(local.wYear),
        month: byte(local.wMonth),
        day: byte(local.wDay),
        hour: byte(local.wHour),
        minute: byte(local.wMinute),
        second: byte(local.wSecond),
    }
}

/// Whole seconds since 1970, rounded towards the past.
fn unix_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(before) => {
            let before = before.duration();
            let whole = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
            -whole - i64::from(before.subsec_nanos() > 0)
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn civil(year: i64, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Civil {
        Civil { year, month, day, hour, minute, second }
    }

    #[test]
    fn utc_knows_leap_days() {
        let at = |seconds| utc(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), civil(1970, 1, 1, 0, 0, 0));
        assert_eq!(at(1_709_210_096), civil(2024, 2, 29, 12, 34, 56));
        assert_eq!(at(951_782_400), civil(2000, 2, 29, 0, 0, 0));
        assert_eq!(at(1_735_689_599), civil(2024, 12, 31, 23, 59, 59));
    }

    #[test]
    fn utc_works_before_1970() {
        let before = |ago| utc(UNIX_EPOCH - ago);
        assert_eq!(before(Duration::from_secs(14_182_940)), civil(1969, 7, 20, 20, 17, 40));
        assert_eq!(before(Duration::from_millis(500)), civil(1969, 12, 31, 23, 59, 59));
        assert_eq!(before(Duration::from_hours(24)), civil(1969, 12, 31, 0, 0, 0));
    }

    #[test]
    fn local_is_the_same_moment_within_a_day_of_utc() {
        // 2024-06-15T12:34:56Z; time zones lie between -12 and +14 hours.
        let local = local(UNIX_EPOCH + Duration::from_secs(1_718_454_896));
        assert_eq!((local.year, local.month, local.second), (2024, 6, 56));
        assert!((15..=16).contains(&local.day), "{local:?}");
    }
}
