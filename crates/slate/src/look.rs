//! The time and look a run sets for a launch: what `slate.toml`, a `.slate`
//! file's `app` block and flags say, and the `SLATE_*` values the app is
//! launched with (`docs/time-and-look.md`).

use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, TimeZone};

/// One setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Time,
    Zone,
    Appearance,
    Accent,
    TextSize,
    Locale,
}

impl Key {
    /// Every setting, in the order they're told.
    pub const ALL: [Key; 6] = [Key::Time, Key::Zone, Key::Appearance, Key::Accent, Key::TextSize, Key::Locale];

    /// The key in `slate.toml` and an `app` block.
    pub fn name(self) -> &'static str {
        match self {
            Key::Time => "time",
            Key::Zone => "zone",
            Key::Appearance => "appearance",
            Key::Accent => "accent",
            Key::TextSize => "text_size",
            Key::Locale => "locale",
        }
    }

    /// The name of the launch value that carries it.
    pub fn env(self) -> &'static str {
        match self {
            Key::Time => "SLATE_TIME",
            Key::Zone => "SLATE_ZONE",
            Key::Appearance => "SLATE_APPEARANCE",
            Key::Accent => "SLATE_ACCENT",
            Key::TextSize => "SLATE_TEXT_SIZE",
            Key::Locale => "SLATE_LOCALE",
        }
    }

    /// Checks `text` as this setting, and gives it as the app gets it.
    pub fn read(self, text: &str) -> Result<String, String> {
        match self {
            Key::Time => time(text).map(|time| time.to_string()),
            Key::Zone => zone(text).map(|_| text.to_owned()),
            Key::Appearance if matches!(text, "light" | "dark") => Ok(text.to_owned()),
            Key::Appearance => Err(format!("appearance is light or dark, not {text:?}")),
            Key::Accent => {
                let hex = text.strip_prefix('#').unwrap_or_default();
                if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    Ok(text.to_ascii_lowercase())
                } else {
                    Err(format!("accent is a colour as #rrggbb, like #1e88e5, not {text:?}"))
                }
            }
            Key::TextSize => text
                .parse::<f64>()
                .ok()
                .filter(|scale| (0.5..=3.0).contains(scale))
                .map(|scale| scale.to_string())
                .ok_or_else(|| format!("text_size is a scale from 0.5 to 3, like 1.5, not {text:?}")),
            Key::Locale => locale(text).map(|()| text.to_owned()),
        }
    }
}

/// `2026-03-14T09:26` or `2026-03-14T09:26:30`.
fn time(text: &str) -> Result<DateTime, String> {
    let wrong = || format!("time is a date and time like 2026-03-14T09:26 or 2026-03-14T09:26:30, not {text:?}");
    // Where the digits are; the rest must be as written here.
    let shape = "0000-00-00T00:00:00";
    let fits = |part: &str| {
        part.len() <= shape.len()
            && part.bytes().zip(shape.bytes()).all(|(c, s)| if s == b'0' { c.is_ascii_digit() } else { c == s })
    };
    let (part, rest) = match text.get(..19) {
        Some(part) if fits(part) => (part, &text[19..]),
        _ => match text.get(..16) {
            Some(part) if fits(part) => (part, &text[16..]),
            _ => return Err(wrong()),
        },
    };
    if rest.starts_with(['Z', 'z', '+', '-']) {
        return Err("time takes the time the app shows, without an offset; set the zone with zone".into());
    }
    if rest.starts_with('.') {
        return Err(format!("time takes whole seconds, not {text:?}"));
    }
    if !rest.is_empty() {
        return Err(wrong());
    }
    let number = |from: usize, to: usize| part.get(from..to).and_then(|digits| digits.parse::<i16>().ok());
    let small = |from, to| number(from, to).and_then(|number| i8::try_from(number).ok());
    let second = if part.len() == 19 { small(17, 19) } else { Some(0) };
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) =
        (number(0, 4), small(5, 7), small(8, 10), small(11, 13), small(14, 16), second)
    else {
        return Err(wrong());
    };
    DateTime::new(year, month, day, hour, minute, second, 0).map_err(|_| wrong())
}

/// The zone called `name`, in this computer's time zone database.
fn zone(name: &str) -> Result<TimeZone, String> {
    TimeZone::get(name)
        .ok()
        // The database answers to any case; a phone's may not.
        .filter(|zone| zone.iana_name() == Some(name))
        .ok_or_else(|| format!("zone {name:?} isn't a time zone this computer knows, like Europe/Berlin or UTC"))
}

/// A BCP 47 language tag: `de-DE`, `fr`, `zh-Hant-TW`.
fn locale(text: &str) -> Result<(), String> {
    if text.contains('_') {
        return Err(format!("locale {text:?} is written with -: {}", text.replace('_', "-")));
    }
    let mut parts = text.split('-');
    let language = parts.next().unwrap_or_default();
    let fine = matches!(language.len(), 2 | 3 | 5..=8)
        && language.chars().all(|c| c.is_ascii_alphabetic())
        && parts.all(|part| (1..=8).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric()));
    if fine { Ok(()) } else { Err(format!("locale is a language tag like de-DE or fr, not {text:?}")) }
}

/// The settings of one launch, each `None` leaving it as the device has it.
/// Each value is checked, and written as the app gets it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Look {
    values: [Option<String>; 6],
}

impl Look {
    pub fn get(&self, key: Key) -> Option<&str> {
        self.values[key as usize].as_deref()
    }

    /// Checks `text` and takes it as `key`.
    pub fn set(&mut self, key: Key, text: &str) -> Result<(), String> {
        self.values[key as usize] = Some(key.read(text)?);
        Ok(())
    }

    /// Takes each setting of `under` this one leaves alone.
    pub fn fill(&mut self, under: &Look) {
        for (value, under) in self.values.iter_mut().zip(&under.values) {
            if value.is_none() {
                value.clone_from(under);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.values.iter().all(Option::is_none)
    }

    /// The settings that are set.
    pub fn iter(&self) -> impl Iterator<Item = (Key, &str)> {
        Key::ALL.into_iter().filter_map(|key| Some((key, self.get(key)?)))
    }

    /// The launch values: `SLATE_TIME` and the rest, for what's set.
    pub fn values(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.iter().map(|(key, value)| (key.env(), value))
    }

    /// The process environment of a launch: the launch values, and `TZ` for
    /// a zone, so the system's local time is that zone's.
    pub fn env(&self) -> Vec<(String, String)> {
        self.values()
            .chain(self.get(Key::Zone).map(|zone| ("TZ", zone)))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    /// Refuses a time its zone skips, when the clocks go forward. A time
    /// that comes twice is the first of the two.
    pub fn check(&self) -> Result<(), String> {
        let (Some(at), Some(name)) = (self.get(Key::Time), self.get(Key::Zone)) else {
            return Ok(());
        };
        match zone(name)?.to_ambiguous_timestamp(time(at)?).offset() {
            AmbiguousOffset::Gap { .. } => {
                Err(format!("time {at} doesn't exist in {name}: the clocks go forward past it"))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_setting_is_checked_and_written_as_the_app_gets_it() {
        let read = |key: Key, text: &str| key.read(text);
        assert_eq!(read(Key::Time, "2026-03-14T09:26").unwrap(), "2026-03-14T09:26:00");
        assert_eq!(read(Key::Time, "2028-02-29T23:59:30").unwrap(), "2028-02-29T23:59:30");
        for offset in ["2026-03-14T09:26:00+01:00", "2026-03-14T09:26Z"] {
            assert!(read(Key::Time, offset).unwrap_err().contains("without an offset"), "{offset}");
        }
        assert!(read(Key::Time, "2026-03-14T09:26:00.5").unwrap_err().contains("whole seconds"));
        for wrong in ["2026-02-29T09:26", "2026-03-14 09:26", "09:26", "2026-03-14T24:00", "2026-03-14T09:26:0é"] {
            assert!(read(Key::Time, wrong).is_err(), "{wrong}");
        }
        assert_eq!(read(Key::Zone, "Europe/Berlin").unwrap(), "Europe/Berlin");
        assert_eq!(read(Key::Zone, "UTC").unwrap(), "UTC");
        for wrong in ["Europe/Nowhere", "europe/berlin", "/etc/passwd", "+01:00"] {
            assert!(read(Key::Zone, wrong).unwrap_err().contains(wrong), "{wrong}");
        }
        assert_eq!(read(Key::Appearance, "dark").unwrap(), "dark");
        assert!(read(Key::Appearance, "Dark").is_err());
        assert_eq!(read(Key::Accent, "#1E88e5").unwrap(), "#1e88e5");
        assert!(read(Key::Accent, "1e88e5").is_err() && read(Key::Accent, "#fff").is_err());
        assert_eq!(read(Key::TextSize, "1.50").unwrap(), "1.5");
        assert_eq!(read(Key::TextSize, "3").unwrap(), "3");
        for wrong in ["0.4", "3.1", "NaN", "big"] {
            assert!(read(Key::TextSize, wrong).is_err(), "{wrong}");
        }
        for tag in ["de-DE", "fr", "ar-EG", "zh-Hant-TW", "es-419"] {
            assert_eq!(read(Key::Locale, tag).unwrap(), tag);
        }
        assert!(read(Key::Locale, "de_DE").unwrap_err().contains("de-DE"));
        assert!(read(Key::Locale, "d").is_err() && read(Key::Locale, "de-").is_err());
    }

    fn look(settings: &[(Key, &str)]) -> Look {
        let mut look = Look::default();
        for (key, value) in settings {
            look.set(*key, value).unwrap();
        }
        look
    }

    #[test]
    fn a_time_the_clocks_skip_is_refused_and_one_that_comes_twice_is_taken() {
        let at = |time| look(&[(Key::Time, time), (Key::Zone, "Europe/Berlin")]).check();
        assert!(at("2026-03-29T02:30").unwrap_err().contains("doesn't exist in Europe/Berlin"));
        assert_eq!(at("2026-10-25T02:30"), Ok(()));
        assert_eq!(look(&[(Key::Time, "2026-03-29T02:30")]).check(), Ok(()));
    }

    #[test]
    fn the_launch_values_are_what_is_set_with_tz_for_a_zone() {
        let mut set = look(&[(Key::Accent, "#1e88e5")]);
        set.fill(&look(&[(Key::Accent, "#000000"), (Key::Zone, "UTC")]));
        let env = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(set.env(), [env("SLATE_ZONE", "UTC"), env("SLATE_ACCENT", "#1e88e5"), env("TZ", "UTC")]);
        assert!(Look::default().env().is_empty());
    }
}
