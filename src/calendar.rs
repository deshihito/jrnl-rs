// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! The `calendar` / `heatmap` exporter: a month-by-month calendar
//! heatmap of journaling frequency, following jrnl's
//! `CalendarHeatmapExporter`, which renders rich tables inside a
//! rich `Columns` layout on a console whose width follows the
//! terminal (80 columns when output is piped).
//!
//! The layout reproduced here was measured from jrnl v4.6's actual
//! output at console widths 60, 80, 100, 120 and 160: each month is
//! a 27-column table (7 day cells of width 3 joined by single
//! spaces, a heavy header divider, the title centred above it in a
//! 29-wide block, a blank line under the title and one at the
//! bottom). The Columns grid fits as many tables per row as the
//! width allows (30n - 1 <= width), distributes the leftover width
//! over the columns the way rich's ratio distribution does, and
//! centres each table line within its column (less one padding
//! column on every column but the last). Each year starts with a
//! centred rule. On a terminal, rich also colours the output: the
//! year rule is green with a bold cyan year, titles are bold green,
//! weekday names are bold, and day cells are white (filler), red on
//! black (0 entries), black on yellow (1), black on green (2) or
//! black on white (3+), mirroring the exporter's styles.

use std::collections::BTreeMap;

use chrono::{Datelike, Local, NaiveDate};

use crate::entry::Entry;
use crate::export::MONTH_NAMES;

/// One rendered line of a month table: the text (with ANSI styling
/// when colour is on) and its visible width in terminal cells.
struct CalLine {
    text: String,
    width: usize,
}

impl CalLine {
    fn plain(text: String) -> CalLine {
        let width = text.chars().count();
        CalLine { text, width }
    }
    fn blank(width: usize) -> CalLine {
        CalLine {
            text: " ".repeat(width),
            width,
        }
    }
}

/// How jrnl's rich console styles the calendar, mirroring rich's
/// colour detection for stdout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalColor {
    /// A colour terminal: full ANSI colours.
    Full,
    /// `NO_COLOR` is set: rich strips the colours from its styles
    /// but keeps the bold attribute (titles, weekday names and the
    /// rule's year stay bold; day cells become plain).
    BoldOnly,
    /// Piped output or a dumb terminal: no ANSI at all.
    Plain,
}

/// Builds the full calendar heatmap text for the given entries
/// (jrnl's `export_journal`) at the default piped console: 80
/// columns, no colour. The returned string ends with a newline,
/// like the text jrnl captures from its console.
pub fn calendar_journal(entries: &[Entry]) -> String {
    calendar_render(entries, 80, CalColor::Plain)
}

/// Builds the calendar heatmap for a console of the given width
/// and colour mode (jrnl's exporter uses a rich `Console`, which
/// follows the terminal width and colour support of stdout).
pub fn calendar_render(entries: &[Entry], width: usize, color: CalColor) -> String {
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

    let columns = column_count(width);
    let slots = slot_widths(width, columns);

    let mut lines: Vec<String> = Vec::new();
    let mut hit_first_entry = false;
    for &year in &years {
        // console.rule(str(year))
        lines.push(year_rule(year, width, color));
        lines.push(String::new()); // console.print()

        let mut tables: Vec<Vec<CalLine>> = Vec::new();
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
            tables.push(month_table(
                year,
                month,
                days,
                (cur_year, cur_month, cur_day),
                color,
            ));
        }

        for (row_idx, row) in tables.chunks(columns.max(1)).enumerate() {
            if row_idx > 0 {
                lines.push(" ".repeat(width));
            }
            let height = row.iter().map(|t| t.len()).max().unwrap_or(0);
            for i in 0..height {
                lines.push(assemble_row(row, i, &slots, width));
            }
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// How many month tables rich's Columns fits in `width`: each table
/// is 29 columns at its widest (the title block) plus one padding
/// column, except the last in a row.
fn column_count(width: usize) -> usize {
    let mut n = 1;
    while 30 * (n + 1) - 1 <= width {
        n += 1;
    }
    n
}

/// The Columns grid column widths: base widths of 30 per column
/// (29 for the last — every column but the last carries one padding
/// column), with the leftover width handed out by rich's expand
/// distribution (`Table._calculate_column_widths`): the excess goes
/// through `ratio_distribute` with the base widths themselves as
/// the ratios, rounded up one column at a time.
fn slot_widths(width: usize, columns: usize) -> Vec<usize> {
    let mut slots = vec![30usize; columns];
    if let Some(last) = slots.last_mut() {
        *last = 29;
    }
    let mut remaining = width as i64 - (30 * columns - 1) as i64;
    let mut total_ratio: i64 = slots.iter().map(|&w| w as i64).sum();
    for slot in slots.iter_mut() {
        if remaining <= 0 {
            break;
        }
        let ratio = *slot as i64;
        // ceil(ratio * remaining / total_ratio), as in rich._ratio
        let extra = (ratio * remaining + total_ratio - 1) / total_ratio;
        *slot += extra as usize;
        remaining -= extra;
        total_ratio -= ratio;
    }
    slots
}

/// Places one line of each table in the row into its column,
/// centred (rich's Align.center within the Columns cell: the
/// content width is the slot width less one padding column, except
/// in the last column), and pads the result to the full width.
fn assemble_row(row: &[Vec<CalLine>], line_idx: usize, slots: &[usize], width: usize) -> String {
    let mut out = String::new();
    let mut x = 0usize;
    let mut slot_start = 0usize;
    for (col, table) in row.iter().enumerate() {
        let slot = slots.get(col).copied().unwrap_or(29);
        let pad = if col + 1 == slots.len() { 0 } else { 1 };
        let content_width = slot.saturating_sub(pad);
        if let Some(line) = table.get(line_idx) {
            let offset = content_width.saturating_sub(line.width) / 2;
            let start = slot_start + offset;
            if start > x {
                out.push_str(&" ".repeat(start - x));
                x = start;
            }
            out.push_str(&line.text);
            x += line.width;
        }
        slot_start += slot;
    }
    if x < width {
        out.push_str(&" ".repeat(width - x));
    } else if x > width {
        out = crop_cells(&out, width);
    }
    out
}

/// Truncates a rendered line to `width` visible cells (rich crops
/// renderables at the console width), keeping ANSI sequences intact
/// and closing a dangling style with a reset.
fn crop_cells(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut cells = 0usize;
    let mut chars = s.chars();
    let mut styled = false;
    while cells < width {
        match chars.next() {
            None => break,
            Some('\x1b') => {
                out.push('\x1b');
                for c in chars.by_ref() {
                    out.push(c);
                    if c == 'm' {
                        break;
                    }
                }
                styled = !out.ends_with("[0m");
            }
            Some(c) => {
                out.push(c);
                cells += 1;
            }
        }
    }
    if styled {
        out.push_str("\x1b[0m");
    }
    out
}

/// The centred year rule (`console.rule`): green rules with a bold
/// cyan year on a colour terminal, a bold year only under
/// `NO_COLOR`, plain otherwise.
fn year_rule(year: i32, width: usize, color: CalColor) -> String {
    let title = format!(" {year} ");
    let title_len = title.chars().count();
    let left = width.saturating_sub(title_len) / 2;
    let right = width.saturating_sub(title_len + left);
    match color {
        CalColor::Full => format!(
            "\x1b[92m{} \x1b[0m\x1b[1;36m{year}\x1b[0m\x1b[92m {}\x1b[0m",
            "─".repeat(left),
            "─".repeat(right)
        ),
        CalColor::BoldOnly => format!(
            "{} \x1b[1m{year}\x1b[0m {}",
            "─".repeat(left),
            "─".repeat(right)
        ),
        CalColor::Plain => format!("{}{}{}", "─".repeat(left), title, "─".repeat(right)),
    }
}

/// Renders one month table, including the blank line under the
/// title and the trailing blank line. Body lines are 27 columns
/// wide; the title block is 29 (rich sizes the table to its title).
fn month_table(
    year: i32,
    month: u32,
    days: Option<&BTreeMap<u32, usize>>,
    current: (i32, u32, u32),
    color: CalColor,
) -> Vec<CalLine> {
    let total: usize = days.map(|d| d.values().sum()).unwrap_or(0);
    let msg = match total {
        0 => "No entries".to_string(),
        1 => "1 entry".to_string(),
        n => format!("{n} entries"),
    };
    let title = format!("{} {} ({})", MONTH_NAMES[(month - 1) as usize], year, msg);
    // rich sizes the table to its title: the title block is 29 wide
    // even though the day grid below it is 27 (a longer title would
    // widen the block further).
    let title_width = title.chars().count().max(29);
    let mut out: Vec<CalLine> = Vec::new();
    let title_block = center(&title, title_width);
    match color {
        CalColor::Full => out.push(CalLine {
            text: format!("\x1b[1;32m{title_block}\x1b[0m"),
            width: title_width,
        }),
        CalColor::BoldOnly => out.push(CalLine {
            text: format!("\x1b[1m{title_block}\x1b[0m"),
            width: title_width,
        }),
        CalColor::Plain => out.push(CalLine::plain(title_block)),
    }
    out.push(CalLine::blank(27));
    if color != CalColor::Plain {
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
            .iter()
            .map(|d| format!("\x1b[1m{d}\x1b[0m"))
            .collect::<Vec<_>>()
            .join(" ");
        out.push(CalLine {
            text: names,
            width: 27,
        });
    } else {
        out.push(CalLine::plain(
            "Mon Tue Wed Thu Fri Sat Sun".to_string(),
        ));
    }
    out.push(CalLine::plain("━".repeat(27)));

    let (cur_year, cur_month, cur_day) = current;
    for week in month_weeks(year, month) {
        let mut cells: Vec<String> = Vec::new();
        let mut row_width = 0usize;
        for &day in &week {
            if day != 0 && day > cur_day && month == cur_month && year == cur_year {
                break;
            }
            let count = if day == 0 {
                0
            } else {
                days.and_then(|d| d.get(&day)).copied().unwrap_or(0)
            };
            cells.push(day_cell(day, count, color));
            row_width += 3;
        }
        if !cells.is_empty() {
            row_width += cells.len() - 1;
        }
        out.push(CalLine {
            text: cells.join(" "),
            width: row_width,
        });
    }
    out.push(CalLine::blank(27));
    out
}

/// One day cell (3 columns): filler days are blank; on a colour
/// terminal the cell carries the exporter's heat style (under
/// `NO_COLOR` the styles are colour-only, so cells stay plain).
fn day_cell(day: u32, count: usize, color: CalColor) -> String {
    if day == 0 {
        if color == CalColor::Full {
            "\x1b[37m   \x1b[0m".to_string()
        } else {
            "   ".to_string()
        }
    } else if color == CalColor::Full {
        let style = match count {
            0 => "31;40", // red on black
            1 => "30;43", // black on yellow
            2 => "30;42", // black on green
            _ => "30;47", // black on white
        };
        format!("\x1b[{style}m{day:>3}\x1b[0m")
    } else {
        format!("{day:>3}")
    }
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
        let t = month_table(2020, 6, Some(&days), (2026, 12, 3), CalColor::Plain);
        assert_eq!(t[0].text.trim(), "June 2020 (2 entries)");
        assert_eq!(t[2].text, "Mon Tue Wed Thu Fri Sat Sun");
        assert_eq!(t[3].text, "━".repeat(27));
        // June 2020 starts on a Monday and has 30 days: 5 weeks.
        assert_eq!(t.len(), 4 + 5 + 1);
        assert_eq!(t[4].text, "  1   2   3   4   5   6   7");
        assert_eq!(t[8].text, " 29  30                    ");
        assert_eq!(t[8].text.chars().count(), 27);
    }

    #[test]
    fn rule_line_is_centered() {
        let out = calendar_journal(&[entry(2020, 6, 28)]);
        let first = out.lines().next().unwrap();
        assert_eq!(first.chars().count(), 80);
        assert!(first.contains(" 2020 "));
    }

    #[test]
    fn slot_widths_match_rich_distribution() {
        // Measured from jrnl v4.6 at these console widths.
        assert_eq!(slot_widths(80, 2), vec![41, 39]);
        assert_eq!(slot_widths(60, 2), vec![31, 29]);
        assert_eq!(slot_widths(100, 3), vec![34, 34, 32]);
        assert_eq!(slot_widths(120, 4), vec![31, 30, 30, 29]);
        assert_eq!(slot_widths(160, 5), vec![33, 33, 32, 32, 30]);
        assert_eq!(slot_widths(200, 6), vec![34, 34, 34, 34, 33, 31]);
        assert_eq!(column_count(60), 2);
        assert_eq!(column_count(80), 2);
        assert_eq!(column_count(100), 3);
        assert_eq!(column_count(120), 4);
        assert_eq!(column_count(160), 5);
    }

    #[test]
    fn colored_cells_use_exporter_styles() {
        assert_eq!(day_cell(0, 0, CalColor::Full), "\x1b[37m   \x1b[0m");
        assert_eq!(day_cell(5, 0, CalColor::Full), "\x1b[31;40m  5\x1b[0m");
        assert_eq!(day_cell(5, 1, CalColor::Full), "\x1b[30;43m  5\x1b[0m");
        assert_eq!(day_cell(5, 2, CalColor::Full), "\x1b[30;42m  5\x1b[0m");
        assert_eq!(day_cell(5, 3, CalColor::Full), "\x1b[30;47m  5\x1b[0m");
        assert_eq!(day_cell(5, 2, CalColor::Plain), "  5");
        assert_eq!(day_cell(5, 2, CalColor::BoldOnly), "  5");
    }
}
