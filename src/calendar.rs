// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! The `calendar` / `heatmap` exporter: a month-by-month calendar
//! heatmap of journaling frequency, following jrnl's
//! `CalendarHeatmapExporter`, which renders rich tables inside a
//! rich `Columns` layout on an 80-column console.
//!
//! The layout reproduced here was measured from jrnl v4.6's actual
//! output: each month is a 27-column table (7 day cells of width 3
//! joined by single spaces, a heavy header divider, the title
//! centred above it, a blank line under the title and one at the
//! bottom), tables are centred in 40-column slots (two per row,
//! one space of padding on each side), rows are separated by one
//! blank line, and each year starts with a centred rule. Day
//! colours exist only on a real terminal; when jrnl's output is
//! piped (as here) rich drops them, and so does this port.
//!
//! One divergence: rich uses the terminal width when there is one;
//! this port always renders at 80 columns, matching jrnl's piped
//! output.

use std::collections::BTreeMap;

use chrono::{Datelike, Local, NaiveDate};

use crate::entry::Entry;
use crate::export::MONTH_NAMES;

const WIDTH: usize = 80;
const TABLE_WIDTH: usize = 27;

/// Builds the full calendar heatmap text for the given entries
/// (jrnl's `export_journal`). The returned string ends with a
/// newline, like the text jrnl captures from its console.
pub fn calendar_journal(entries: &[Entry]) -> String {
    // Frequency: year -> month -> day -> count, years in the order
    // the entries first touch them (jrnl's NestedDict order).
    let mut years: Vec<i32> = Vec::new();
    let mut freq: BTreeMap<(i32, u32), BTreeMap<u32, usize>> = BTreeMap::new();
    for e in entries {
        let (y, m, d) = (e.date.year(), e.date.month(), e.date.day());
        if !years.contains(&y) {
            years.push(y);
        }
        *freq.entry((y, m)).or_default().entry(d).or_default() += 1;
    }

    let now = Local::now().naive_local();
    let (cur_year, cur_month, cur_day) = (now.year(), now.month(), now.day());

    let mut lines: Vec<String> = Vec::new();
    let mut hit_first_entry = false;
    for &year in &years {
        // console.rule(str(year))
        let title = format!(" {year} ");
        let left = (WIDTH - title.chars().count()) / 2;
        let right = WIDTH - title.chars().count() - left;
        lines.push(format!(
            "{}{}{}",
            "─".repeat(left),
            title,
            "─".repeat(right)
        ));
        lines.push(String::new()); // console.print()

        let mut tables: Vec<Vec<String>> = Vec::new();
        for month in 1..=12u32 {
            if month > cur_month && year == cur_year {
                break;
            }
            let days = freq.get(&(year, month));
            let total: usize = days.map(|d| d.values().sum()).unwrap_or(0);
            if total == 0 && !hit_first_entry {
                continue;
            }
            if total > 0 {
                hit_first_entry = true;
            }
            tables.push(month_table(year, month, days, (cur_year, cur_month, cur_day)));
        }

        for (row_idx, row) in tables.chunks(2).enumerate() {
            if row_idx > 0 {
                lines.push(" ".repeat(WIDTH));
            }
            let height = row.iter().map(|t| t.len()).max().unwrap_or(0);
            for i in 0..height {
                // rich's Columns is a grid table with expand=True:
                // at 80 columns the two cells come out 40 and 39
                // characters wide with one collapsed padding space
                // between them, each cell centre-aligning its
                // 27-wide month table.
                let mut line = align_center(row[0].get(i).map(String::as_str).unwrap_or(""), 40);
                if let Some(second) = row.get(1) {
                    line.push(' ');
                    line.push_str(&align_center(
                        second.get(i).map(String::as_str).unwrap_or(""),
                        39,
                    ));
                }
                while line.chars().count() < WIDTH {
                    line.push(' ');
                }
                lines.push(line);
            }
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Centre `content` in a field of `width` characters (rich's
/// Align.center: the extra odd space goes to the right).
fn align_center(content: &str, width: usize) -> String {
    let w = content.chars().count();
    if w >= width {
        return content.to_string();
    }
    let left = (width - w) / 2;
    let right = width - w - left;
    format!("{}{}{}", " ".repeat(left), content, " ".repeat(right))
}

/// Renders one month table (27 columns wide), including the blank
/// line under the title and the trailing blank line.
fn month_table(
    year: i32,
    month: u32,
    days: Option<&BTreeMap<u32, usize>>,
    current: (i32, u32, u32),
) -> Vec<String> {
    let total: usize = days.map(|d| d.values().sum()).unwrap_or(0);
    let msg = match total {
        0 => "No entries".to_string(),
        1 => "1 entry".to_string(),
        n => format!("{n} entries"),
    };
    let title = format!("{} {} ({})", MONTH_NAMES[(month - 1) as usize], year, msg);
    let mut out: Vec<String> = Vec::new();
    out.push(center(&title, TABLE_WIDTH));
    out.push(" ".repeat(TABLE_WIDTH));
    out.push("Mon Tue Wed Thu Fri Sat Sun".to_string());
    out.push("━".repeat(TABLE_WIDTH));

    let (cur_year, cur_month, cur_day) = current;
    for week in month_weeks(year, month) {
        let mut cells: Vec<String> = Vec::new();
        for &day in &week {
            if day == 0 {
                cells.push("   ".to_string());
            } else if day > cur_day && month == cur_month && year == cur_year {
                break;
            } else {
                cells.push(format!("{day:>3}"));
            }
        }
        out.push(cells.join(" "));
    }
    out.push(" ".repeat(TABLE_WIDTH));
    out
}

fn center(s: &str, width: usize) -> String {
    let w = s.chars().count();
    if w >= width {
        return s.to_string();
    }
    let left = (width - w) / 2;
    let right = width - w - left;
    format!("{}{}{}", " ".repeat(left), s, " ".repeat(right))
}

/// Weeks of a month as Monday-first rows of day numbers (0 for
/// padding days), like Python's `calendar.monthdayscalendar`.
fn month_weeks(year: i32, month: u32) -> Vec<[u32; 7]> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let days_in_month = crate::timeparse::days_in_month(year, month);
    // Monday = 0.
    let start_pad = match first.weekday() {
        chrono::Weekday::Mon => 0,
        chrono::Weekday::Tue => 1,
        chrono::Weekday::Wed => 2,
        chrono::Weekday::Thu => 3,
        chrono::Weekday::Fri => 4,
        chrono::Weekday::Sat => 5,
        chrono::Weekday::Sun => 6,
    };
    let mut cells: Vec<u32> = Vec::new();
    for _ in 0..start_pad {
        cells.push(0);
    }
    for d in 1..=days_in_month {
        cells.push(d);
    }
    while cells.len() % 7 != 0 {
        cells.push(0);
    }
    cells
        .chunks(7)
        .map(|c| {
            let mut w = [0u32; 7];
            w.copy_from_slice(c);
            w
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Entry;
    use chrono::NaiveDate;

    fn entry(y: i32, mo: u32, d: u32) -> Entry {
        Entry::new(
            NaiveDate::from_ymd_opt(y, mo, d)
                .unwrap()
                .and_hms_opt(10, 0, 0)
                .unwrap(),
            "t",
            "",
        )
    }

    #[test]
    fn june_2020_table() {
        let days: BTreeMap<u32, usize> = [(28, 1), (29, 1)].into_iter().collect();
        let t = month_table(2020, 6, Some(&days), (2026, 12, 3));
        assert_eq!(t[0].trim(), "June 2020 (2 entries)");
        assert_eq!(t[2], "Mon Tue Wed Thu Fri Sat Sun");
        assert_eq!(t[3], "━".repeat(27));
        // June 2020 starts on a Monday and has 30 days: 5 weeks.
        assert_eq!(t.len(), 4 + 5 + 1);
        assert_eq!(t[4], "  1   2   3   4   5   6   7");
        assert_eq!(t[8], " 29  30                    ");
        assert_eq!(t[8].chars().count(), 27);
    }

    #[test]
    fn rule_line_is_centered() {
        let out = calendar_journal(&[entry(2020, 6, 28)]);
        let first = out.lines().next().unwrap();
        assert_eq!(first.chars().count(), 80);
        assert!(first.contains(" 2020 "));
    }
}
