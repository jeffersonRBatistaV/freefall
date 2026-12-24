//! Dates as date boxes show them, pure. A box shows them as its user writes
//! them ("15/3/2026", "Sunday, March 15, 2026"); the planner reads and writes
//! 2026-03-15, which cannot be read two ways.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub y: u32,
    pub m: u32,
    pub d: u32,
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.y, self.m, self.d)
    }
}

/// How this user writes dates.
#[derive(Debug, Clone, Default)]
pub struct Style {
    /// The day comes before the month.
    pub day_first: bool,
    /// The names of the months, lower case.
    pub months: Vec<String>,
}

impl Style {
    /// `pattern`: the system's short date ("d/M/yyyy").
    pub fn new(pattern: &str, months: Vec<String>) -> Style {
        let at = |c| pattern.find(c).unwrap_or(usize::MAX);
        Style { day_first: at('d') < at('M'), months: months.iter().map(|m| m.to_lowercase()).collect() }
    }
}

pub fn parse(text: &str, style: &Style) -> Option<Date> {
    let numbers: Vec<&str> = text.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).collect();
    if text.contains(':') && numbers.len() < 5 {
        return None; // a time
    }
    let n = |i: usize| numbers.get(i).and_then(|s| s.parse::<u32>().ok());
    let low = text.to_lowercase();
    // The longest name: "mar" is also in "marzo", and "may" in "mayo".
    let named = (0..style.months.len()).filter(|i| !style.months[*i].is_empty() && low.contains(&style.months[*i])).max_by_key(|i| style.months[*i].len());
    let (y, m, d) = if let Some(i) = named {
        let (a, b) = (n(0)?, n(1)?);
        let (y, d) = if numbers[0].len() > 2 { (a, b) } else { (b, a) };
        (y, i as u32 + 1, d)
    } else if numbers.first()?.len() > 2 {
        (n(0)?, n(1)?, n(2)?)
    } else {
        let (a, b, y) = (n(0)?, n(1)?, n(2)?);
        // "15/03" is no month 15, wherever the user lives.
        let day_first = if a > 12 { true } else if b > 12 { false } else { style.day_first };
        if day_first { (y, b, a) } else { (y, a, b) }
    };
    let y = if y < 100 { 2000 + y } else { y };
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        2 => 28 + leap as u32,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    ((1..=days).contains(&d) && y < 10_000).then_some(Date { y, m, d })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Year,
    Month,
    Day,
}

/// Which part an arrow key changed. A month or a year may shorten the day too.
pub fn changed(before: Date, after: Date) -> Option<Part> {
    if before.y != after.y {
        Some(Part::Year)
    } else if before.m != after.m {
        Some(Part::Month)
    } else {
        (before.d != after.d).then_some(Part::Day)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_read_as_it_is_written_there() {
        let months = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let us = Style::new("M/d/yyyy", months("January February March April May June July August September October November December"));
        let es = Style::new("d/M/yyyy", months("enero febrero marzo abril mayo junio julio agosto septiembre octubre noviembre diciembre"));
        let on = |y, m, d| Some(Date { y, m, d });
        assert_eq!(parse("3/5/2026", &us), on(2026, 3, 5));
        assert_eq!(parse("3/5/2026", &es), on(2026, 5, 3));
        assert_eq!(parse("15/03/2026", &us), on(2026, 3, 15), "it can only be the day");
        assert_eq!(parse("2026-03-05", &es), on(2026, 3, 5));
        assert_eq!(parse("5/3/26", &es), on(2026, 3, 5));
        assert_eq!(parse("Sunday, March 15, 2026", &us), on(2026, 3, 15));
        assert_eq!(parse("domingo, 15 de marzo de 2026", &es), on(2026, 3, 15));
        assert_eq!(parse("29/2/2026", &es), None);
        assert_eq!(parse("29/2/2028", &es), on(2028, 2, 29));
        assert_eq!(parse("10:30:00", &es), None);
        assert_eq!(parse("", &es), None);
        assert_eq!(on(2026, 3, 5).unwrap().to_string(), "2026-03-05");
        let d = |y, m, d| Date { y, m, d };
        assert_eq!(changed(d(2026, 1, 31), d(2026, 2, 28)), Some(Part::Month));
        assert_eq!(changed(d(2026, 1, 1), d(2026, 1, 2)), Some(Part::Day));
        assert_eq!(changed(d(2026, 1, 1), d(2026, 1, 1)), None);
    }
}
