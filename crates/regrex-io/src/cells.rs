//! Cells that are numbers in disguise: missing-value markers, `true` and
//! `false`, times, dates, and numbers followed by a unit (`24.1 km`).
//!
//! Real exports (sensor logs, timetables, Kibana or database dumps) are full
//! of them, and a column of times is exactly what a delay is computed from.

use crate::parse_number_with;

/// Whether a cell stands for a missing value: empty, `-`, `NA`, `null`...
pub fn is_missing(s: &str) -> bool {
    let s = s.trim();
    // No marker is longer than 10 bytes or starts with a digit: most cells
    // are told at once.
    if s.len() > 10 || s.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    s.is_empty()
        || matches!(
            s,
            "-" | "--" | "—" | "–" | "?" | "#N/A" | "#NA" | "#VALUE!" | "#DIV/0!" | "#REF!" | "#NUM!"
                | "#NAME?" | "#NULL!"
                // Spreadsheet errors in Spanish, Catalan, French and German.
                | "#N/D" | "#¡VALOR!" | "#¡DIV/0!" | "#¡REF!" | "#VALEUR!" | "#NV" | "#WERT!"
        )
        || [
            "na", "n/a", "nan", "null", "none", "nil", "missing",
            // No data, in Spanish and Catalan (`s/d`, `n/d`), French and German.
            "s/d", "n/d", "n.d.", "n.a.", "k.a.", "k. a.",
        ]
        .iter()
        .any(|m| s.eq_ignore_ascii_case(m))
}

/// A column read from cells that are not plain numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// The value of each cell (`None` when missing or unreadable).
    pub values: Vec<Option<f64>>,
    /// Decimals to tolerate when the column is computed from others.
    pub decimals: Option<u32>,
    /// The unit written after the numbers, if any.
    pub unit_text: Option<String>,
    /// How the cells were read, for people (`times as minutes`).
    pub note: String,
    /// Whether the cells are dates or times of day (see
    /// [`regrex_core::Table::timestamps`]).
    pub timestamp: bool,
}

/// Reads a column whose cells are not plain numbers, if at least 90% of its
/// non-missing cells are of one kind this module knows.
pub fn read_column(cells: &[&str], comma_decimal: bool) -> Option<Reading> {
    let present = cells.iter().filter(|s| !is_missing(s)).count();
    if present == 0 {
        return None;
    }
    let enough = |n: usize| n * 10 >= present * 9;
    // Whether `f` reads enough of the cells, stopping as soon as too many
    // fail: a column of a million labels is told apart without reading
    // (and keeping) every cell in every way.
    let reads_enough = |f: &dyn Fn(&str) -> bool| -> bool {
        // `enough` holds while at most a tenth of the cells fail.
        let allowed = present / 10;
        let mut failed = 0;
        for s in cells.iter().filter(|s| !is_missing(s)) {
            if !f(s) {
                failed += 1;
                if failed > allowed {
                    return false;
                }
            }
        }
        true
    };
    let read_all = |f: &dyn Fn(&str) -> Option<f64>| -> Vec<Option<f64>> {
        cells
            .iter()
            .map(|s| if is_missing(s) { None } else { f(s) })
            .collect()
    };

    // true / false
    if reads_enough(&|s| parse_bool(s).is_some()) {
        return Some(Reading {
            values: read_all(&parse_bool),
            decimals: Some(0),
            unit_text: None,
            note: BOOL_NOTE.into(),
            timestamp: false,
        });
    }

    // Times, dates, both. Day-first (15/10/2026) unless the cells say
    // otherwise. Seasons (`2011-12`, `2012-13`) look like months but are
    // two years.
    let stamps = |day_first: bool| -> Vec<Option<Stamp>> {
        cells
            .iter()
            .map(|s| {
                if is_missing(s) {
                    None
                } else {
                    parse_stamp(s, day_first)
                }
            })
            .collect()
    };
    let read = |day_first: bool| {
        cells
            .iter()
            .filter(|s| !is_missing(s) && parse_stamp(s, day_first).is_some())
            .count()
    };
    // Counted in full only when one of the two reads enough of the cells.
    let either = !seasons(cells)
        && (reads_enough(&|s| parse_stamp(s, true).is_some())
            || reads_enough(&|s| parse_stamp(s, false).is_some()));
    let (by_day, by_month) = if either {
        (read(true), read(false))
    } else {
        (0, 0)
    };
    if either && enough(by_day.max(by_month)) {
        let parsed = stamps(by_month <= by_day);
        if let Some(reading) = stamp_column(&parsed) {
            return Some(reading);
        }
    }

    // Heights in feet and inches, `5' 10"` or `5ft 10in`, as inches. Only
    // when some cell has both parts.
    if cells
        .iter()
        .any(|s| parse_feet_inches(s).is_some_and(|(_, both)| both))
        && reads_enough(&|s| parse_feet_inches(s).is_some())
    {
        let values: Vec<Option<f64>> = cells
            .iter()
            .map(|s| {
                if is_missing(s) {
                    None
                } else {
                    parse_feet_inches(s).map(|(v, _)| v)
                }
            })
            .collect();
        let whole = values.iter().flatten().all(|v| v.fract() == 0.0);
        return Some(Reading {
            values,
            decimals: Some(if whole { 0 } else { 1 }),
            unit_text: Some("in".to_string()),
            note: "feet and inches as inches".into(),
            timestamp: false,
        });
    }

    // Counts shortened with K, M and B, as dashboards and social media
    // write them: `1.2K`, `3.4M`, `800`. Only when the cells mix them (some
    // bare, or two letters), so that a column of `300K` stays kelvins.
    let shortened: Vec<Option<(f64, Option<char>)>> = cells
        .iter()
        .map(|s| {
            if is_missing(s) {
                None
            } else {
                parse_shortened(s)
            }
        })
        .collect();
    let letters: std::collections::BTreeSet<Option<char>> =
        shortened.iter().flatten().map(|(_, l)| *l).collect();
    if letters.len() >= 2
        && letters.iter().any(Option::is_some)
        && reads_enough(&|s| parse_shortened(s).is_some())
    {
        return Some(Reading {
            values: shortened.iter().map(|p| p.map(|(v, _)| v)).collect(),
            // `1.2K` is rounded to hundreds: no number of decimals says so.
            decimals: None,
            unit_text: None,
            note: "counts with K, M, B as thousands, millions, billions".into(),
            timestamp: false,
        });
    }

    // Whole numbers and fractions, as inches and recipes write them:
    // `8 1/4`, `3/8`, `12`. Only when some cell has a fraction, and not for
    // dates (`1/4` alone in every cell is read as a fraction only when no
    // cell has more than one slash).
    if cells
        .iter()
        .any(|s| s.contains('/') && parse_mixed(s).is_some())
        && reads_enough(&|s| parse_mixed(s).is_some())
    {
        let values: Vec<Option<f64>> = cells
            .iter()
            .map(|s| if is_missing(s) { None } else { parse_mixed(s) })
            .collect();
        // Halves to sixteenths need 1 to 4 decimals; thirds never end.
        let decimals = (0u32..=4).find(|&d| {
            let scale = 10f64.powi(d as i32);
            values
                .iter()
                .flatten()
                .all(|v| ((v * scale) - (v * scale).round()).abs() < 1e-9)
        });
        return Some(Reading {
            values,
            decimals,
            unit_text: None,
            note: "fractions as decimals".into(),
            timestamp: false,
        });
    }

    // Measurements with their uncertainty, as lab sheets write them:
    // `12.34 ± 0.01`, `12.34 +/- 0.01`, `12.34(±0.01)`. The value is read,
    // the uncertainty left out.
    if reads_enough(&|s| parse_plus_minus(s).is_some()) {
        let parsed: Vec<Option<(f64, usize)>> = cells
            .iter()
            .map(|s| {
                if is_missing(s) {
                    None
                } else {
                    parse_plus_minus(s)
                }
            })
            .collect();
        let decimals = parsed.iter().flatten().map(|&(_, d)| d).max().unwrap_or(0);
        return Some(Reading {
            values: parsed.iter().map(|p| p.map(|(v, _)| v)).collect(),
            decimals: Some(decimals as u32),
            unit_text: None,
            note: "values without their ± part".into(),
            timestamp: false,
        });
    }

    // Angles in degrees, minutes and seconds, as GPS coordinates are written:
    // `44°55'35"N`, `3° 41′ 2.5″ W`, `44°55.6'`. South and west are negative.
    if cells.iter().any(|s| s.contains('°')) && reads_enough(&|s| parse_dms(s).is_some()) {
        return Some(Reading {
            values: cells
                .iter()
                .map(|s| if is_missing(s) { None } else { parse_dms(s) })
                .collect(),
            // A second is 0.000278 degrees: no number of decimals says so.
            decimals: None,
            unit_text: Some("°".to_string()),
            note: "degrees, minutes and seconds as degrees".into(),
            timestamp: false,
        });
    }

    // ISO 8601 durations, as web APIs write them (`PT4M13S`, `PT1H2M`).
    let iso = |s: &str| {
        s.trim()
            .strip_prefix('P')
            .filter(|r| !r.is_empty())
            .and_then(|_| crate::iso_duration_days(s.trim()))
    };
    if reads_enough(&|s| iso(s).is_some()) {
        let values: Vec<Option<f64>> = cells
            .iter()
            .map(|s| {
                if is_missing(s) {
                    None
                } else {
                    iso(s).map(|d| d * 1440.0)
                }
            })
            .collect();
        let decimals = if values
            .iter()
            .flatten()
            .all(|v| (v - v.round()).abs() < 1e-9)
        {
            0
        } else {
            2
        };
        return Some(Reading {
            values,
            decimals: Some(decimals),
            unit_text: Some("min".to_string()),
            note: "durations as minutes".into(),
            timestamp: false,
        });
    }

    // Durations in parts: `1h 25m`, `2h`, `45m`, `1 h 20 min`, `3d 4h`,
    // as minutes. Only when some cell has two parts, so that a column of
    // `45m` alone stays metres.
    if cells
        .iter()
        .any(|s| parse_duration(s).is_some_and(|(_, parts)| parts >= 2))
        && reads_enough(&|s| parse_duration(s).is_some())
    {
        let values: Vec<Option<f64>> = cells
            .iter()
            .map(|s| {
                if is_missing(s) {
                    None
                } else {
                    parse_duration(s).map(|(m, _)| m)
                }
            })
            .collect();
        let whole = values.iter().flatten().all(|v| v.fract() == 0.0);
        return Some(Reading {
            values,
            decimals: Some(if whole { 0 } else { 2 }),
            unit_text: Some("min".to_string()),
            note: "durations as minutes".into(),
            timestamp: false,
        });
    }

    // Numbers followed by the same unit: `24.1 km`, `5 min`.
    // Only cells in the first unit found count, so one found after more
    // than a tenth of the cells failed can't be the column's.
    let unit = cells
        .iter()
        .filter(|s| !is_missing(s))
        .take(present / 10 + 1)
        .find_map(|s| number_and_unit(s, comma_decimal))
        .map(|(_, _, u)| u)?;
    let in_unit = |s: &str| {
        number_and_unit(s, comma_decimal)
            .filter(|p| p.2 == unit)
            .map(|(v, d, _)| (v, d))
    };
    if reads_enough(&|s| in_unit(s).is_some()) {
        let same: Vec<Option<(f64, u32)>> = cells
            .iter()
            .map(|s| if is_missing(s) { None } else { in_unit(s) })
            .collect();
        return Some(Reading {
            values: same.iter().map(|p| p.map(|(v, _)| v)).collect(),
            decimals: same.iter().flatten().map(|(_, d)| *d).max(),
            unit_text: Some(unit.to_string()),
            note: format!("numbers in {unit}"),
            timestamp: false,
        });
    }
    None
}

/// A length in feet and inches, `5' 10"`, `5'10`, `5ft 10in`, `6'`: its
/// inches, and whether both parts are written.
fn parse_feet_inches(s: &str) -> Option<(f64, bool)> {
    let s = s
        .trim()
        .replace(['\u{2019}', '\u{2032}'], "'")
        .replace(['\u{201d}', '\u{2033}'], "\"");
    let (feet, rest) = s.split_once("ft").or_else(|| s.split_once('\''))?;
    let feet: f64 = feet.trim().parse().ok()?;
    if !(feet >= 0.0 && feet.fract() == 0.0) {
        return None;
    }
    let inches = rest
        .trim()
        .trim_end_matches("in")
        .trim_end_matches('"')
        .trim_end_matches("''")
        .trim();
    if inches.is_empty() {
        return Some((feet * 12.0, false));
    }
    let inches: f64 = inches.parse().ok()?;
    (0.0..12.0)
        .contains(&inches)
        .then_some((feet * 12.0 + inches, true))
}

/// A count shortened with a letter: `1.2K` is 1200, `3.4M` 3 400 000,
/// `2B` (or `2bn`) 2 000 000 000, and a bare `800` is 800. The letter, if
/// any, comes back too.
fn parse_shortened(s: &str) -> Option<(f64, Option<char>)> {
    let s = s.trim();
    let (number, letter, scale) = if let Some(n) = s.strip_suffix("bn") {
        (n, Some('B'), 1e9)
    } else {
        match s.chars().last()? {
            'K' | 'k' => (&s[..s.len() - 1], Some('K'), 1e3),
            'M' => (&s[..s.len() - 1], Some('M'), 1e6),
            'B' => (&s[..s.len() - 1], Some('B'), 1e9),
            _ => (s, None, 1.0),
        }
    };
    let number = number.trim_end();
    if !number.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
        return None;
    }
    let value: f64 = number.parse().ok()?;
    value.is_finite().then_some((value * scale, letter))
}

/// A duration written in parts, `1h 25m`, `1 h 20 min`, `3d 4h`,
/// `2h30m15s`: its minutes, and how many parts it has. Each unit once, from
/// the largest to the smallest.
fn parse_duration(s: &str) -> Option<(f64, usize)> {
    let s = s.trim();
    let (sign, s) = match s.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, s),
    };
    let mut rest = s.trim_start();
    let (mut minutes, mut parts, mut last) = (0.0, 0, usize::MAX);
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if digits == 0 {
            return None;
        }
        let number: f64 = rest[..digits].parse().ok()?;
        rest = rest[digits..].trim_start();
        let letters = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        let unit = rest[..letters].to_ascii_lowercase();
        // Largest first: days, hours, minutes, seconds.
        let (rank, per) = match unit.as_str() {
            "d" | "day" | "days" => (0, 1440.0),
            "h" | "hr" | "hrs" | "hour" | "hours" => (1, 60.0),
            "m" | "min" | "mins" | "minute" | "minutes" => (2, 1.0),
            "s" | "sec" | "secs" | "second" | "seconds" => (3, 1.0 / 60.0),
            _ => return None,
        };
        if last != usize::MAX && rank <= last {
            return None;
        }
        last = rank;
        minutes += number * per;
        parts += 1;
        rest = rest[letters..]
            .trim_start()
            .trim_start_matches(',')
            .trim_start();
    }
    (parts > 0).then_some((sign * minutes, parts))
}

/// TRUE as spreadsheets write it in English, Spanish, Catalan, French,
/// German and Italian.
pub(crate) const TRUE_WORDS: [&str; 6] = ["true", "verdadero", "verdader", "vrai", "wahr", "vero"];
/// FALSE, as [`TRUE_WORDS`].
pub(crate) const FALSE_WORDS: [&str; 5] = ["false", "falso", "fals", "faux", "falsch"];
/// How a column of true and false is read.
pub(crate) const BOOL_NOTE: &str = "true/false as 1/0";

fn parse_bool(s: &str) -> Option<f64> {
    let s = s.trim();
    // A spreadsheet's TRUE and FALSE, also as Spanish, Catalan, French,
    // German and Italian spreadsheets write them.
    if TRUE_WORDS.iter().any(|t| s.eq_ignore_ascii_case(t)) {
        Some(1.0)
    } else if FALSE_WORDS.iter().any(|f| s.eq_ignore_ascii_case(f)) {
        Some(0.0)
    } else {
        None
    }
}

/// A number followed by a unit, such as `24.1 km` or `120km/h`.
/// Currency signs that can be written next to a number.
pub(crate) const CURRENCIES: &str = "€$£¥₹₩₽₺₴₦₱₫฿₪";

fn number_and_unit(s: &str, comma_decimal: bool) -> Option<(f64, u32, std::borrow::Cow<'_, str>)> {
    let s = s.trim();
    // A currency code before the amount, as banks and shops write it:
    // `CHF 12.50` is 12.50 in CHF.
    const CODES: [&str; 26] = [
        "USD", "EUR", "GBP", "CHF", "JPY", "CNY", "INR", "CAD", "AUD", "NZD", "SEK", "NOK", "DKK",
        "PLN", "CZK", "HUF", "RUB", "BRL", "MXN", "ZAR", "KRW", "TRY", "HKD", "SGD", "ILS", "AED",
    ];
    if s.len() > 3 && s.is_char_boundary(3) && CODES.contains(&&s[..3]) {
        let amount = s[3..].trim_start();
        if amount.len() < s.len() - 3
            && amount.starts_with(|c: char| c.is_ascii_digit() || c == '-')
        {
            let (value, decimals) = parse_number_with(amount, comma_decimal)?;
            return Some((value, decimals, s[..3].into()));
        }
    }
    let bytes = s.as_bytes();
    let mut end = s.len();
    for (i, c) in s.char_indices() {
        let exponent = matches!(c, 'e' | 'E')
            && i > 0
            && bytes[i - 1].is_ascii_digit()
            && s[i + 1..]
                .trim_start_matches(['+', '-'])
                .starts_with(|d: char| d.is_ascii_digit());
        // A currency after the number starts the unit: `28.49 €/kg`. One
        // before it is kept with the number, and put back into the unit
        // below: `$12/h`.
        let currency = i > 0 && CURRENCIES.contains(c);
        if (c.is_alphabetic() || "°µ/".contains(c) || currency) && !exponent {
            end = i;
            break;
        }
    }
    let (number, unit) = (s[..end].trim(), s[end..].trim());
    let prefix = number.chars().next().filter(|c| CURRENCIES.contains(*c));
    let unit: std::borrow::Cow<str> = match prefix {
        Some(c) if unit.starts_with('/') => format!("{c}{unit}").into(),
        _ => unit.into(),
    };
    if unit.is_empty() || number.is_empty() || unit.len() > 12 || unit.contains(char::is_whitespace)
    {
        return None;
    }
    let (value, decimals) = parse_number_with(number, comma_decimal)?;
    Some((value, decimals, unit))
}

/// A time, a date or both.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stamp {
    /// Days since 1970-01-01, when there is a date.
    days: Option<i64>,
    /// Minutes since midnight (or the minutes of a duration), when there is
    /// a time.
    minutes: Option<f64>,
}

/// How a column of dates is read.
pub(crate) const DATES_NOTE: &str = "dates as days since 1970-01-01";
/// How a column of times (or durations) without dates is read.
pub(crate) const TIMES_NOTE: &str = "times as minutes";
/// How a column of `5:28`, minutes and seconds (a pace in min/km, a lap),
/// is read.
pub(crate) const MIN_SEC_NOTE: &str = "minutes and seconds as minutes";

/// Whether a header says its `M:SS` cells are minutes and seconds, not hours
/// and minutes: `Pace (min/km)`, `pace`, `Lap [min]`.
pub(crate) fn minutes_header(header: &str) -> bool {
    let h = header.to_lowercase();
    h.contains("pace")
        || ["(min", "[min", "min/", "mm:ss", "m:ss", "min:s"]
            .iter()
            .any(|m| h.contains(m))
}

/// A column of minutes and seconds (`5:28`, `5'28"`) under a header that
/// says so ([`minutes_header`]), as minutes.
pub(crate) fn read_minutes_seconds(cells: &[&str]) -> Option<Reading> {
    let values: Vec<Option<f64>> = cells
        .iter()
        .map(|s| {
            if is_missing(s) {
                Some(None)
            } else {
                minutes_seconds(s).map(Some)
            }
        })
        .collect::<Option<_>>()?;
    values.iter().any(Option::is_some).then(|| Reading {
        values,
        // Whole seconds are 1/60 of a minute: a tenth of a minute is the
        // closest tolerance in decimals.
        decimals: Some(1),
        unit_text: None,
        note: MIN_SEC_NOTE.to_string(),
        timestamp: false,
    })
}

/// `M:SS`, `MM:SS` or `M'SS"`, minutes and seconds, as minutes (`5:28` is
/// 5.47).
pub(crate) fn minutes_seconds(cell: &str) -> Option<f64> {
    let t = cell.trim();
    let (sign, t) = match t.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, t),
    };
    // `5'28"`, `5'28''` or `5′28″`, as sports watches write a pace.
    let primed;
    let t = if t.contains(['\'', '′']) {
        primed = t
            .trim_end_matches(['"', '″'])
            .trim_end_matches("''")
            .replacen(['\'', '′'], ":", 1);
        primed.as_str()
    } else {
        t
    };
    let (m, sec) = t.split_once(':')?;
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(m) || m.len() > 3 || !digits(sec) || sec.len() != 2 {
        return None;
    }
    let seconds: f64 = sec.parse().ok()?;
    if seconds >= 60.0 {
        return None;
    }
    Some(sign * (m.parse::<f64>().ok()? + seconds / 60.0))
}

/// `value` of a column read as `read_as`, written as the file writes it:
/// `14:15` for times read as minutes, `2024-03-01` (with the time, when
/// there is one) for dates read as days or minutes since 1970. `None` for
/// other columns.
pub fn written_as_read(value: f64, read_as: &str) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let clock = |minutes: i64| format!("{:02}:{:02}", minutes / 60, minutes % 60);
    if read_as == TIMES_NOTE && (value - value.round()).abs() > 1e-9 {
        // Seconds, to the millisecond: 2.786 minutes is 00:02:47.12.
        let ms = (value.abs() * 60_000.0).round() as i64;
        let seconds = format!("{:06.3}", (ms % 60_000) as f64 / 1000.0);
        let seconds = seconds.trim_end_matches('0').trim_end_matches('.');
        let sign = if value < 0.0 { "-" } else { "" };
        return Some(format!("{sign}{}:{seconds}", clock(ms / 60_000)));
    }
    let date = |days: i64| {
        // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}")
    };
    if read_as == MIN_SEC_NOTE {
        let s = (value.abs() * 60.0).round() as i64;
        let sign = if value < 0.0 { "-" } else { "" };
        return Some(format!("{sign}{}:{:02}", s / 60, s % 60));
    }
    let v = value.round() as i64;
    match read_as {
        TIMES_NOTE => Some(format!(
            "{}{}",
            if v < 0 { "-" } else { "" },
            clock(v.abs())
        )),
        DATES_NOTE => Some(date(v)),
        DATE_TIMES_NOTE => {
            let (days, minutes) = (v.div_euclid(1440), v.rem_euclid(1440));
            Some(if minutes == 0 {
                date(days)
            } else {
                format!("{} {}", date(days), clock(minutes))
            })
        }
        _ => None,
    }
}

/// How a column of dates with times is read.
pub(crate) const DATE_TIMES_NOTE: &str = "dates and times as minutes since 1970-01-01";

fn stamp_column(stamps: &[Option<Stamp>]) -> Option<Reading> {
    let all: Vec<Stamp> = stamps.iter().flatten().copied().collect();
    let dated = all.iter().filter(|s| s.days.is_some()).count();
    // Dates in some rows and bare times in others cannot be compared. A few
    // bare times among dates (`11:34` for today's row above a column of
    // dates, in a stock export) are left out as cells of another kind.
    let mixed = dated != 0 && dated != all.len();
    if mixed && dated * 10 < all.len() * 9 {
        return None;
    }
    let kept: Vec<Option<Stamp>>;
    let stamps = if mixed {
        kept = stamps
            .iter()
            .map(|s| s.filter(|s| s.days.is_some()))
            .collect();
        &kept[..]
    } else {
        stamps
    };
    let present: Vec<Stamp> = stamps.iter().flatten().copied().collect();
    let with_date = present.iter().filter(|s| s.days.is_some()).count();
    // Dates that all fall at midnight (`2024-01-05 00:00:00`, as Parquet
    // and databases store a date) are dates.
    let midnight =
        with_date == present.len() && present.iter().all(|s| s.minutes.is_none_or(|m| m == 0.0));
    let with_time = if midnight {
        0
    } else {
        present.iter().filter(|s| s.minutes.is_some()).count()
    };
    let (values, note): (Vec<Option<f64>>, &str) = if with_time == 0 {
        let values = stamps
            .iter()
            .map(|s| s.and_then(|s| s.days).map(|d| d as f64))
            .collect();
        (values, DATES_NOTE)
    } else if with_date == 0 {
        let values = stamps.iter().map(|s| s.and_then(|s| s.minutes)).collect();
        (values, TIMES_NOTE)
    } else {
        let values = stamps
            .iter()
            .map(|s| s.map(|s| s.days.unwrap_or(0) as f64 * 1440.0 + s.minutes.unwrap_or(0.0)))
            .collect();
        (values, DATE_TIMES_NOTE)
    };
    // Whole minutes, seconds, or finer.
    let decimals = if values.iter().flatten().all(|v| v.fract() == 0.0) {
        0
    } else if values
        .iter()
        .flatten()
        .all(|v| ((v * 60.0) - (v * 60.0).round()).abs() < 1e-6)
    {
        2
    } else if values
        .iter()
        .flatten()
        .all(|v| ((v * 60_000.0) - (v * 60_000.0).round()).abs() < 1e-6)
    {
        // Milliseconds: a thousandth of a second is 0.0000167 minutes.
        5
    } else {
        6
    };
    Some(Reading {
        values,
        decimals: Some(decimals),
        unit_text: None,
        note: note.into(),
        timestamp: true,
    })
}

/// Parses `08:15`, `1:24:00`, `2026-10-15`, `15/10/2026`,
/// `2026-10-15T14:24:47.000Z`, `Oct 15, 2026 @ 14:24:47.000` and the like.
fn parse_stamp(s: &str, day_first: bool) -> Option<Stamp> {
    let s = s.trim();
    // Kibana writes `Oct 15, 2026 @ 14:24:47.000`.
    let s = s.replacen(" @ ", " ", 1);
    let (s, pm) = strip_meridiem(&s);
    // `8:15 PM`: hours 1 to 12, then 12 AM is midnight and 12 PM noon.
    let hours24 = |minutes: f64| match pm {
        None => Some(minutes),
        Some(pm) => {
            let hours = (minutes / 60.0).floor();
            if !(1.0..=12.0).contains(&hours) {
                return None;
            }
            Some(minutes - 60.0 * (hours - hours % 12.0) + if pm { 720.0 } else { 0.0 })
        }
    };
    if let Some(minutes) = parse_clock(s) {
        return Some(Stamp {
            days: None,
            minutes: Some(hours24(minutes)?),
        });
    }
    if pm.is_some() && !s.contains(':') {
        return None;
    }
    // Split the date from the time at a `T` or the last space.
    let (date, time) = match s.find('T').filter(|&i| i >= 8) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => match s.rfind(' ') {
            Some(i) if s[i + 1..].contains(':') => (&s[..i], Some(&s[i + 1..])),
            _ => (s, None),
        },
    };
    let days = parse_date(date.trim(), day_first)?;
    let minutes = match time {
        None => None,
        Some(t) => {
            let (clock, offset) = split_offset(t.trim())?;
            Some(hours24(parse_clock(clock)?)? - offset)
        }
    };
    Some(Stamp {
        days: Some(days),
        minutes,
    })
}

/// A time zone at the end of a time (`Z`, `+02:00`, `-0500`), as minutes.
fn split_offset(t: &str) -> Option<(&str, f64)> {
    if let Some(clock) = t.strip_suffix(['Z', 'z']) {
        return Some((clock, 0.0));
    }
    if let Some(i) = t.rfind(['+', '-']) {
        let zone = t[i + 1..].replace(':', "");
        if zone.len() == 4 && zone.bytes().all(|b| b.is_ascii_digit()) {
            let hours: f64 = zone[..2].parse().ok()?;
            let minutes: f64 = zone[2..].parse().ok()?;
            let sign = if t.as_bytes()[i] == b'-' { -1.0 } else { 1.0 };
            return Some((&t[..i], sign * (hours * 60.0 + minutes)));
        }
    }
    Some((t, 0.0))
}

/// `s` without an `AM` or `PM` at its end (`8:15 pm`, `8:15PM`, `8:15 p.m.`),
/// and whether it was `PM`; `None` when there was neither.
fn strip_meridiem(s: &str) -> (&str, Option<bool>) {
    let lower = s.to_ascii_lowercase();
    for (suffix, pm) in [("a.m.", false), ("p.m.", true), ("am", false), ("pm", true)] {
        if lower.ends_with(suffix) {
            let rest = s[..s.len() - suffix.len()].trim_end();
            if rest.ends_with(|c: char| c.is_ascii_digit()) {
                return (rest, Some(pm));
            }
        }
    }
    (s, None)
}

/// `44°55'35"N`, `3° 41′ 2.5″ W`, `-44°55.6'` or `44.5°`: degrees, with
/// south and west negative. Minutes and seconds are below 60.
fn parse_dms(s: &str) -> Option<f64> {
    let s = s.trim();
    let (s, hemisphere) = match s.chars().last()? {
        c @ ('N' | 'S' | 'E' | 'W' | 'n' | 's' | 'e' | 'w') => {
            (s[..s.len() - 1].trim_end(), Some(c.to_ascii_uppercase()))
        }
        _ => (s, None),
    };
    let (s, hemisphere) = match (hemisphere, s.chars().next()?) {
        (None, c @ ('N' | 'S' | 'E' | 'W')) => (s[1..].trim_start(), Some(c)),
        (h, _) => (s, h),
    };
    let (sign, s) = match s.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, s),
    };
    let number = |t: &str| -> Option<f64> {
        let t = t.trim();
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
            .then(|| t.parse().ok())
            .flatten()
    };
    let (degrees, rest) = s.split_once('°')?;
    let degrees = number(degrees)?;
    let mut value = degrees;
    let rest = rest.trim();
    if !rest.is_empty() {
        let (minutes, rest) = rest.split_once(['\'', '′'])?;
        let minutes = number(minutes).filter(|m| *m < 60.0)?;
        value += minutes / 60.0;
        let rest = rest.trim();
        if !rest.is_empty() {
            let seconds = rest
                .strip_suffix('"')
                .or_else(|| rest.strip_suffix('″'))
                .or_else(|| rest.strip_suffix("''"))?;
            value += number(seconds).filter(|s| *s < 60.0)? / 3600.0;
        }
    }
    let negative = matches!(hemisphere, Some('S' | 'W'));
    Some(sign * if negative { -value } else { value })
}

/// `8 1/4`, `3/8`, `-1 1/2` or a whole number: its value. The fraction is
/// proper (`3/8`, not `9/8` next to a whole number) and its denominator
/// at most 64.
fn parse_mixed(s: &str) -> Option<f64> {
    let s = s.trim();
    let (sign, s) = match s.strip_prefix(['-', '\u{2212}']) {
        Some(rest) => (-1.0, rest.trim_start()),
        None => (1.0, s),
    };
    let digits = |t: &str| !t.is_empty() && t.len() <= 6 && t.bytes().all(|b| b.is_ascii_digit());
    let fraction = |t: &str| -> Option<(f64, f64)> {
        let (n, d) = t.split_once('/')?;
        if !digits(n) || !digits(d) {
            return None;
        }
        let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
        (2.0..=64.0).contains(&d).then_some((n, d))
    };
    let value = match s.split_once(' ') {
        Some((whole, rest)) => {
            let (n, d) = fraction(rest.trim())?;
            if !digits(whole) || n >= d {
                return None;
            }
            whole.parse::<f64>().ok()? + n / d
        }
        // Proper only (`3/8`), so that days and months (`25/12`) and
        // scores (`17/20` stays a ratio) are not read as fractions.
        None if s.contains('/') => {
            let (n, d) = fraction(s)?;
            if n >= d || ![2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 3.0].contains(&d) {
                return None;
            }
            n / d
        }
        None if digits(s) => s.parse().ok()?,
        None => return None,
    };
    Some(sign * value)
}

/// `12.34 ± 0.01` (or `+/-`, `+-`, in brackets or not): the value and its
/// decimals.
fn parse_plus_minus(s: &str) -> Option<(f64, usize)> {
    let s = s.trim();
    let (value, rest) = ["±", "+/-", "+-"]
        .iter()
        .find_map(|sep| s.split_once(sep))?;
    let value = value.trim().trim_end_matches('(').trim_end();
    let error = rest.trim().trim_end_matches(')').trim();
    let plain = |t: &str| {
        let t = t.strip_prefix('-').unwrap_or(t);
        !t.is_empty()
            && t.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && t.bytes().filter(|&b| b == b'.').count() <= 1
    };
    if !plain(value) || !plain(error) {
        return None;
    }
    let decimals = value.split_once('.').map_or(0, |(_, f)| f.len());
    Some((value.parse().ok()?, decimals))
}

/// `H:MM`, `HH:MM:SS` or `HH:MM:SS.fff`, as minutes. Hours may go past 23
/// (durations); a leading `-` is a negative duration.
fn parse_clock(s: &str) -> Option<f64> {
    let (sign, s) = match s.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, s),
    };
    // `8h30`, `14h05`, as French, Catalan and Spanish write a time.
    if let Some((h, m)) = s.split_once(['h', 'H']) {
        let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
        if (1..=2).contains(&h.len()) && m.len() == 2 && digits(h) && digits(m) {
            let (h, m): (f64, f64) = (h.parse().ok()?, m.parse().ok()?);
            return (m < 60.0).then_some(sign * (60.0 * h + m));
        }
    }
    let parts: Vec<&str> = s.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    // `1:24.857`, a lap or race time: minutes, then seconds with a fraction
    // (a time of day never has a fraction of a minute).
    if let [m, sec] = parts[..] {
        if let Some((whole, frac)) = sec.split_once('.') {
            if !digits(m) || m.len() > 3 || !digits(whole) || whole.len() != 2 || !digits(frac) {
                return None;
            }
            let seconds: f64 = sec.parse().ok()?;
            if seconds >= 60.0 {
                return None;
            }
            let minutes: f64 = m.parse().ok()?;
            return Some(sign * (minutes + seconds / 60.0));
        }
    }
    let (h, m) = (parts[0], parts[1]);
    if !digits(h) || h.len() > 3 || !digits(m) || m.len() != 2 {
        return None;
    }
    let minutes: f64 = m.parse().ok()?;
    if minutes >= 60.0 {
        return None;
    }
    let seconds = match parts.get(2) {
        None => 0.0,
        Some(sec) => {
            let (whole, frac) = sec.split_once(['.', ',']).unwrap_or((sec, ""));
            if !digits(whole) || whole.len() != 2 || !(frac.is_empty() || digits(frac)) {
                return None;
            }
            let value: f64 = format!("{whole}.{frac}0").parse().ok()?;
            if value >= 61.0 {
                return None;
            }
            value
        }
    };
    let hours: f64 = h.parse().ok()?;
    Some(sign * (hours * 60.0 + minutes + seconds / 60.0))
}

/// Whether every cell is a season written as two years, the second one
/// shortened (`2011-12`, `1999/00`): not a month.
fn seasons(cells: &[&str]) -> bool {
    let mut any = false;
    for s in cells.iter().filter(|s| !is_missing(s)) {
        let Some((a, b)) = s.trim().split_once(['-', '/']) else {
            return false;
        };
        let (Ok(y), Ok(next)) = (a.parse::<u32>(), b.parse::<u32>()) else {
            return false;
        };
        if a.len() != 4 || b.len() != 2 || next != (y + 1) % 100 {
            return false;
        }
        any = true;
    }
    any
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

/// Months in Spanish, Catalan, French, German, Italian and Portuguese, as
/// names and their usual short forms, lowercase: whole words only, so that
/// a text such as `General 2026` is no date.
const OTHER_MONTHS: [&[&str]; 12] = [
    &[
        "enero", "ene", "gener", "gen", "janvier", "janv", "januar", "jän", "jänner", "gennaio",
        "janeiro",
    ],
    &[
        "febrero",
        "febrer",
        "febr",
        "février",
        "fevrier",
        "févr",
        "fevr",
        "februar",
        "febbraio",
        "fevereiro",
        "fev",
    ],
    &[
        "marzo", "març", "mars", "märz", "maerz", "mrz", "mär", "março",
    ],
    &["abril", "abr", "avril", "avr", "aprile"],
    &["mayo", "maig", "mai", "maggio", "mag", "maio"],
    &["junio", "juny", "juin", "juni", "giugno", "giu", "junho"],
    &[
        "julio", "juliol", "juillet", "juil", "juli", "luglio", "lug", "julho",
    ],
    &["agosto", "ago", "agost", "août", "aout", "august"],
    &[
        "septiembre",
        "setiembre",
        "set",
        "setembre",
        "septembre",
        "settembre",
        "setembro",
    ],
    &[
        "octubre", "octobre", "oktober", "okt", "ottobre", "ott", "outubro", "out",
    ],
    &["noviembre", "novembre", "novembro"],
    &[
        "diciembre",
        "dic",
        "desembre",
        "des",
        "décembre",
        "decembre",
        "déc",
        "dezember",
        "dez",
        "dicembre",
        "dezembro",
    ],
];

/// `2026-10-15`, `2026/10/15`, `15/10/2026`, `15.10.2026` (or month first
/// when `day_first` is false), `Oct 15, 2026`, `15 Oct 2026`. Days since
/// 1970-01-01.
fn parse_date(s: &str, day_first: bool) -> Option<i64> {
    let number = |p: &str| -> Option<i64> {
        (!p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    let month_name = |p: &str| -> Option<i64> {
        let p = p.trim_end_matches('.').to_lowercase();
        if p.chars().count() < 3 {
            return None;
        }
        MONTHS
            .iter()
            .position(|m| p.starts_with(m))
            .map(|i| i as i64 + 1)
            .or_else(|| {
                OTHER_MONTHS
                    .iter()
                    .position(|names| names.contains(&p.as_str()))
                    .map(|i| i as i64 + 1)
            })
    };
    // `15 de març de 2026`, `März 2026`: the words `de` and `del` join the
    // parts in Spanish, Catalan and Portuguese.
    let parts: Vec<&str> = s
        .split(['-', '/', '.', ' ', ','])
        .filter(|p| !p.is_empty() && !["de", "del", "d'"].contains(&p.to_lowercase().as_str()))
        .collect();
    if parts.len() == 2 && !s.contains('.') {
        return parse_month(&parts, number, month_name);
    }
    if parts.len() != 3 {
        return None;
    }
    // A year at the end may be written with two digits (`11/07/25`,
    // `01-Mar-25`): 00 to 68 are 2000 to 2068, 69 to 99 are 1969 to 1999, as
    // spreadsheets and Python read them.
    // Only where it can't be a score or a version: `1/7/25`, `11.07.25`, or
    // with the month's name (`01-Mar-25`); not `10-2-13` or `2.1.15`.
    let named = month_name(parts[0]).is_some() || month_name(parts[1]).is_some();
    let two_digit_year_ok = parts[0].len() <= 2
        && parts[1].len() <= 3
        && (named
            || s.contains('/') && !s.contains(['-', '.'])
            || s.contains('.') && parts[0].len() == 2 && parts[1].len() == 2);
    let last_year = |p: &str| -> Option<i64> {
        let y = number(p)?;
        match p.len() {
            4 => Some(y),
            2 if two_digit_year_ok => Some(if y < 69 { 2000 + y } else { 1900 + y }),
            _ => None,
        }
    };
    let (y, m, d) = if let Some(m) = month_name(parts[0]) {
        (last_year(parts[2])?, m, number(parts[1])?)
    } else if let Some(m) = month_name(parts[1]) {
        (last_year(parts[2])?, m, number(parts[0])?)
    } else if parts[0].len() == 4 {
        (number(parts[0])?, number(parts[1])?, number(parts[2])?)
    } else if parts[2].len() == 4 || (parts[2].len() == 2 && parts[1].len() <= 2) {
        let (a, b) = (number(parts[0])?, number(parts[1])?);
        let y = last_year(parts[2])?;
        if day_first {
            (y, b, a)
        } else {
            (y, a, b)
        }
    } else {
        return None;
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1000..=9999).contains(&y) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

/// A month without a day (`2024-01`, `2024/01`, `01/2024`, `Jan 2024`,
/// `2024 Jan`): its first day, as days since 1970-01-01. Only years from
/// 1800 to 2200, so that codes such as `4532-05` stay codes.
fn parse_month(
    parts: &[&str],
    number: impl Fn(&str) -> Option<i64>,
    month_name: impl Fn(&str) -> Option<i64>,
) -> Option<i64> {
    let year = |p: &str| number(p).filter(|y| p.len() == 4 && (1800..=2200).contains(y));
    let month = |p: &str| number(p).filter(|m| p.len() <= 2 && (1..=12).contains(m));
    let (y, m) = if let (Some(y), Some(m)) = (year(parts[0]), month(parts[1])) {
        (y, m)
    } else if let (Some(m), Some(y)) = (month(parts[0]), year(parts[1])) {
        (y, m)
    } else if let (Some(m), Some(y)) = (month_name(parts[0]), year(parts[1])) {
        (y, m)
    } else {
        (year(parts[0])?, month_name(parts[1])?)
    };
    Some(days_from_civil(y, m, 1))
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    #[test]
    fn values_are_written_back_as_dates_and_times() {
        assert_eq!(written_as_read(855.0, TIMES_NOTE).as_deref(), Some("14:15"));
        assert_eq!(
            written_as_read(1530.0, TIMES_NOTE).as_deref(),
            Some("25:30")
        );
        assert_eq!(
            written_as_read(19_783.0, DATES_NOTE).as_deref(),
            Some("2024-03-01")
        );
        assert_eq!(
            written_as_read(19_783.0 * 1440.0 + 615.0, DATE_TIMES_NOTE).as_deref(),
            Some("2024-03-01 10:15")
        );
        assert_eq!(written_as_read(3.0, "numbers in km"), None);
        assert_eq!(
            written_as_read(2.0 + 47.12 / 60.0, TIMES_NOTE).as_deref(),
            Some("00:02:47.12")
        );
        assert_eq!(parse_clock("1:24.857"), Some(1.0 + 24.857 / 60.0));
        assert_eq!(parse_clock("1:24"), Some(84.0));
        assert_eq!(parse_clock("1:75.5"), None);
        assert_eq!(parse_plus_minus("12.34 ± 0.01"), Some((12.34, 2)));
        assert_eq!(parse_plus_minus("12.3+/-0.05"), Some((12.3, 1)));
        assert_eq!(parse_plus_minus("-4 (± 1)"), Some((-4.0, 0)));
        assert_eq!(parse_plus_minus("12.34"), None);
        assert_eq!(
            parse_dms("44°55'35\"N"),
            Some(44.0 + 55.0 / 60.0 + 35.0 / 3600.0)
        );
        assert_eq!(parse_dms("3° 30′ W"), Some(-3.5));
        assert_eq!(parse_dms("S 12°30'"), Some(-12.5));
        assert_eq!(parse_dms("44.5°"), Some(44.5));
        assert_eq!(parse_dms("44°75'"), None);
        let r = read(&["PT4M13S", "PT1H2M", "PT45S"]).unwrap();
        assert_eq!(r.note, "durations as minutes");
        assert_eq!(r.values[1], Some(62.0));
        assert_eq!(parse_mixed("8 1/4"), Some(8.25));
        assert_eq!(parse_mixed("3/8"), Some(0.375));
        assert_eq!(parse_mixed("12"), Some(12.0));
        assert_eq!(parse_mixed("-1 1/2"), Some(-1.5));
        assert_eq!(parse_mixed("1 9/8"), None);
        assert_eq!(parse_mixed("1/4/2024"), None);
        assert_eq!(parse_mixed("25/12"), None);
        assert_eq!(parse_mixed("17/20"), None);
        let r = read(&["8 1/4", "8", "32 1/2", "3/8"]).unwrap();
        assert_eq!(r.note, "fractions as decimals");
        assert_eq!(r.decimals, Some(3));
        assert_eq!(parse_plus_minus("a ± b"), None);
        let minutes = |s: &str| parse_stamp(s, false).and_then(|s| s.minutes);
        assert_eq!(minutes("8:15 AM"), Some(495.0));
        assert_eq!(minutes("8:15 pm"), Some(1215.0));
        assert_eq!(minutes("12:05 AM"), Some(5.0));
        assert_eq!(minutes("12:05 PM"), Some(725.0));
        assert_eq!(minutes("13:05 PM"), None);
        let day = |s: &str| parse_date(s, true);
        assert_eq!(day("01/03/24"), Some(19_783));
        assert_eq!(day("1/3/24"), Some(19_783));
        assert_eq!(day("01.03.24"), Some(19_783));
        assert_eq!(day("01-Mar-24"), Some(19_783));
        assert_eq!(day("01/03/70"), Some(59));
        assert_eq!(day("10-2-13"), None);
        assert_eq!(day("2.1.15"), None);
        let stamp = parse_stamp("03/01/2024 8:15 PM", false).unwrap();
        assert_eq!((stamp.days, stamp.minutes), (Some(19_783), Some(1215.0)));
    }

    use super::*;

    fn read(cells: &[&str]) -> Option<Reading> {
        read_column(cells, false)
    }

    #[test]
    fn missing_markers() {
        for s in ["", " - ", "NA", "n/a", "NULL", "NaN", "#N/A", "None"] {
            assert!(is_missing(s), "{s:?}");
        }
        // Other languages and spreadsheet errors.
        for s in [
            "s/d",
            "N/D",
            "n.d.",
            "#N/D",
            "#¡DIV/0!",
            "#REF!",
            "–",
            "k.A.",
        ] {
            assert!(is_missing(s), "{s:?}");
        }
        // A state or a code, not a marker.
        assert!(!is_missing("ND"));
        assert!(!is_missing("NV"));
        assert!(!is_missing("0"));
        assert!(!is_missing("-1"));
    }

    #[test]
    fn booleans() {
        let r = read(&["true", "false", "TRUE", "-"]).unwrap();
        assert_eq!(r.values, vec![Some(1.0), Some(0.0), Some(1.0), None]);
        // In other languages, whichever comes first.
        let r = read(&["FALSO", "VERDADERO", "FALSO"]).unwrap();
        assert_eq!(r.values, vec![Some(0.0), Some(1.0), Some(0.0)]);
        let r = read(&["WAHR", "FALSCH"]).unwrap();
        assert_eq!(r.values, vec![Some(1.0), Some(0.0)]);
    }

    #[test]
    fn times_and_durations() {
        let r = read(&["08:15", "23:59", "0:05"]).unwrap();
        assert_eq!(r.values, vec![Some(495.0), Some(1439.0), Some(5.0)]);
        assert_eq!(r.decimals, Some(0));
        let r = read(&["1:24:00", "0:19:30", "-0:02:00"]).unwrap();
        assert_eq!(r.values, vec![Some(84.0), Some(19.5), Some(-2.0)]);
        assert_eq!(r.decimals, Some(2));
        // As French and Catalan write a time.
        let r = read(&["8h30", "14h05", "7H45"]).unwrap();
        assert_eq!(r.values, vec![Some(510.0), Some(845.0), Some(465.0)]);
        assert_eq!(r.note, TIMES_NOTE);
        assert!(read(&["8h75", "9h99"]).is_none_or(|r| r.note != TIMES_NOTE));
    }

    #[test]
    fn dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        let r = read(&["2026-10-15", "2026-10-16"]).unwrap();
        assert_eq!(r.values, vec![Some(20_741.0), Some(20_742.0)]);
        // Day first, unless a cell shows the month comes first.
        let r = read(&["01/02/2026", "03/02/2026"]).unwrap();
        assert_eq!(r.values[0], Some(days_from_civil(2026, 2, 1) as f64));
        let r = read(&["01/02/2026", "01/13/2026"]).unwrap();
        assert_eq!(r.values[0], Some(days_from_civil(2026, 1, 2) as f64));
    }

    #[test]
    fn seasons_are_not_months() {
        // Two years, the second shortened: seasons, not December 2011.
        assert!(read(&["2010-11", "2011-12", "2012-13"]).is_none_or(|r| !r.timestamp));
        assert!(read(&["2011-12", "2011-11"]).is_some_and(|r| r.timestamp));
    }

    #[test]
    fn durations_in_parts() {
        let r = read(&["1h 25m", "2h", "45m", "1 h 5 min", "NA"]).unwrap();
        assert_eq!(
            r.values,
            vec![Some(85.0), Some(120.0), Some(45.0), Some(65.0), None]
        );
        assert_eq!(r.note, "durations as minutes");
        assert_eq!(parse_duration("3d 4h"), Some((4560.0, 2)));
        assert_eq!(parse_duration("2h30m30s"), Some((150.5, 3)));
        assert_eq!(parse_duration("25m 1h"), None);
        // One part only in every cell: metres, minutes or hours as a unit.
        assert_eq!(read(&["45m", "12m"]).unwrap().note, "numbers in m");
    }

    #[test]
    fn months_without_a_day() {
        let first = |y, m| Some(days_from_civil(y, m, 1) as f64);
        let r = read(&["2024-01", "2024-02", "2024-12"]).unwrap();
        assert_eq!(
            r.values,
            vec![first(2024, 1), first(2024, 2), first(2024, 12)]
        );
        assert_eq!(r.note, DATES_NOTE);
        let r = read(&["01/2024", "Feb 2024", "2024 Mar"]).unwrap();
        assert_eq!(
            r.values,
            vec![first(2024, 1), first(2024, 2), first(2024, 3)]
        );
        // Months in other languages, as names or short forms.
        let r = read(&[
            "gener 2026",
            "Març 2026",
            "des 2026",
            "März 2026",
            "août 2026",
        ])
        .unwrap();
        assert_eq!(
            r.values,
            vec![
                first(2026, 1),
                first(2026, 3),
                first(2026, 12),
                first(2026, 3),
                first(2026, 8)
            ]
        );
        let r = read(&[
            "15 de març de 2026",
            "2 d'abril de 2026",
            "1 de agosto de 2026",
        ]);
        assert!(r.is_none_or(|r| r.values[0] == Some(days_from_civil(2026, 3, 15) as f64)));
        assert_eq!(
            read(&["15 de març de 2026", "1 de agosto de 2026"])
                .unwrap()
                .values,
            vec![
                Some(days_from_civil(2026, 3, 15) as f64),
                Some(days_from_civil(2026, 8, 1) as f64)
            ]
        );
        // A word that starts like a month is no month.
        assert!(read(&["General 2026", "Setup 2025"]).is_none_or(|r| !r.timestamp));
        // Codes and numbers stay what they are.
        assert!(read(&["4532-05", "4533-06"]).is_none_or(|r| !r.timestamp));
        assert!(read(&["2024.5", "2025.5"]).is_none_or(|r| !r.timestamp));
        assert!(read(&["2024-13", "2024-14"]).is_none_or(|r| !r.timestamp));
    }

    #[test]
    fn dates_at_midnight_are_dates() {
        // Parquet and databases store a date as a time at midnight (#514).
        let r = read(&[
            "2024-01-05 00:00:00",
            "2024-02-05T00:00:00",
            "2024-03-01 00:00",
        ])
        .unwrap();
        assert_eq!(r.note, "dates as days since 1970-01-01");
        assert_eq!(r.values[0], Some(days_from_civil(2024, 1, 5) as f64));
        let r = read(&["2024-01-05 00:00", "2024-01-05 08:30"]).unwrap();
        assert_eq!(r.note, "dates and times as minutes since 1970-01-01");
    }

    #[test]
    fn a_bare_time_among_dates_is_left_out() {
        // A stock export's first row is today's, with the time of the last
        // trade instead of a date.
        let mut cells = vec!["11:34"];
        let days: Vec<String> = (1..=12).map(|d| format!("2018/10/{d:02}")).collect();
        cells.extend(days.iter().map(String::as_str));
        let r = read(&cells).unwrap();
        assert_eq!(r.values[0], None);
        assert_eq!(r.values[1], Some(days_from_civil(2018, 10, 1) as f64));
        assert_eq!(r.note, "dates as days since 1970-01-01");
        // Half and half can't be compared.
        assert!(read(&["11:34", "12:00", "2018/10/01", "2018/10/02"]).is_none());
    }

    #[test]
    fn dates_with_times() {
        let day = days_from_civil(2026, 10, 15) as f64 * 1440.0;
        let r = read(&[
            "Oct 15, 2026 @ 14:24:47.000",
            "2026-10-15T14:24:00Z",
            "2026-10-15 16:24:00+02:00",
            "15/10/2026 14:25",
        ])
        .unwrap();
        let at = |m: f64| Some(day + m);
        assert_eq!(
            r.values,
            vec![at(864.0 + 47.0 / 60.0), at(864.0), at(864.0), at(865.0)]
        );
        assert_eq!(r.note, "dates and times as minutes since 1970-01-01");
        assert!(r.timestamp);
    }

    #[test]
    fn numbers_with_units() {
        let r = read(&["24.1 km", "140 km", "NA", "3.5km"]).unwrap();
        assert_eq!(r.values, vec![Some(24.1), Some(140.0), None, Some(3.5)]);
        assert_eq!(r.unit_text.as_deref(), Some("km"));
        assert_eq!(r.decimals, Some(1));
        let r = read(&["1.2e3 m/s", "5 m/s"]).unwrap();
        assert_eq!(r.values[0], Some(1200.0));
        // Different units, or words, are not a numeric column.
        assert_eq!(read(&["5 km", "3 m"]), None);
        assert_eq!(read(&["Barcelona", "Vic"]), None);
        assert_eq!(read(&["R2 Sud", "R1"]), None);
    }

    #[test]
    fn feet_and_inches() {
        let r = read(&["5' 10\"", "6'", "5'2", "4ft 11in", "5\u{2032}7\u{2033}"]).unwrap();
        assert_eq!(
            r.values,
            vec![Some(70.0), Some(72.0), Some(62.0), Some(59.0), Some(67.0)]
        );
        assert_eq!(r.unit_text.as_deref(), Some("in"));
        // Feet alone (no cell with inches) are not read this way.
        assert!(read(&["5'", "6'"]).is_none_or(|r| r.note != "feet and inches as inches"));
    }

    #[test]
    fn shortened_counts() {
        let r = read(&["1.2K", "3.4K", "12K", "2.5M", "800"]).unwrap();
        assert_eq!(
            r.values,
            vec![
                Some(1200.0),
                Some(3400.0),
                Some(12000.0),
                Some(2_500_000.0),
                Some(800.0)
            ]
        );
        // All in K: kelvins, a unit.
        assert_eq!(read(&["300K", "273K"]).unwrap().note, "numbers in K");
    }

    #[test]
    fn a_price_per_unit_keeps_its_currency() {
        let r = read(&["28.49 €/kg", "3.46 €/kg"]).unwrap();
        assert_eq!(r.values, vec![Some(28.49), Some(3.46)]);
        assert_eq!(r.note, "numbers in €/kg");
        let r = read(&["$12/h", "$9.50/h"]).unwrap();
        assert_eq!(r.values, vec![Some(12.0), Some(9.5)]);
        assert_eq!(r.note, "numbers in $/h");
        // A currency code before the amount (#532).
        let r = read(&["CHF 12.50", "CHF 1'200.00"]).unwrap();
        assert_eq!(r.values, vec![Some(12.5), Some(1200.0)]);
        assert_eq!(r.note, "numbers in CHF");
        assert_eq!(read(&["REF 12", "REF 13"]), None);
    }
}
