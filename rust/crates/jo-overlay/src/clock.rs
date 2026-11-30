//! How the overlay tells the time: the live clock, countdowns and "time
//! left" texts, in one set of formats used everywhere.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Timelike};

/// Windows' short time format uses a 12-hour clock (`h`, not `H`), read
/// once from the user's regional settings; 24-hour when unreadable.
pub fn twelve_hour() -> bool {
    static TWELVE: OnceLock<bool> = OnceLock::new();
    *TWELVE.get_or_init(|| {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Control Panel\International")
            .and_then(|k| k.get_value::<String, _>("sShortTime"))
            .is_ok_and(|f| uses_12h(&f))
    })
}

/// Whether a Windows time pattern (`"HH:mm"`, `"h:mm tt"`) is a 12-hour one.
pub fn uses_12h(pattern: &str) -> bool {
    pattern.contains('h') && !pattern.contains('H')
}

/// The live clock: `"14:32:07"`, or `"2:32:07 PM"` on a 12-hour system.
pub fn clock_text(t: DateTime<Local>, twelve: bool) -> String {
    if twelve { t.format("%-I:%M:%S %p").to_string() } else { t.format("%H:%M:%S").to_string() }
}

/// A time of day without seconds (the snooze menu's "until 14:45").
pub fn clock_hm(t: DateTime<Local>, twelve: bool) -> String {
    if twelve { t.format("%-I:%M %p").to_string() } else { t.format("%H:%M").to_string() }
}

/// A live countdown: `"14:32"` (m:ss) under an hour, `"1:02:03"` over.
/// Rounds up, so it reads `"0:01"` until the moment it ends.
pub fn countdown_text(left: Duration) -> String {
    let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Coarse time left for slower things (an SLA): `"<1m"`, `"18m"`, `"1h 05m"`.
pub fn left_text(left: Duration) -> String {
    let mins = left.as_secs() / 60;
    match mins {
        0 => "<1m".to_owned(),
        1..60 => format!("{mins}m"),
        _ => format!("{}h {:02}m", mins / 60, mins % 60),
    }
}

/// How long until the wall clock's next whole second (plus a hair, so the
/// repaint lands just after it ticks over).
pub fn until_next_second(now: DateTime<Local>) -> Duration {
    let into = Duration::from_nanos(u64::from(now.nanosecond() % 1_000_000_000));
    Duration::from_secs(1).saturating_sub(into) + Duration::from_millis(2)
}

/// The instant of the wall clock's next whole second.
pub fn next_second(now: Instant, wall: DateTime<Local>) -> Instant {
    now + until_next_second(wall)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(h: u32, m: u32, s: u32, ms: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, 30, h, m, s).unwrap() + chrono::Duration::milliseconds(i64::from(ms))
    }

    #[test]
    fn clock_formats() {
        assert_eq!(clock_text(at(14, 32, 7, 0), false), "14:32:07");
        assert_eq!(clock_text(at(9, 5, 0, 0), false), "09:05:00");
        assert_eq!(clock_text(at(14, 32, 7, 0), true), "2:32:07 PM");
        assert_eq!(clock_text(at(0, 1, 2, 0), true), "12:01:02 AM");
        assert_eq!(clock_hm(at(14, 45, 59, 0), false), "14:45");
        assert_eq!(clock_hm(at(14, 45, 59, 0), true), "2:45 PM");
        assert!(uses_12h("h:mm tt") && !uses_12h("HH:mm") && !uses_12h("H:mm"));
    }

    #[test]
    fn countdowns() {
        assert_eq!(countdown_text(Duration::from_secs(14 * 60 + 32)), "14:32");
        assert_eq!(countdown_text(Duration::from_millis(14 * 60_000 + 31_200)), "14:32", "rounds up");
        assert_eq!(countdown_text(Duration::from_secs(59)), "0:59");
        assert_eq!(countdown_text(Duration::ZERO), "0:00");
        assert_eq!(countdown_text(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(countdown_text(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(left_text(Duration::from_secs(30)), "<1m");
        assert_eq!(left_text(Duration::from_secs(18 * 60 + 59)), "18m");
        assert_eq!(left_text(Duration::from_secs(65 * 60)), "1h 05m");
    }

    #[test]
    fn ticks_land_just_after_each_second() {
        let d = until_next_second(at(14, 0, 0, 250));
        assert_eq!(d, Duration::from_millis(752));
        let d = until_next_second(at(14, 0, 0, 999));
        assert!(d <= Duration::from_millis(3), "{d:?}");
        assert!(until_next_second(at(14, 0, 0, 0)) <= Duration::from_millis(1002), "never more than a second");
        let now = Instant::now();
        assert_eq!(next_second(now, at(14, 0, 0, 500)), now + Duration::from_millis(502));
    }
}
