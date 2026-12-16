//! The time the app shows (`docs/time-and-look.md`): the test's fixed time
//! when slate launched the app with one, and the system's otherwise.
//!
//! The fixed time doesn't move: every read gives the same time for the whole
//! launch. It's the time of day the app shows, not a timer; measure how long
//! something takes with `Instant`, never by subtracting two reads.
//!
//! ```ignore
//! let stamp = chrono::DateTime::<chrono::Local>::from(slate::clock::now()).format("%H:%M");
//! ```

use std::sync::OnceLock;
use std::time::SystemTime;

use jiff::Timestamp;
use jiff::tz::TimeZone;

pub use jiff::civil::Date;

use crate::look::Look;

/// Now: the fixed time under Slate, `SystemTime::now()` otherwise.
pub fn now() -> SystemTime {
    static FIXED: OnceLock<Option<SystemTime>> = OnceLock::new();
    FIXED.get_or_init(|| fixed(crate::look())).unwrap_or_else(SystemTime::now)
}

/// Today's date in the app's time zone, read from [`now`].
pub fn today() -> Date {
    let now = Timestamp::try_from(now()).unwrap_or(Timestamp::UNIX_EPOCH);
    now.to_zoned(local(crate::look())).date()
}

/// The name of the time zone slate launched the app in, like
/// `Europe/Berlin`, or `None` when it set none and the app is in the
/// system's. The process's `TZ` is that zone too, so `chrono::Local` and
/// anything else that asks the system for the local zone gets it.
pub fn zone() -> Option<&'static str> {
    crate::look().zone()
}

/// The zone the app's times are read in: the look's, else the system's.
fn local(look: &Look) -> TimeZone {
    look.zone().and_then(|name| TimeZone::get(name).ok()).unwrap_or_else(TimeZone::system)
}

/// The look's time as an instant, read in its zone. A time that comes twice
/// is the first of the two.
fn fixed(look: &Look) -> Option<SystemTime> {
    let at = look.time()?;
    let instant = local(look).to_ambiguous_timestamp(at).compatible().ok()?;
    Some(instant.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn look(vars: &[(&str, &str)]) -> Look {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        let (look, problems) = Look::from_vars(|name| vars.get(name).map(|value| (*value).to_owned()));
        assert!(problems.is_empty(), "{problems:?}");
        look
    }

    #[test]
    fn the_fixed_time_is_read_in_the_zone() {
        let berlin = look(&[("SLATE", "1"), ("SLATE_TIME", "2026-03-14T09:26:00"), ("SLATE_ZONE", "Europe/Berlin")]);
        let instant = Timestamp::try_from(fixed(&berlin).unwrap()).unwrap();
        assert_eq!(instant.to_string(), "2026-03-14T08:26:00Z");
        // The hour the clocks go back in comes twice: the first one.
        let twice = look(&[("SLATE", "1"), ("SLATE_TIME", "2026-10-25T02:30:00"), ("SLATE_ZONE", "Europe/Berlin")]);
        assert_eq!(Timestamp::try_from(fixed(&twice).unwrap()).unwrap().to_string(), "2026-10-25T00:30:00Z");
    }

    #[test]
    fn without_slate_there_is_no_fixed_time() {
        assert_eq!(fixed(&look(&[("SLATE_TIME", "2026-03-14T09:26:00")])), None);
        assert_eq!(fixed(&look(&[("SLATE", "1")])), None);
        let token = "t".repeat(32);
        assert!(fixed(&look(&[("SLATE_TOKEN", &token), ("SLATE_TIME", "2026-03-14T09:26:00")])).is_some());
    }
}
