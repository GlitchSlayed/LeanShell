//! Gregorian calendar navigation. A cursor is local to one open panel.
//! Work with civil dates, not midnight timestamps: DST need not span 24 hours.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Date {
    year: u16,
    month: u16,
    day: u16,
}

impl Date {
    pub fn new(year: u16, month: u16, day: u16) -> Option<Self> {
        (year != 0 && (1..=days(year, month)).contains(&day)).then_some(Self { year, month, day })
    }

    pub fn year(self) -> u16 {
        self.year
    }
    pub fn month(self) -> u16 {
        self.month
    }
    pub fn day(self) -> u16 {
        self.day
    }

    /// Sunday = 0, the same convention as SYSTEMTIME.
    pub fn weekday(self) -> u8 {
        // Jan 1, year 1 was Monday. Count full years, leap days, then days this year.
        let y = u32::from(self.year) - 1;
        let years = y * 365 + y / 4 - y / 100 + y / 400;
        let months = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][usize::from(self.month - 1)];
        let leap_day = u32::from(self.month > 2 && leap(self.year));
        ((years + months + leap_day + u32::from(self.day)) % 7) as u8
    }

    fn adjacent(self, forward: bool, preferred_day: u16) -> Option<Self> {
        let (year, month) = match (forward, self.month) {
            (true, 12) => (self.year.checked_add(1)?, 1),
            (false, 1) => (self.year.checked_sub(1)?, 12),
            (true, m) => (self.year, m + 1),
            (false, m) => (self.year, m - 1),
        };
        Self::new(year, month, preferred_day.min(days(year, month)))
    }

    fn offset(mut self, by: i8) -> Option<Self> {
        let mut day = self.day as i16 + i16::from(by);
        while day < 1 {
            self = self.adjacent(false, 1)?;
            day += days(self.year, self.month) as i16;
        }
        while day > days(self.year, self.month) as i16 {
            day -= days(self.year, self.month) as i16;
            self = self.adjacent(true, 1)?;
        }
        Some(Self {
            day: day as u16,
            ..self
        })
    }
}

fn leap(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days(year: u16, month: u16) -> u16 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u16::from(leap(year)),
        1..=12 => 31,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Toggle,
    Today,
    PreviousMonth,
    NextMonth,
    Days(i8),
    Select(Date),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Cursor {
    // None follows today across midnight. Browsing pins the date, not the clock.
    selection: Option<Date>,
    preferred_day: Option<u16>,
    expanded: Option<bool>,
}

impl Cursor {
    pub fn view(self, today: Date, first_weekday: u8, expanded: bool) -> View {
        let selected = self.selection.unwrap_or(today);
        let expanded = self.expanded.unwrap_or(expanded);
        let column = (selected.weekday() + 7 - first_weekday % 7) % 7;
        let index = if expanded {
            let preceding = selected.day as u8 - 1;
            // Padded first row plus the days preceding the selection.
            preceding + (column + 7 - preceding % 7) % 7
        } else {
            column
        };
        View {
            today,
            selected,
            expanded,
            first_weekday: first_weekday % 7,
            index,
        }
    }

    pub fn apply(&mut self, view: View, change: Change) {
        match change {
            Change::Toggle => self.expanded = Some(!view.expanded),
            Change::Today => {
                self.selection = None;
                self.preferred_day = None;
            }
            Change::PreviousMonth | Change::NextMonth => {
                // Keep Jan 31 -> Feb 28 -> Mar 31 reversible.
                let preferred = self.preferred_day.unwrap_or(view.selected.day);
                if let Some(date) = view.selected.adjacent(change == Change::NextMonth, preferred) {
                    self.selection = Some(date);
                    self.preferred_day = Some(preferred);
                }
            }
            Change::Select(date) => {
                self.selection = Some(date);
                self.preferred_day = None;
            }
            Change::Days(by) => {
                if let Some(date) = view.selected.offset(by) {
                    self.selection = Some(date);
                    self.preferred_day = None;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct View {
    pub today: Date,
    pub selected: Date,
    pub expanded: bool,
    pub first_weekday: u8,
    index: u8,
}

impl View {
    pub fn rows(self) -> usize {
        if self.expanded { 6 } else { 1 }
    }

    pub fn selected_index(self) -> usize {
        usize::from(self.index)
    }

    /// Includes days of the adjacent months, except at the representable limits.
    pub fn cell(self, index: usize) -> Option<Date> {
        if index >= self.rows() * 7 {
            return None;
        }
        self.selected.offset(index as i8 - self.index as i8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn d(y: u16, m: u16, day: u16) -> Date {
        Date::new(y, m, day).unwrap()
    }

    #[test]
    fn validates_civil_dates_and_bounds() {
        for (y, m, day) in [
            (0, 1, 1),
            (2000, 0, 1),
            (2024, 13, 1),
            (2026, 1, 0),
            (1900, 2, 29),
            (2100, 2, 29),
            (2024, 4, 31),
        ] {
            assert_eq!(Date::new(y, m, day), None);
        }
        assert_eq!(d(2000, 2, 29).weekday(), 2);
        assert_eq!(d(2024, 3, 1).offset(-1), Some(d(2024, 2, 29)));
        let first = Cursor::default().view(d(1, 1, 1), 0, true);
        assert_eq!(first.cell(0), None);
        assert_eq!(first.cell(1), Some(first.today));
        let last = Cursor::default().view(d(u16::MAX, 12, 31), 0, true);
        assert_eq!(last.cell(last.selected_index() + 1), None);
        assert_eq!(last.cell(usize::MAX), None);
    }

    #[test]
    fn every_date_in_a_full_gregorian_cycle_lands_in_the_right_column() {
        let mut date = d(2000, 1, 1);
        for i in 0..146_097 {
            // Saturday + i days; independent of the month and year formula.
            let weekday = ((6 + i) % 7) as u8;
            assert_eq!(date.weekday(), weekday);
            for first in 0..7 {
                let view = Cursor::default().view(date, first, true);
                assert_eq!(view.cell(view.selected_index()), Some(date));
                assert_eq!((view.selected_index() + usize::from(first)) % 7, usize::from(weekday));
                assert_eq!(view.cell(0).unwrap().weekday(), first);
                assert!(view.selected_index() < 37);
                if date.day == 1 {
                    let in_month = (0..42)
                        .filter_map(|j| view.cell(j))
                        .filter(|d| d.month == date.month)
                        .count();
                    assert_eq!(in_month, usize::from(days(date.year, date.month)));
                }
            }
            date = date.offset(1).unwrap();
        }
        assert_eq!(date, d(2400, 1, 1));
    }

    #[test]
    fn month_steps_keep_the_requested_day_until_a_new_date_is_selected() {
        let today = d(2023, 1, 31);
        let mut cursor = Cursor::default();
        for (change, date) in [
            (Change::NextMonth, d(2023, 2, 28)),
            (Change::NextMonth, d(2023, 3, 31)),
            (Change::PreviousMonth, d(2023, 2, 28)),
            (Change::Days(-7), d(2023, 2, 21)),
            (Change::NextMonth, d(2023, 3, 21)),
            (Change::Select(d(2023, 12, 31)), d(2023, 12, 31)),
            (Change::Days(1), d(2024, 1, 1)),
        ] {
            cursor.apply(cursor.view(today, 0, false), change);
            assert_eq!(cursor.view(today, 0, false).selected, date);
        }
    }

    #[test]
    fn a_browsed_week_stays_put_across_midnight_and_today_resumes_tracking() {
        let mut cursor = Cursor::default();
        let today = d(2026, 12, 31);
        let tomorrow = d(2027, 1, 1);
        let view = cursor.view(today, 1, false);
        assert_eq!(view.cell(0), Some(d(2026, 12, 28)));
        assert_eq!(view.cell(6), Some(d(2027, 1, 3)));
        assert_eq!(view.cell(7), None);
        cursor.apply(view, Change::Toggle);
        let view = cursor.view(tomorrow, 1, false);
        assert!(view.expanded);
        assert_eq!(view.selected, tomorrow);
        cursor.apply(view, Change::Days(-1));
        let view = cursor.view(d(2027, 1, 2), 1, false);
        assert_eq!(view.selected, today);
        cursor.apply(view, Change::Today);
        assert_eq!(cursor.view(d(2027, 1, 3), 1, false).selected, d(2027, 1, 3));
    }
}
