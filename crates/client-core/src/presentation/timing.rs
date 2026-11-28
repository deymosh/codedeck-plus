//! How long the agent's steps took, from the times on transcript entries.
//!
//! Every entry carries the moment the agent host wrote it, as an ISO-8601
//! UTC string. A call's time is from its call entry to its result; a time
//! the agent spent waiting on the user — a card open until it was answered —
//! is not the step's and is taken out, so a command that ran in a moment
//! after a minute's wait for approval reads as the moment ([`Waits`] says
//! which waits a span is taken to hold).

/// Milliseconds since the epoch of an ISO-8601 time such as
/// `2026-08-05T12:30:00.123Z` (any number of fraction digits, `Z` or a
/// `±HH:MM` offset); `None` for anything else, so a peer's odd timestamp
/// only costs that step its time.
pub fn epoch_ms(iso: &str) -> Option<u64> {
    let b = iso.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let digits = b.get(from..from + len)?;
        digits.iter().try_fold(0i64, |n, d| d.is_ascii_digit().then(|| n * 10 + i64::from(d - b'0')))
    };
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    if !(at(4, b'-') && at(7, b'-') && (at(10, b'T') || at(10, b't')) && at(13, b':') && at(16, b':')) {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1..=month_days).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut i = 19;
    let mut millis = 0i64;
    if at(i, b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            if i - start < 3 {
                millis = millis * 10 + i64::from(b[i] - b'0');
            }
            i += 1;
        }
        if i == start {
            return None;
        }
        for _ in (i - start)..3 {
            millis *= 10;
        }
    }
    let offset_min = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(&sign @ (b'+' | b'-')) if i + 6 == b.len() && at(i + 3, b':') => {
            let (h, m) = (num(i + 1, 2)?, num(i + 4, 2)?);
            if h > 23 || m > 59 {
                return None;
            }
            if sign == b'+' { h * 60 + m } else { -(h * 60 + m) }
        }
        _ => return None,
    };
    let secs = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second - offset_min * 60;
    u64::try_from(secs * 1_000 + millis).ok()
}

/// Days from 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Half-open spans `[from, to)`, sorted and disjoint once [`merged`].
type Spans = Vec<(u64, u64)>;

fn merged(mut spans: Spans) -> Spans {
    spans.retain(|(from, to)| to > from);
    spans.sort_unstable();
    let mut out: Spans = Vec::with_capacity(spans.len());
    for (from, to) in spans {
        match out.last_mut() {
            Some(last) if from <= last.1 => last.1 = last.1.max(to),
            _ => out.push((from, to)),
        }
    }
    out
}

fn length(spans: &[(u64, u64)]) -> u64 {
    spans.iter().map(|(a, b)| b - a).sum()
}

/// The parts of `spans` that lie outside `cut`; both merged.
fn minus(spans: &[(u64, u64)], cut: &[(u64, u64)]) -> Spans {
    let mut out = Vec::new();
    for &(mut a, b) in spans {
        for &(c, d) in cut {
            if d <= a || c >= b {
                continue;
            }
            if c > a {
                out.push((a, c));
            }
            a = a.max(d);
        }
        if a < b {
            out.push((a, b));
        }
    }
    out
}

/// The spans the agent spent waiting on the user, one per card.
///
/// No entry ties a card to the call it holds up, so a wait is taken to
/// belong to a span only when the span holds it whole: a call held up by a
/// card is written before the card opens and gets its result after it is
/// answered, while a call running beside it — one that finished while the
/// card was still open, or started after it opened — does not hold it, and
/// keeps its time.
#[derive(Debug, Default)]
pub struct Waits(Spans);

impl Waits {
    pub fn new(spans: Spans) -> Self {
        Self(spans.into_iter().filter(|(from, to)| to > from).collect())
    }

    /// The waits `[from, to]` holds whole, merged.
    fn within(&self, from: u64, to: u64) -> Spans {
        merged(self.0.iter().copied().filter(|&(a, b)| a >= from && b <= to).collect())
    }

    /// A call's time: `from` to `to` less the waits it holds. `None` when
    /// `to` is before `from` (clocks that disagree say nothing true).
    pub fn busy(&self, from: u64, to: u64) -> Option<u64> {
        let total = to.checked_sub(from)?;
        Some(total - length(&self.within(from, to)))
    }

    /// A group's time, from `from` to `to`, with its `calls`' spans: the
    /// waits it holds come out, except where one of its calls was running
    /// rather than waiting — the group was busy then.
    pub fn group_busy(&self, from: u64, to: u64, calls: &[(u64, u64)]) -> Option<u64> {
        let total = to.checked_sub(from)?;
        let waits = self.within(from, to);
        let running = merged(calls.iter().flat_map(|&(a, b)| minus(&[(a, b)], &self.within(a, b))).collect());
        let idle = minus(&waits, &running);
        Some(total - length(&idle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times_read_as_the_epoch_milliseconds_they_name() {
        assert_eq!(epoch_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(epoch_ms("2026-08-05T12:30:01.250Z"), Some(1_785_933_001_250));
        // a leap day, and the day after it
        assert_eq!(epoch_ms("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
        assert_eq!(epoch_ms("2024-03-01T00:00:00Z"), Some(1_709_251_200_000));
        // fraction digits beyond milliseconds are dropped, fewer are scaled
        assert_eq!(epoch_ms("1970-01-01T00:00:01.5Z"), Some(1_500));
        assert_eq!(epoch_ms("1970-01-01T00:00:01.123456Z"), Some(1_123));
        // an offset names the same instant
        assert_eq!(epoch_ms("2026-08-05T14:30:01.250+02:00"), epoch_ms("2026-08-05T12:30:01.250Z"));
        assert_eq!(epoch_ms("2026-08-05T10:00:01.250-02:30"), epoch_ms("2026-08-05T12:30:01.250Z"));
    }

    #[test]
    fn anything_but_an_iso_time_has_no_time() {
        for bad in [
            "",
            "t",
            "2026-08-05",
            "2026-08-05T12:30:01",
            "2026-08-05 12:30:01Z",
            "2026-13-05T12:30:01Z",
            "2026-08-05T24:00:00Z",
            "2026-08-05T12:30:01.Z",
            "2026-08-05T12:30:01Zjunk",
            "2026-08-05T12:30:01+0200",
            // days a month does not have, and the 29th of a common February
            "2026-02-30T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2100-02-29T00:00:00Z",
            "1969-12-31T23:59:59Z",
            "２026-08-05T12:30:01Z",
        ] {
            assert_eq!(epoch_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_span_loses_only_the_waits_it_holds_whole() {
        let waits = Waits::new(vec![(10, 20), (15, 30), (50, 60), (70, 70)]);
        // two cards open at once count once
        assert_eq!(waits.busy(0, 100), Some(100 - 20 - 10));
        // a call that ended, or began, while a card was open was not held up by it
        assert_eq!(waits.busy(25, 55), Some(30));
        assert_eq!(waits.busy(12, 18), Some(6));
        assert_eq!(waits.busy(45, 60), Some(5));
        assert_eq!(waits.busy(5, 4), None);
    }

    #[test]
    fn a_group_is_busy_while_any_of_its_calls_runs() {
        let waits = Waits::new(vec![(2_000, 62_000)]);
        // B (1 → 63 s) waits on its card; A (0 → 10 s) runs beside it.
        let calls = [(0, 10_000), (1_000, 63_000)];
        assert_eq!(waits.busy(0, 10_000), Some(10_000));
        assert_eq!(waits.busy(1_000, 63_000), Some(2_000));
        assert_eq!(waits.group_busy(0, 63_000, &calls), Some(63_000 - 52_000));
        // B alone: the wait is all idle
        assert_eq!(waits.group_busy(1_000, 63_000, &calls[1..]), Some(2_000));
        assert_eq!(waits.group_busy(5, 4, &[]), None);
    }
}
