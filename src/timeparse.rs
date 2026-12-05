// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! Natural-language date parsing, following jrnl's `jrnl/time.py`.
//!
//! jrnl parses a date string in two stages: first `dateutil` (absolute
//! dates: ISO, numeric, month names), then `parsedatetime` with
//! `DOWParseStyle = -1` (relative and weekday expressions). Afterwards
//! jrnl applies its own rules: a bare date gets the configured default
//! time (or 23:59:59 for an inclusive end date), and a result more
//! than 4 weeks in the future without an explicit year is moved back
//! one year. jrnl's FAKE_YEAR handling discards dateutil's year-less
//! results, so a year-less month/day is parsedatetime's *next*
//! occurrence of that month/day, subject to the same heuristic.
//!
//! This module reimplements that behaviour for the expressions jrnl
//! documents (SPEC §4.2) plus the common parsedatetime forms. The
//! semantics were verified against jrnl v4.6's `time.parse` directly
//! (see the unit tests, recorded 2026-12-03, a Thursday). Notable
//! oracle-verified quirks:
//!
//! * A bare weekday is the most recent occurrence *strictly before*
//!   today: on a Thursday, "thursday" is 7 days ago, "friday" is
//!   6 days ago. "last <weekday>" is that weekday in the previous
//!   calendar week (weeks start on Monday), which differs from the
//!   bare form for some weekdays. "next <weekday>" is the next
//!   occurrence strictly after today.
//! * "last month" / "next month" / "last year" / "next year" mean the
//!   first of the neighbouring month/year, but "1 month ago" is a
//!   calendar shift of today's date.
//! * "last april" is April 1st of the most recent April; "next april"
//!   is April 1st of the next April after this month.
//! * A number above 31 next to a month name is a year ("jan 32" is
//!   2032-01-01), and "sept" is not accepted (only "sep").
//! * Hour/minute relative expressions ("2 hours ago") keep the
//!   current time of day; day-and-larger ones reset to the default
//!   time. "in 40 days" also resets, but "40 days from now" keeps the
//!   current time (with seconds dropped).

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Weekday};

/// Parses a date string the way jrnl's `time.parse` does.
///
/// * `now` is the reference instant (jrnl uses the current local time).
/// * `default_hour` / `default_minute` complete a bare date, unless
///   `inclusive` is set, in which case a bare date means 23:59:59 of
///   that day (jrnl's `-to` / `-until` behaviour).
///
/// Returns `None` when the string carries no recognisable date or
/// time, matching jrnl (which then treats the text as plain text).
pub fn parse_date(
    input: &str,
    now: NaiveDateTime,
    default_hour: u32,
    default_minute: u32,
    inclusive: bool,
) -> Option<NaiveDateTime> {
    let ctx = Ctx {
        now,
        default_hour,
        default_minute,
        inclusive,
    };
    let s = normalize(input);
    if s.is_empty() {
        return None;
    }
    // A bare integer is a year (jrnl tries this explicitly).
    if let Ok(year) = s.parse::<i32>() {
        let date = if inclusive {
            NaiveDate::from_ymd_opt(year, 12, 31)?
        } else {
            NaiveDate::from_ymd_opt(year, 1, 1)?
        };
        return Some(ctx.finish_date(date, true));
    }
    parse_expr(&s, &ctx)
}

struct Ctx {
    now: NaiveDateTime,
    default_hour: u32,
    default_minute: u32,
    inclusive: bool,
}

impl Ctx {
    /// Completes a bare date with the default time, or with
    /// 23:59:59 for an inclusive end date.
    fn finish_date(&self, date: NaiveDate, _year_present: bool) -> NaiveDateTime {
        if self.inclusive {
            date.and_time(NaiveTime::from_hms_opt(23, 59, 59).unwrap())
        } else {
            date.and_time(
                NaiveTime::from_hms_opt(self.default_hour, self.default_minute, 0).unwrap(),
            )
        }
    }

    /// jrnl's heuristic for absolute (dateutil-stage) results: a date
    /// more than 4 weeks in the future whose year was not written out
    /// is moved back one year.
    fn heuristic(&self, dt: NaiveDateTime, year_present: bool) -> NaiveDateTime {
        if !year_present && self.now - dt < Duration::days(-28) {
            dt.with_year(dt.year() - 1).unwrap_or(dt)
        } else {
            dt
        }
    }
}

fn normalize(input: &str) -> String {
    input
        .trim()
        .to_lowercase()
        .replace(',', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The outcome of recognising a date (and possibly a time).
struct Partial {
    date: NaiveDate,
    time: Option<NaiveTime>,
    year_present: bool,
    /// True when the value came from the absolute (dateutil-like)
    /// stage, so jrnl's 4-week heuristic applies.
    absolute: bool,
}

impl Ctx {
    fn finish(&self, p: Partial) -> NaiveDateTime {
        let dt = match p.time {
            Some(t) => p.date.and_time(t),
            None => self.finish_date(p.date, p.year_present),
        };
        if p.absolute {
            self.heuristic(dt, p.year_present)
        } else {
            dt
        }
    }
}

fn parse_expr(s: &str, ctx: &Ctx) -> Option<NaiveDateTime> {
    let today = ctx.now.date();

    if s == "now" {
        return Some(ctx.now);
    }

    // "<date> at <time>" — also covers a leading "at <time>".
    if let Some(idx) = s.find(" at ") {
        let (left, right) = (&s[..idx], &s[idx + 4..]);
        if let Some(time) = parse_time(right) {
            if left.is_empty() {
                return Some(today.and_time(time));
            }
            if let Some(mut p) = parse_date_part(left, ctx) {
                p.time = Some(time);
                return Some(ctx.finish(p));
            }
        }
    }
    if let Some(rest) = s.strip_prefix("at ") {
        if let Some(time) = parse_time(rest) {
            return Some(today.and_time(time));
        }
    }

    // Daypart suffixes: "<date> morning", "this morning", "tonight",
    // "last night".
    if s == "tonight" {
        return Some(today.and_time(time(21, 0, 0)?));
    }
    if s == "last night" {
        return Some((today - Duration::days(1)).and_time(time(21, 0, 0)?));
    }
    for (suffix, t) in [(" morning", time(6, 0, 0)?), (" night", time(21, 0, 0)?)] {
        if let Some(left) = s.strip_suffix(suffix) {
            if left == "this" {
                return Some(today.and_time(t));
            }
            if let Some(mut p) = parse_date_part(left, ctx) {
                p.time = Some(t);
                return Some(ctx.finish(p));
            }
        }
    }

    if let Some(p) = parse_date_part(s, ctx) {
        return Some(ctx.finish(p));
    }

    // Time only: today at that time.
    if let Some(t) = parse_time(s) {
        return Some(today.and_time(t));
    }
    None
}

/// Recognises the date part of an expression (no "at <time>" suffix):
/// keywords, relative expressions, weekdays, and absolute dates.
fn parse_date_part(s: &str, ctx: &Ctx) -> Option<Partial> {
    let today = ctx.now.date();
    let date_only = |date: NaiveDate| Partial {
        date,
        time: None,
        year_present: false,
        absolute: false,
    };

    match s {
        "today" => return Some(date_only(today)),
        "yesterday" => return Some(date_only(today - Duration::days(1))),
        "tomorrow" => return Some(date_only(today + Duration::days(1))),
        _ => {}
    }

    let tokens: Vec<&str> = s.split(' ').collect();

    // "last/next week|month|year"
    if tokens.len() == 2 && (tokens[0] == "last" || tokens[0] == "next") {
        let next = tokens[0] == "next";
        match tokens[1] {
            "week" => {
                let d = if next {
                    today + Duration::days(7)
                } else {
                    today - Duration::days(7)
                };
                return Some(date_only(d));
            }
            "month" => {
                let (y, m) = if next {
                    if today.month() == 12 {
                        (today.year() + 1, 1)
                    } else {
                        (today.year(), today.month() + 1)
                    }
                } else if today.month() == 1 {
                    (today.year() - 1, 12)
                } else {
                    (today.year(), today.month() - 1)
                };
                return Some(date_only(NaiveDate::from_ymd_opt(y, m, 1)?));
            }
            "year" => {
                let y = if next { today.year() + 1 } else { today.year() - 1 };
                return Some(date_only(NaiveDate::from_ymd_opt(y, 1, 1)?));
            }
            _ => {}
        }
        // "last/next <month>": the neighbouring occurrence of the
        // 1st of that month.
        if let Some(month) = month_number(tokens[1]) {
            let y = if next {
                if month > today.month() {
                    today.year()
                } else {
                    today.year() + 1
                }
            } else if month <= today.month() {
                today.year()
            } else {
                today.year() - 1
            };
            return Some(date_only(NaiveDate::from_ymd_opt(y, month, 1)?));
        }
        // "last/next <weekday>"
        if let Some(wd) = weekday_number(tokens[1]) {
            let date = if next {
                next_weekday(today, wd)
            } else {
                last_weekday(today, wd)
            };
            return Some(date_only(date));
        }
        return None;
    }

    // Relative shifts: "2 days ago", "a week ago", "in 3 days",
    // "3 days from now".
    if let Some(dt) = parse_relative_shift(&tokens, ctx) {
        // jrnl runs every parsedatetime result through its 4-week
        // heuristic, so a future shift landing more than 28 days
        // ahead is moved back one year ("in 40 days" from
        // 2026-12-05 is 2026-01-14 in jrnl v4.6, not 2027-01-14).
        let dt = ctx.heuristic(dt, false);
        return Some(Partial {
            date: dt.date(),
            time: Some(dt.time()),
            year_present: false,
            absolute: false,
        });
    }

    // Bare weekday: today-or-before, strictly in the past when it
    // falls on today (parsedatetime with DOWParseStyle = -1, as
    // verified against jrnl v4.6).
    if tokens.len() == 1 {
        if let Some(wd) = weekday_number(tokens[0]) {
            return Some(date_only(bare_weekday(today, wd)));
        }
    }

    parse_absolute(s, ctx)
}

/// "N units ago", "in N units", "N units from now" (units from
/// minutes to years). Returns a full datetime; the caller wraps it.
fn parse_relative_shift(tokens: &[&str], ctx: &Ctx) -> Option<NaiveDateTime> {
    let now = ctx.now;
    let (n, unit, direction): (i64, &str, i64) = match tokens {
        [n, unit, "ago"] => (parse_amount(n)?, unit, -1),
        ["a", unit, "ago"] | ["an", unit, "ago"] => (1, unit, -1),
        ["in", n, unit] => (parse_amount(n)?, unit, 1),
        ["in", "a", unit] | ["in", "an", unit] => (1, unit, 1),
        [n, unit, "from", "now"] => (parse_amount(n)?, unit, 1),
        _ => return None,
    };
    let from_now_form = tokens.last() == Some(&"now");
    match unit {
        "second" | "seconds" | "sec" | "secs" => {
            Some(now + Duration::seconds(n * direction))
        }
        "minute" | "minutes" | "min" | "mins" => {
            Some(now + Duration::minutes(n * direction))
        }
        "hour" | "hours" | "hr" | "hrs" => Some(now + Duration::hours(n * direction)),
        "day" | "days" => {
            let date = now.date() + Duration::days(n * direction);
            if from_now_form {
                // "40 days from now" keeps the current time (second 0).
                Some(date.and_time(NaiveTime::from_hms_opt(now.hour(), now.minute(), 0)?))
            } else {
                Some(ctx.finish_date(date, false))
            }
        }
        "week" | "weeks" => {
            let date = now.date() + Duration::days(7 * n * direction);
            if from_now_form {
                Some(date.and_time(NaiveTime::from_hms_opt(now.hour(), now.minute(), 0)?))
            } else {
                Some(ctx.finish_date(date, false))
            }
        }
        "month" | "months" => {
            let date = add_months(now.date(), (n * direction) as i32)?;
            Some(ctx.finish_date(date, false))
        }
        "year" | "years" => {
            let date = add_months(now.date(), (n * direction * 12) as i32)?;
            Some(ctx.finish_date(date, false))
        }
        _ => None,
    }
}

fn parse_amount(s: &str) -> Option<i64> {
    match s {
        "a" | "an" => Some(1),
        _ => s.parse::<i64>().ok().filter(|n| *n >= 0),
    }
}

fn add_months(date: NaiveDate, months: i32) -> Option<NaiveDate> {
    let total = (date.year() * 12 + (date.month() as i32 - 1)) + months;
    let year = total.div_euclid(12);
    let month = (total.rem_euclid(12) + 1) as u32;
    let day = date.day().min(days_in_month(year, month));
    NaiveDate::from_ymd_opt(year, month, day)
}

pub(crate) fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn time(h: u32, m: u32, s: u32) -> Option<NaiveTime> {
    NaiveTime::from_hms_opt(h, m, s)
}

/// Weekday number with Monday = 0 .. Sunday = 6.
fn weekday_number(token: &str) -> Option<u32> {
    Some(match token {
        "monday" | "mon" => 0,
        "tuesday" | "tue" | "tues" => 1,
        "wednesday" | "wed" => 2,
        "thursday" | "thu" | "thur" | "thurs" => 3,
        "friday" | "fri" => 4,
        "saturday" | "sat" => 5,
        "sunday" | "sun" => 6,
        _ => return None,
    })
}

fn today_num(today: NaiveDate) -> u32 {
    match today.weekday() {
        Weekday::Mon => 0,
        Weekday::Tue => 1,
        Weekday::Wed => 2,
        Weekday::Thu => 3,
        Weekday::Fri => 4,
        Weekday::Sat => 5,
        Weekday::Sun => 6,
    }
}

/// Bare weekday (DOWParseStyle = -1): the most recent occurrence,
/// where today itself does not count.
fn bare_weekday(today: NaiveDate, target: u32) -> NaiveDate {
    let mut delta = (today_num(today) + 7 - target) % 7;
    if delta == 0 {
        delta = 7;
    }
    today - Duration::days(delta as i64)
}

/// "next <weekday>": the next occurrence strictly after today.
fn next_weekday(today: NaiveDate, target: u32) -> NaiveDate {
    let mut delta = (target + 7 - today_num(today)) % 7;
    if delta == 0 {
        delta = 7;
    }
    today + Duration::days(delta as i64)
}

/// "last <weekday>": that weekday in the previous calendar week
/// (weeks start on Monday).
fn last_weekday(today: NaiveDate, target: u32) -> NaiveDate {
    let monday_this_week = today - Duration::days(today_num(today) as i64);
    monday_this_week - Duration::days(7) + Duration::days(target as i64)
}

fn month_number(token: &str) -> Option<u32> {
    Some(match token {
        "january" | "jan" => 1,
        "february" | "feb" => 2,
        "march" | "mar" => 3,
        "april" | "apr" => 4,
        "may" => 5,
        "june" | "jun" => 6,
        "july" | "jul" => 7,
        "august" | "aug" => 8,
        "september" | "sep" => 9,
        "october" | "oct" => 10,
        "november" | "nov" => 11,
        "december" | "dec" => 12,
        _ => return None,
    })
}

/// Absolute dates (jrnl's dateutil stage): ISO forms, numeric
/// slash/dash dates, and month-name dates. A trailing time of day
/// (with or without "at") is honoured.
fn parse_absolute(s: &str, ctx: &Ctx) -> Option<Partial> {
    let today = ctx.now.date();
    let tokens: Vec<&str> = s.split(' ').collect();

    // Single-token ISO/datetime forms, e.g. "2020-05-22T15:55-04:00".
    if tokens.len() == 1 {
        let t = tokens[0];
        if let Some((dpart, tpart)) = t.split_once('T').or_else(|| t.split_once('t')) {
            if let Some(date) = parse_iso_date(dpart) {
                // The UTC offset is dropped, as jrnl does (it reads
                // the wall time via timetuple()).
                let tclean = tpart.split(['+', '-']).next().unwrap_or(tpart);
                if let Some(tm) = parse_time(tclean) {
                    return Some(Partial {
                        date,
                        time: Some(tm),
                        year_present: true,
                        absolute: true,
                    });
                }
            }
        }
        if let Some(date) = parse_iso_date(t) {
            return Some(Partial {
                date,
                time: None,
                year_present: true,
                absolute: true,
            });
        }
        if let Some((date, yp)) = parse_numeric_date(t, today) {
            return Some(Partial {
                date,
                time: None,
                year_present: yp,
                absolute: true,
            });
        }
    }

    // "<date> <time>" without "at": first token(s) form the date, the
    // remainder must be a time.
    for split in 1..tokens.len() {
        let time_str = tokens[split..].join(" ");
        if let Some(tm) = parse_time(&time_str) {
            let date_str = tokens[..split].join(" ");
            if let Some(mut p) = parse_absolute_date_only(&date_str, ctx) {
                p.time = Some(tm);
                return Some(p);
            }
        }
    }

    parse_absolute_date_only(s, ctx)
}

fn parse_absolute_date_only(s: &str, ctx: &Ctx) -> Option<Partial> {
    let today = ctx.now.date();
    if let Some(date) = parse_iso_date(s) {
        return Some(Partial {
            date,
            time: None,
            year_present: true,
            absolute: true,
        });
    }
    if let Some((date, yp)) = parse_numeric_date(s, today) {
        return Some(Partial {
            date,
            time: None,
            year_present: yp,
            absolute: true,
        });
    }
    parse_month_name_date(s, today)
}

/// "2021-08-01" and "2021/08/01".
fn parse_iso_date(s: &str) -> Option<NaiveDate> {
    let parts: Vec<&str> = if s.contains('-') {
        s.split('-').collect()
    } else if s.contains('/') {
        s.split('/').collect()
    } else {
        return None;
    };
    if parts.len() != 3 || parts[0].len() != 4 {
        return None;
    }
    let y: i32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let d: u32 = parts[2].parse().ok()?;
    NaiveDate::from_ymd_opt(y, m, d)
}

/// The next occurrence (today included) of a month/day pair, as
/// parsedatetime constructs it: this year's date, moved to next
/// year when it has already passed. An invalid date this year
/// (e.g. Feb 29 in a non-leap year) does not parse at all.
fn next_occurrence(today: NaiveDate, month: u32, day: u32) -> Option<NaiveDate> {
    let d = NaiveDate::from_ymd_opt(today.year(), month, day)?;
    if d >= today {
        Some(d)
    } else {
        NaiveDate::from_ymd_opt(today.year() + 1, month, day)
    }
}

/// Numeric dates: "5/20/1998", "3/4/2020", "12/31", "03-04-2020",
/// and the dotted forms "3.5", "3.5.2020" (parsedatetime reads a
/// leading "-" away, so "-3.5" is the same date).
///
/// jrnl's pipeline explains the shape of this function: dateutil
/// only succeeds when a year is written (its year-less results are
/// discarded by jrnl's FAKE_YEAR handling), so year-less dates are
/// parsedatetime's: the *next* occurrence of the month/day, which
/// jrnl's 4-week heuristic may then pull back a year. Three-part
/// dates and two-part dates with a written year are dateutil's:
/// month-first, swapping to day-first when the month is
/// impossible. A two-part date whose second number exceeds 31 is
/// a month/year pair with day 1 ("3/55" is 2055-03-01), and one
/// whose first number exceeds 31 is a year/month pair ("55/3") —
/// except with dots, where "33.5" is a single float-like token to
/// dateutil and means 2033-01-01. Year-less two-part dates never
/// swap ("13/5" does not parse). Returns the date and whether a
/// year was written.
fn parse_numeric_date(s: &str, today: NaiveDate) -> Option<(NaiveDate, bool)> {
    // parsedatetime ignores leading dashes ("-3.5" is March 5).
    let s = s.trim_start_matches('-');
    let sep = if s.contains('/') {
        '/'
    } else if s.contains('-') {
        '-'
    } else if s.contains('.') {
        '.'
    } else {
        return None;
    };
    let parts: Vec<&str> = s.split(sep).collect();
    let nums: Option<Vec<i64>> = parts.iter().map(|p| p.parse::<i64>().ok()).collect();
    let nums = nums?;
    let (year, month, day, year_present) = match nums.as_slice() {
        [a, b, c] => {
            if *a > 31 || parts[0].len() == 4 {
                // Year-first (already handled for ISO, kept for safety).
                (*a as i32, *b as u32, *c as u32, true)
            } else {
                let (mut m, mut d) = (*a as u32, *b as u32);
                if m > 12 && d <= 12 {
                    std::mem::swap(&mut m, &mut d);
                }
                let y = adjust_year(*c);
                (y, m, d, true)
            }
        }
        [a, b] => {
            if *a > 31 || parts[0].len() == 4 {
                // Written year in front. With dots the second
                // number is the fraction of a float-like token and
                // is dropped ("33.5" is 2033-01-01); with slashes
                // it is the month ("55/3" is 2055-03-01).
                if sep == '.' {
                    (adjust_year(*a), 1, 1, true)
                } else {
                    (adjust_year(*a), *b as u32, 1, true)
                }
            } else if *b > 31 || parts[1].len() == 4 {
                // Written year behind: month/year with day 1
                // ("3/55" is 2055-03-01). Dotted two-part dates
                // never take this form ("3.55" does not parse).
                if sep == '.' {
                    return None;
                }
                (adjust_year(*b), *a as u32, 1, true)
            } else {
                // Year-less: strict month-first, next occurrence.
                let (m, d) = (*a as u32, *b as u32);
                if !(1..=12).contains(&m) {
                    return None;
                }
                return next_occurrence(today, m, d).map(|date| (date, false));
            }
        }
        _ => return None,
    };
    if month == 0 || month > 12 {
        return None;
    }
    NaiveDate::from_ymd_opt(year, month, day).map(|d| (d, year_present))
}

/// dateutil's two-digit year mapping.
fn adjust_year(y: i64) -> i32 {
    if y < 100 {
        if y <= 68 {
            (y + 2000) as i32
        } else {
            (y + 1900) as i32
        }
    } else {
        y as i32
    }
}

/// Month-name dates: "2 march 2012", "march 2 2012", "7 apr",
/// "jan 15", "march 2020", "march". A number above 31 is a year
/// ("jan 32" is 2032-01-01, a dateutil quirk verified in jrnl).
/// Without a written year the date is parsedatetime's next
/// occurrence of the month/day (jrnl's 4-week heuristic, applied
/// in `Ctx::finish`, may then pull it back a year).
fn parse_month_name_date(s: &str, today: NaiveDate) -> Option<Partial> {
    let tokens: Vec<&str> = s.split(' ').collect();
    let mut month: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut year: Option<i32> = None;
    for tok in &tokens {
        if let Some(m) = month_number(tok) {
            if month.is_some() {
                return None;
            }
            month = Some(m);
        } else if let Ok(n) = tok.parse::<i64>() {
            if n > 31 || tok.len() == 4 {
                if year.is_some() {
                    return None;
                }
                year = Some(adjust_year(n));
            } else if n >= 1 {
                if day.is_some() {
                    return None;
                }
                day = Some(n as u32);
            } else {
                return None;
            }
        } else {
            return None;
        }
    }
    let month = month?;
    let date = match year {
        Some(y) => NaiveDate::from_ymd_opt(y, month, day.unwrap_or(1))?,
        None => next_occurrence(today, month, day.unwrap_or(1))?,
    };
    Some(Partial {
        date,
        time: None,
        year_present: year.is_some(),
        absolute: true,
    })
}

/// Times of day: "6am", "6 pm", "6:30pm", "18:30", "18:30:15",
/// "noon", "midnight". "24:00" is midnight at the start of the day.
fn parse_time(s: &str) -> Option<NaiveTime> {
    let s = s.trim();
    match s {
        "noon" => return time(12, 0, 0),
        "midnight" => return time(0, 0, 0),
        _ => {}
    }
    // H:MM[:SS] 24-hour.
    if let Some(t) = parse_hms(s) {
        return Some(t);
    }
    // 12-hour with am/pm, attached or separated.
    let (num, pm) = if let Some(x) = s.strip_suffix("am") {
        (x.trim(), false)
    } else if let Some(x) = s.strip_suffix("pm") {
        (x.trim(), true)
    } else {
        return None;
    };
    if let Some(t) = parse_hms(num) {
        let h = t.hour();
        if h == 0 || h > 12 {
            return None;
        }
        let h24 = match (h, pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
        return NaiveTime::from_hms_opt(h24, t.minute(), t.second());
    }
    // Bare hour: "6am", "6 pm".
    if let Ok(h) = num.parse::<u32>() {
        if h == 0 || h > 12 {
            return None;
        }
        let h24 = match (h, pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
        return time(h24, 0, 0);
    }
    None
}

fn parse_hms(s: &str) -> Option<NaiveTime> {
    let parts: Vec<&str> = s.split(':').collect();
    match parts.as_slice() {
        [h, m] => {
            let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
            if h == 24 && m == 0 {
                return time(0, 0, 0);
            }
            NaiveTime::from_hms_opt(h, m, 0)
        }
        [h, m, sec] => {
            let (h, m, sec): (u32, u32, u32) = (h.parse().ok()?, m.parse().ok()?, sec.parse().ok()?);
            NaiveTime::from_hms_opt(h, m, sec)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Oracle: jrnl v4.6 time.parse(default_hour=9, default_minute=0),
    // recorded 2026-12-03 18:14 (a Thursday).
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 3)
            .unwrap()
            .and_hms_opt(18, 14, 17)
            .unwrap()
    }

    fn parse(s: &str) -> Option<NaiveDateTime> {
        parse_date(s, now(), 9, 0, false)
    }

    fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, s)
            .unwrap()
    }

    #[test]
    fn keywords_and_times() {
        assert_eq!(parse("now"), Some(now()));
        assert_eq!(parse("today"), Some(dt(2026, 12, 3, 9, 0, 0)));
        assert_eq!(parse("yesterday"), Some(dt(2026, 12, 2, 9, 0, 0)));
        assert_eq!(parse("tomorrow"), Some(dt(2026, 12, 4, 9, 0, 0)));
        assert_eq!(parse("at 6am"), Some(dt(2026, 12, 3, 6, 0, 0)));
        assert_eq!(parse("today at 3am"), Some(dt(2026, 12, 3, 3, 0, 0)));
        assert_eq!(parse("noon"), Some(dt(2026, 12, 3, 12, 0, 0)));
        assert_eq!(parse("midnight"), Some(dt(2026, 12, 3, 0, 0, 0)));
        assert_eq!(parse("6am"), Some(dt(2026, 12, 3, 6, 0, 0)));
        assert_eq!(parse("6 pm"), Some(dt(2026, 12, 3, 18, 0, 0)));
        assert_eq!(parse("18:30"), Some(dt(2026, 12, 3, 18, 30, 0)));
        assert_eq!(parse("6:30pm"), Some(dt(2026, 12, 3, 18, 30, 0)));
        assert_eq!(parse("24:00"), Some(dt(2026, 12, 3, 0, 0, 0)));
        assert_eq!(parse("tonight"), Some(dt(2026, 12, 3, 21, 0, 0)));
        assert_eq!(parse("last night"), Some(dt(2026, 12, 2, 21, 0, 0)));
        assert_eq!(parse("this morning"), Some(dt(2026, 12, 3, 6, 0, 0)));
    }

    #[test]
    fn weekdays() {
        // 2026-12-03 is a Thursday.
        assert_eq!(parse("thursday"), Some(dt(2026, 11, 26, 9, 0, 0)));
        assert_eq!(parse("friday"), Some(dt(2026, 11, 27, 9, 0, 0)));
        assert_eq!(parse("sunday"), Some(dt(2026, 11, 29, 9, 0, 0)));
        assert_eq!(parse("monday"), Some(dt(2026, 11, 30, 9, 0, 0)));
        assert_eq!(parse("Tuesday"), Some(dt(2026, 12, 1, 9, 0, 0)));
        assert_eq!(parse("saturday at 2am"), Some(dt(2026, 11, 28, 2, 0, 0)));
        assert_eq!(parse("sunday at noon"), Some(dt(2026, 11, 29, 12, 0, 0)));
        assert_eq!(parse("sunday morning"), Some(dt(2026, 11, 29, 6, 0, 0)));
        assert_eq!(parse("last monday"), Some(dt(2026, 11, 23, 9, 0, 0)));
        assert_eq!(parse("last thursday"), Some(dt(2026, 11, 26, 9, 0, 0)));
        assert_eq!(parse("last sunday"), Some(dt(2026, 11, 29, 9, 0, 0)));
        assert_eq!(parse("last friday"), Some(dt(2026, 11, 27, 9, 0, 0)));
        assert_eq!(parse("next friday"), Some(dt(2026, 12, 4, 9, 0, 0)));
        assert_eq!(parse("next monday"), Some(dt(2026, 12, 7, 9, 0, 0)));
        assert_eq!(parse("next tue"), Some(dt(2026, 12, 8, 9, 0, 0)));
        assert_eq!(parse("next thursday"), Some(dt(2026, 12, 10, 9, 0, 0)));
    }

    #[test]
    fn absolute_dates() {
        assert_eq!(parse("2 march 2012"), Some(dt(2012, 3, 2, 9, 0, 0)));
        assert_eq!(parse("7 apr"), Some(dt(2026, 4, 7, 9, 0, 0)));
        assert_eq!(parse("5/20/1998 at 23:42"), Some(dt(1998, 5, 20, 23, 42, 0)));
        assert_eq!(parse("2020-05-22T15:55-04:00"), Some(dt(2020, 5, 22, 15, 55, 0)));
        assert_eq!(parse("2021-08-01"), Some(dt(2021, 8, 1, 9, 0, 0)));
        assert_eq!(parse("march"), Some(dt(2026, 3, 1, 9, 0, 0)));
        assert_eq!(parse("1950"), Some(dt(1950, 1, 1, 9, 0, 0)));
        assert_eq!(parse("2004"), Some(dt(2004, 1, 1, 9, 0, 0)));
        assert_eq!(parse("jan 15"), Some(dt(2026, 1, 15, 9, 0, 0)));
        assert_eq!(parse("15 jan 2020"), Some(dt(2020, 1, 15, 9, 0, 0)));
        assert_eq!(parse("december 25"), Some(dt(2026, 12, 25, 9, 0, 0)));
        assert_eq!(parse("25 december"), Some(dt(2026, 12, 25, 9, 0, 0)));
        assert_eq!(parse("march 2020"), Some(dt(2020, 3, 1, 9, 0, 0)));
        assert_eq!(parse("january 2020"), Some(dt(2020, 1, 1, 9, 0, 0)));
        assert_eq!(parse("may"), Some(dt(2026, 5, 1, 9, 0, 0)));
        assert_eq!(parse("may 5"), Some(dt(2026, 5, 5, 9, 0, 0)));
        assert_eq!(parse("5 may 2021 at noon"), Some(dt(2021, 5, 5, 12, 0, 0)));
        assert_eq!(parse("3/4/2020"), Some(dt(2020, 3, 4, 9, 0, 0)));
        assert_eq!(parse("2020/03/04"), Some(dt(2020, 3, 4, 9, 0, 0)));
        assert_eq!(parse("13/01/2020"), Some(dt(2020, 1, 13, 9, 0, 0)));
        assert_eq!(parse("12/31"), Some(dt(2026, 12, 31, 9, 0, 0)));
        assert_eq!(parse("jan 32"), Some(dt(2032, 1, 1, 9, 0, 0)));
        // Year-less month/day: next occurrence, then the 4-week
        // heuristic (all recorded from jrnl v4.6, 2026-12-05).
        assert_eq!(parse("1/1"), Some(dt(2026, 1, 1, 9, 0, 0)));
        assert_eq!(parse("1-1"), Some(dt(2026, 1, 1, 9, 0, 0)));
        assert_eq!(parse("jan 1"), Some(dt(2026, 1, 1, 9, 0, 0)));
        assert_eq!(parse("13/5"), None);
        assert_eq!(parse("31/12"), None);
        // Two-part dates with a written year are month/year pairs.
        assert_eq!(parse("3/55"), Some(dt(2055, 3, 1, 9, 0, 0)));
        assert_eq!(parse("5/33"), Some(dt(2033, 5, 1, 9, 0, 0)));
        assert_eq!(parse("55/3"), Some(dt(2055, 3, 1, 9, 0, 0)));
        assert_eq!(parse("98/3"), Some(dt(1998, 3, 1, 9, 0, 0)));
        assert_eq!(parse("3/98"), Some(dt(1998, 3, 1, 9, 0, 0)));
        assert_eq!(parse("5/2020"), Some(dt(2020, 5, 1, 9, 0, 0)));
        assert_eq!(parse("2020/3"), Some(dt(2020, 3, 1, 9, 0, 0)));
        assert_eq!(parse("13/5/2020"), Some(dt(2020, 5, 13, 9, 0, 0)));
        // Dotted dates: parsedatetime forms plus dateutil's
        // float-like year tokens.
        assert_eq!(parse("3.5"), Some(dt(2026, 3, 5, 9, 0, 0)));
        assert_eq!(parse("-3.5"), Some(dt(2026, 3, 5, 9, 0, 0)));
        assert_eq!(parse("03.05"), Some(dt(2026, 3, 5, 9, 0, 0)));
        assert_eq!(parse("5.3"), Some(dt(2026, 5, 3, 9, 0, 0)));
        assert_eq!(parse("5.13"), Some(dt(2026, 5, 13, 9, 0, 0)));
        assert_eq!(parse("12.31"), Some(dt(2026, 12, 31, 9, 0, 0)));
        assert_eq!(parse("1.1"), Some(dt(2026, 1, 1, 9, 0, 0)));
        assert_eq!(parse("12.12"), Some(dt(2026, 12, 12, 9, 0, 0)));
        assert_eq!(parse("-12.25"), Some(dt(2026, 12, 25, 9, 0, 0)));
        assert_eq!(parse("3.5.2020"), Some(dt(2020, 3, 5, 9, 0, 0)));
        assert_eq!(parse("2020.3.5"), Some(dt(2020, 3, 5, 9, 0, 0)));
        assert_eq!(parse("5.3.2021"), Some(dt(2021, 5, 3, 9, 0, 0)));
        assert_eq!(parse("33.5"), Some(dt(2033, 1, 1, 9, 0, 0)));
        assert_eq!(parse("98.5"), Some(dt(1998, 1, 1, 9, 0, 0)));
        assert_eq!(parse("13.5"), None);
        assert_eq!(parse("31.12"), None);
        assert_eq!(parse("3.0"), None);
        assert_eq!(parse("0.5"), None);
        assert_eq!(parse("3.55"), None);
        assert_eq!(parse("5.33"), None);
        assert_eq!(parse("5.98"), None);
        assert_eq!(parse("apr"), Some(dt(2026, 4, 1, 9, 0, 0)));
        assert_eq!(parse("september"), Some(dt(2026, 9, 1, 9, 0, 0)));
    }

    #[test]
    fn relative_expressions() {
        assert_eq!(parse("last year"), Some(dt(2025, 1, 1, 9, 0, 0)));
        assert_eq!(parse("next year"), Some(dt(2027, 1, 1, 9, 0, 0)));
        assert_eq!(parse("last month"), Some(dt(2026, 11, 1, 9, 0, 0)));
        assert_eq!(parse("next month"), Some(dt(2027, 1, 1, 9, 0, 0)));
        assert_eq!(parse("last week"), Some(dt(2026, 11, 26, 9, 0, 0)));
        assert_eq!(parse("next week"), Some(dt(2026, 12, 10, 9, 0, 0)));
        assert_eq!(parse("2 days ago"), Some(dt(2026, 12, 1, 9, 0, 0)));
        assert_eq!(parse("1 day ago"), Some(dt(2026, 12, 2, 9, 0, 0)));
        assert_eq!(parse("a day ago"), Some(dt(2026, 12, 2, 9, 0, 0)));
        assert_eq!(parse("1 week ago"), Some(dt(2026, 11, 26, 9, 0, 0)));
        assert_eq!(parse("a week ago"), Some(dt(2026, 11, 26, 9, 0, 0)));
        assert_eq!(parse("2 weeks ago"), Some(dt(2026, 11, 19, 9, 0, 0)));
        assert_eq!(parse("in 3 days"), Some(dt(2026, 12, 6, 9, 0, 0)));
        assert_eq!(parse("in 2 weeks"), Some(dt(2026, 12, 17, 9, 0, 0)));
        // jrnl's 4-week heuristic applies to relative expressions
        // too: 40 days ahead is moved back one year. (An earlier
        // recording of 2027-01-12 here did not survive direct
        // re-measurement against jrnl v4.6 on 2026-12-05.)
        assert_eq!(parse("in 40 days"), Some(dt(2026, 1, 12, 9, 0, 0)));
        // 29 days ahead crosses the 28-day boundary once the
        // default time is applied; 28 days ahead does not.
        assert_eq!(parse("in 29 days"), Some(dt(2026, 1, 1, 9, 0, 0)));
        assert_eq!(parse("in 28 days"), Some(dt(2026, 12, 31, 9, 0, 0)));
        assert_eq!(parse("1 month ago"), Some(dt(2026, 11, 3, 9, 0, 0)));
        assert_eq!(parse("6 months ago"), Some(dt(2026, 6, 3, 9, 0, 0)));
        assert_eq!(parse("an hour ago"), Some(dt(2026, 12, 3, 17, 14, 17)));
        assert_eq!(parse("2 hours ago"), Some(dt(2026, 12, 3, 16, 14, 17)));
        assert_eq!(parse("30 minutes ago"), Some(dt(2026, 12, 3, 17, 44, 17)));
        assert_eq!(parse("last april"), Some(dt(2026, 4, 1, 9, 0, 0)));
        assert_eq!(parse("next april"), Some(dt(2027, 4, 1, 9, 0, 0)));
        assert_eq!(parse("last december"), Some(dt(2026, 12, 1, 9, 0, 0)));
        assert_eq!(parse("next december"), Some(dt(2027, 12, 1, 9, 0, 0)));
        assert_eq!(parse("next january"), Some(dt(2027, 1, 1, 9, 0, 0)));
        assert_eq!(parse("tomorrow at 5pm"), Some(dt(2026, 12, 4, 17, 0, 0)));
        assert_eq!(parse("yesterday at 9am"), Some(dt(2026, 12, 2, 9, 0, 0)));
    }

    #[test]
    fn inclusive_end_of_day() {
        let inc = |s: &str| parse_date(s, now(), 9, 0, true);
        assert_eq!(inc("2021-08-01"), Some(dt(2021, 8, 1, 23, 59, 59)));
        assert_eq!(inc("march"), Some(dt(2026, 3, 1, 23, 59, 59)));
        assert_eq!(inc("last monday"), Some(dt(2026, 11, 23, 23, 59, 59)));
        assert_eq!(inc("1950"), Some(dt(1950, 12, 31, 23, 59, 59)));
        assert_eq!(inc("today"), Some(dt(2026, 12, 3, 23, 59, 59)));
        assert_eq!(inc("7 apr"), Some(dt(2026, 4, 7, 23, 59, 59)));
    }

    #[test]
    fn invalid_inputs() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("garbage string"), None);
        assert_eq!(parse("note"), None);
        assert_eq!(parse("hello world"), None);
        assert_eq!(parse("sept 3"), None);
        assert_eq!(parse("2020-02-31"), None);
        assert_eq!(parse("february 30"), None);
        assert_eq!(parse("2020-13-01"), None);
        assert_eq!(parse("9:99"), None);
    }
}
