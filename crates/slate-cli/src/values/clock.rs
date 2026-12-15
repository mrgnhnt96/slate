//! Date-times for `now`, `date "..."` and `format`: milliseconds since
//! 1970-01-01 UTC, read and written by the proleptic Gregorian calendar
//! (days from civil, after Howard Hinnant's algorithms).

const DAY: i64 = 86_400_000;

/// The parts of a date-time.
struct Civil {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    milli: i64,
}

fn civil(ms: i64) -> Civil {
    let days = ms.div_euclid(DAY);
    let of_day = ms.rem_euclid(DAY);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Civil {
        year,
        month,
        day,
        hour: of_day / 3_600_000,
        minute: of_day / 60_000 % 60,
        second: of_day / 1000 % 60,
        milli: of_day % 1000,
    }
}

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn from_civil(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * DAY + ((hour * 60 + minute) * 60 + second) * 1000
}

/// `2026-12-15T10:20:30Z`, with `.123` before the `Z` when there are
/// milliseconds.
pub fn iso(ms: i64) -> String {
    let c = civil(ms);
    let milli = if c.milli == 0 { String::new() } else { format!(".{:03}", c.milli) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{milli}Z", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

/// Reads `2026-01-05`, `2026-01-05T09:30`, `2026-01-05 09:30:15` or
/// `2026-01-05T09:30:15.250Z` (UTC, which is all there is).
pub fn parse(text: &str) -> Result<i64, String> {
    let bad = || format!("{text:?} isn't a date-time: write 2026-01-05, 2026-01-05T09:30 or 2026-01-05T09:30:15Z");
    let text = text.trim();
    let (date, time) = match text.split_once(['T', ' ']) {
        Some((date, time)) => (date, Some(time.strip_suffix('Z').unwrap_or(time))),
        None => (text.strip_suffix('Z').unwrap_or(text), None),
    };
    let whole = |part: &str, width: usize| -> Result<i64, String> {
        if part.len() == width && part.bytes().all(|b| b.is_ascii_digit()) {
            part.parse().map_err(|_| bad())
        } else {
            Err(bad())
        }
    };
    let mut parts = date.split('-');
    let (year, month, day) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(y), Some(m), Some(d), None) => (whole(y, 4)?, whole(m, 2)?, whole(d, 2)?),
        _ => return Err(bad()),
    };
    if !(1..=12).contains(&month) || day < 1 || day > days_in(year, month) {
        return Err(format!("{text:?} isn't a real date: month {month}, day {day}"));
    }
    let (mut hour, mut minute, mut second, mut milli) = (0, 0, 0, 0);
    if let Some(time) = time {
        let (clock, fraction) = match time.split_once('.') {
            Some((clock, fraction)) => (clock, Some(fraction)),
            None => (time, None),
        };
        let mut parts = clock.split(':');
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(h), Some(m), s, None) => {
                hour = whole(h, 2)?;
                minute = whole(m, 2)?;
                second = s.map(|s| whole(s, 2)).transpose()?.unwrap_or(0);
            }
            _ => return Err(bad()),
        }
        if let Some(fraction) = fraction {
            if fraction.is_empty() || fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            milli = format!("{fraction:0<3}").parse().map_err(|_| bad())?;
        }
        if hour > 23 || minute > 59 || second > 59 {
            return Err(format!("{text:?} isn't a real time: {hour}:{minute:02}:{second:02}"));
        }
    }
    Ok(from_civil(year, month, day, hour, minute, second) + milli)
}

/// A date-time as `pattern` writes it: `yyyy` `yy` `MM` `dd` `HH` `mm`
/// `ss` `SSS`, `'text'` as it is, anything else that isn't a letter as it
/// is. A letter that isn't a field is an error rather than a guess.
pub fn format(ms: i64, pattern: &str) -> Result<String, String> {
    let c = civil(ms);
    let mut out = String::new();
    let chars: Vec<char> = pattern.chars().collect();
    let mut at = 0;
    while at < chars.len() {
        let letter = chars[at];
        let run = chars[at..].iter().take_while(|next| **next == letter).count();
        let width = |wanted: &[usize]| {
            if wanted.contains(&run) {
                Ok(())
            } else {
                Err(format!(
                    "format {pattern:?}: {} isn't a field; {letter} is written {}",
                    letter.to_string().repeat(run),
                    wanted.iter().map(|w| letter.to_string().repeat(*w)).collect::<Vec<_>>().join(" or ")
                ))
            }
        };
        match letter {
            'y' => {
                width(&[4, 2])?;
                out += &if run == 4 { format!("{:04}", c.year) } else { format!("{:02}", c.year.rem_euclid(100)) };
            }
            'M' => {
                width(&[2])?;
                out += &format!("{:02}", c.month);
            }
            'd' => {
                width(&[2])?;
                out += &format!("{:02}", c.day);
            }
            'H' => {
                width(&[2])?;
                out += &format!("{:02}", c.hour);
            }
            'm' => {
                width(&[2])?;
                out += &format!("{:02}", c.minute);
            }
            's' => {
                width(&[2])?;
                out += &format!("{:02}", c.second);
            }
            'S' => {
                width(&[3])?;
                out += &format!("{:03}", c.milli);
            }
            '\'' => {
                // Up to the closing quote; `''` is a quote.
                let close = chars[at + 1..].iter().position(|next| *next == '\'');
                let Some(close) = close else {
                    return Err(format!("format {pattern:?}: the ' has no closing '"));
                };
                if close == 0 {
                    out.push('\'');
                } else {
                    out.extend(&chars[at + 1..at + 1 + close]);
                }
                at += close + 2;
                continue;
            }
            letter if letter.is_ascii_alphabetic() => {
                return Err(format!(
                    "format {pattern:?}: {letter} isn't a field (yyyy yy MM dd HH mm ss SSS); put text in 'quotes'"
                ));
            }
            other => out.extend(std::iter::repeat_n(other, run)),
        }
        at += run;
    }
    Ok(out)
}

/// A span as `3d`, or `1d 2h 30m` when it isn't one unit.
pub fn span(ms: i64) -> String {
    if ms == 0 {
        return "0s".to_owned();
    }
    let (sign, mut left) = if ms < 0 { ("-", -ms) } else { ("", ms) };
    let mut parts = Vec::new();
    for (unit, scale) in [("w", 604_800_000), ("d", DAY), ("h", 3_600_000), ("m", 60_000), ("s", 1000), ("ms", 1)] {
        if left >= scale {
            parts.push(format!("{}{unit}", left / scale));
            left %= scale;
        }
    }
    format!("{sign}{}", parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_go_there_and_back() {
        for text in ["1970-01-01T00:00:00Z", "2026-12-15T10:20:30Z", "2024-02-29T23:59:59Z", "1969-07-20T20:17:40Z"] {
            assert_eq!(iso(parse(text).unwrap()), text);
        }
        assert_eq!(parse("2026-01-05").unwrap(), 1_767_571_200_000);
        assert_eq!(parse("2026-01-05 09:30").unwrap(), 1_767_571_200_000 + 34_200_000);
        assert_eq!(iso(parse("2026-01-05T09:30:15.25Z").unwrap()), "2026-01-05T09:30:15.250Z");
    }

    #[test]
    fn bad_dates_say_why() {
        assert!(parse("2026-02-30").unwrap_err().contains("isn't a real date"));
        assert!(parse("2026-13-01").unwrap_err().contains("isn't a real date"));
        assert!(parse("2026-01-05T25:00").unwrap_err().contains("isn't a real time"));
        assert!(parse("yesterday").unwrap_err().contains("isn't a date-time"));
        assert!(parse("2026-1-5").unwrap_err().contains("isn't a date-time"));
    }

    #[test]
    fn patterns_write_fields_and_quoted_text() {
        let at = parse("2026-01-05T09:03:07.042Z").unwrap();
        assert_eq!(format(at, "yyyy-MM-dd").unwrap(), "2026-01-05");
        assert_eq!(format(at, "dd/MM/yy HH:mm:ss.SSS").unwrap(), "05/01/26 09:03:07.042");
        assert_eq!(format(at, "yyyy'T'HH").unwrap(), "2026T09");
        assert!(format(at, "yyyy-MMM").unwrap_err().contains("isn't a field"));
        assert!(format(at, "hh").unwrap_err().contains("isn't a field"));
        assert!(format(at, "'open").unwrap_err().contains("closing"));
    }

    #[test]
    fn spans_read_back_short() {
        assert_eq!(span(3 * DAY), "3d");
        assert_eq!(span(-90 * 60_000), "-1h 30m");
        assert_eq!(span(0), "0s");
    }
}
