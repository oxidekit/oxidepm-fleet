//! RFC 3339 timestamps and UTC display times.
//!
//! The accepted text is checked here, so it does not widen with the calendar
//! library. jiff validates the date and time of day and does the arithmetic.

use jiff::{civil, SignedDuration};

const EPOCH: civil::DateTime = civil::DateTime::constant(1970, 1, 1, 0, 0, 0, 0);

/// An instant, ordered the same whatever offset its text used.
///
/// A leap second keeps the preceding second and counts one second or more in
/// nanoseconds, so it sorts after that second and before the next one.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Rfc3339 {
    seconds: i64,
    nanos: u32,
}

impl Rfc3339 {
    /// Reads `YYYY-MM-DD`, then `T`, `t` or a space, `HH:MM:SS` (second 60 is a
    /// leap second), an optional fraction, and `Z`, `z`, `+HH:MM` or `-HH:MM`.
    /// The minus sign U+2212 may stand for `-`. Fraction digits past the ninth
    /// are ignored.
    pub fn parse(text: &str) -> Option<Self> {
        let (head, tail) = text.as_bytes().split_first_chunk::<19>()?;
        let [y0, y1, y2, y3, b'-', m0, m1, b'-', d0, d1, b'T' | b't' | b' ', h0, h1, b':', n0, n1, b':', s0, s1] =
            *head
        else {
            return None;
        };
        let year = i16::from(pair(y0, y1)?) * 100 + i16::from(pair(y2, y3)?);
        let date = civil::Date::new(year, pair(m0, m1)?, pair(d0, d1)?).ok()?;
        let (second, leap) = match pair(s0, s1)? {
            60 => (59, 1_000_000_000),
            second => (second, 0),
        };
        let time = civil::Time::new(pair(h0, h1)?, pair(n0, n1)?, second, 0).ok()?;
        let (fraction, zone) = match tail.strip_prefix(b".") {
            Some(rest) => fraction(rest)?,
            None => (0, tail),
        };
        let local = date.to_datetime(time).duration_since(EPOCH).as_secs();
        Some(Self {
            seconds: local - offset(zone)?,
            nanos: leap + fraction,
        })
    }

    pub fn from_unix_seconds(seconds: i64) -> Self {
        Self { seconds, nanos: 0 }
    }

    /// Whole seconds since 1970, rounded down. A leap second reports the
    /// second before it.
    pub fn unix_seconds(self) -> i64 {
        self.seconds
    }

    /// Nanoseconds past [`Self::unix_seconds`].
    pub fn subsec_nanos(self) -> u32 {
        self.nanos
    }
}

/// `YYYY-MM-DD HH:MM UTC`, or `None` past the year 9999.
pub fn utc_to_the_minute(unix_seconds: i64) -> Option<String> {
    utc(unix_seconds, "%Y-%m-%d %H:%M UTC")
}

/// `YYYY-MM-DD HH:MM:SS UTC`, or `None` past the year 9999.
pub fn utc_to_the_second(unix_seconds: i64) -> Option<String> {
    utc(unix_seconds, "%Y-%m-%d %H:%M:%S UTC")
}

fn utc(unix_seconds: i64, format: &str) -> Option<String> {
    let at = EPOCH
        .checked_add(SignedDuration::from_secs(unix_seconds))
        .ok()?;
    Some(at.strftime(format).to_string())
}

/// Two ASCII digits as a number.
fn pair(tens: u8, ones: u8) -> Option<i8> {
    let digit = |byte: u8| byte.is_ascii_digit().then(|| (byte - b'0') as i8);
    Some(digit(tens)? * 10 + digit(ones)?)
}

/// The digits after the decimal point as nanoseconds, and the text after them.
fn fraction(text: &[u8]) -> Option<(u32, &[u8])> {
    let length = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if length == 0 {
        return None;
    }
    let (digits, rest) = text.split_at(length);
    let nanos = (0..9).fold(0, |nanos, place| {
        nanos * 10 + digits.get(place).map_or(0, |byte| u32::from(byte - b'0'))
    });
    Some((nanos, rest))
}

/// Seconds east of UTC.
fn offset(zone: &[u8]) -> Option<i64> {
    if matches!(zone, b"Z" | b"z") {
        return Some(0);
    }
    let (sign, clock) = match zone.strip_prefix(b"+") {
        Some(clock) => (1, clock),
        None => {
            let clock = zone
                .strip_prefix(b"-")
                .or_else(|| zone.strip_prefix("\u{2212}".as_bytes()))?;
            (-1, clock)
        }
    };
    let &[h0, h1, b':', m0, m1] = clock else {
        return None;
    };
    let (hours, minutes) = (pair(h0, h1)?, pair(m0, m1)?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (i64::from(hours) * 3600 + i64::from(minutes) * 60))
}
