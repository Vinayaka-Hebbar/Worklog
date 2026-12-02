use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::{GapInfo, Tz};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkCalendar {
    pub working_days: [bool; 7],
    pub office_days: [bool; 7],
    pub daily_target: i32,
    pub swipe_break: i32,
    pub round_swipes: bool,
    pub holidays: BTreeSet<NaiveDate>,
}

impl Default for WorkCalendar {
    fn default() -> Self {
        Self {
            working_days: [true, true, true, true, true, false, false],
            office_days: [false, true, true, true, false, false, false],
            daily_target: 480,
            swipe_break: 30,
            round_swipes: false,
            holidays: BTreeSet::new(),
        }
    }
}

impl WorkCalendar {
    pub fn is_workday(&self, date: NaiveDate) -> bool {
        self.working_days[date.weekday().num_days_from_monday() as usize]
    }

    pub fn is_office_day(&self, date: NaiveDate) -> bool {
        self.is_workday(date) && self.office_days[date.weekday().num_days_from_monday() as usize]
            && !self.holidays.contains(&date)
    }

    pub fn leave(&self, date: NaiveDate, entry: &Entry) -> Option<Leave> {
        if self.holidays.contains(&date) { Some(Leave::Public) } else { entry.leave }
    }

    pub fn is_full_day_leave(&self, date: NaiveDate, entry: &Entry) -> bool {
        self.leave(date, entry).is_some_and(|leave| leave == Leave::Public || entry.leave_minutes.is_none())
    }
}

pub fn read_holiday_dates(reader: impl std::io::Read, year: i32) -> Result<BTreeSet<NaiveDate>> {
    let mut csv = csv::ReaderBuilder::new().trim(csv::Trim::All).from_reader(reader);
    let column = csv.headers()?.iter().position(|header| header.eq_ignore_ascii_case("Date"))
        .context("The holiday CSV needs a Date column.")?;
    let mut dates = BTreeSet::new();
    for (index, row) in csv.records().enumerate() {
        let row = row?;
        let date = NaiveDate::parse_from_str(&row[column], "%Y-%m-%d")
            .with_context(|| format!("Row {} has an invalid holiday date. Use YYYY-MM-DD.", index + 2))?;
        if date.year() == year { dates.insert(date); }
    }
    ensure!(!dates.is_empty(), "The file has no holiday dates for {year}.");
    Ok(dates)
}

#[derive(Clone, Debug)]
pub struct Project {
    pub id: usize,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Leave {
    Public,
    Restricted,
    Sick,
    Vacation,
}

impl Leave {
    pub fn code(self) -> &'static str {
        match self {
            Self::Public => "P",
            Self::Restricted => "R",
            Self::Sick => "S",
            Self::Vacation => "V",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allocation {
    pub minutes: i32,
    pub activity: String,
    pub others: String,
}

impl Allocation {
    pub fn is_filled(&self) -> bool {
        self.minutes != 0 || !self.activity.trim().is_empty() || !self.others.trim().is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub login: Option<NaiveTime>,
    pub logout: Option<NaiveTime>,
    #[serde(default)]
    pub estimated_logout: bool,
    pub breaks: i32,
    pub additions: i32,
    pub allocations: Vec<Allocation>,
    pub leave: Option<Leave>,
    #[serde(default)]
    pub leave_minutes: Option<i32>,
}

impl Entry {
    pub fn allocation_mut(&mut self, project_id: usize) -> &mut Allocation {
        if self.allocations.len() <= project_id {
            self.allocations.resize_with(project_id + 1, Allocation::default);
        }
        &mut self.allocations[project_id]
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(minutes) = self.leave_minutes {
            ensure!(matches!(self.leave, Some(Leave::Restricted | Leave::Sick | Leave::Vacation))
                && (1..1440).contains(&minutes), "Enter valid partial-day leave minutes.");
        }
        ensure!(self.breaks >= 0 && self.additions >= 0, "Use nonnegative minutes.");
        ensure!(self.allocations.iter().all(|item| item.minutes >= 0), "Use nonnegative allocation minutes.");
        match (self.login, self.logout) {
            (Some(login), Some(logout)) => {
                ensure!(logout >= login, "Logout must be on or after login.");
                ensure!(self.breaks <= minutes_between(login, logout), "Breaks exceed the work interval.");
            }
            (None, None) => ensure!(self.breaks == 0, "Enter login and logout before adding breaks."),
            _ => anyhow::bail!("Enter both login and logout."),
        }
        let allocated: i64 = self.allocations.iter().map(|item| i64::from(item.minutes)).sum();
        ensure!(allocated <= i64::from(i32::MAX / 32), "Allocation minutes are too large.");
        ensure!(self.additions < i32::MAX / 32 - 1440, "Additional minutes are too large.");
        Ok(())
    }

    pub fn totals(&self, date: NaiveDate, calendar: &WorkCalendar) -> Totals {
        if calendar.is_full_day_leave(date, self) {
            return Totals::default();
        }
        let interval = self.login.zip(self.logout).map_or(0, |(from, to)| minutes_between(from, to));
        Totals {
            actual: interval - self.breaks + self.additions,
            target: if calendar.is_workday(date) {
                (calendar.daily_target - self.leave_minutes.unwrap_or_default()).max(0)
            } else { 0 },
            allocated: self.allocations.iter().map(|item| item.minutes).sum(),
        }
    }

    pub fn status(&self, date: NaiveDate, calendar: &WorkCalendar) -> &'static str {
        if let Some(leave) = calendar.leave(date, self) {
            return leave.code();
        }
        if self.login.is_some() || self.additions > 0 {
            return if self.estimated_logout { "Estimated" } else { "Reported" };
        }
        if calendar.is_workday(date) { "Open" }
        else if date.weekday().number_from_monday() >= 6 { "Weekend" }
        else { "Non-workday" }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Totals {
    pub actual: i32,
    pub target: i32,
    pub allocated: i32,
}

impl Totals {
    pub fn target_variance(self) -> i32 { self.actual - self.target }
    pub fn allocation_variance(self) -> i32 { self.actual - self.allocated }
}

pub fn month_totals(entries: &[(NaiveDate, Entry)], calendar: &WorkCalendar) -> Totals {
    entries.iter().fold(Totals::default(), |mut month, (date, entry)| {
        let day = entry.totals(*date, calendar);
        month.actual += day.actual;
        month.target += day.target;
        month.allocated += day.allocated;
        month
    })
}

pub fn hours(minutes: i32) -> String { format!("{:.2}", f64::from(minutes) / 60.0) }

pub fn signed_hours(minutes: i32) -> String {
    if minutes > 0 { format!("+{}", hours(minutes)) } else { hours(minutes) }
}

pub fn parse_time(value: &str) -> Result<Option<NaiveTime>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    Ok(Some(NaiveTime::parse_from_str(value, "%H:%M").context("Use a 24-hour time such as 09:30.")?))
}

pub fn time_text(value: Option<NaiveTime>) -> String {
    value.map_or_else(String::new, |time| time.format("%H:%M").to_string())
}

fn minutes_between(from: NaiveTime, to: NaiveTime) -> i32 {
    (to.num_seconds_from_midnight() as i32 - from.num_seconds_from_midnight() as i32) / 60
}

pub fn reporting_day_bounds(date: NaiveDate, timezone: Tz) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
    let midnight = |date: NaiveDate| {
        let local = date.and_time(NaiveTime::MIN);
        timezone.from_local_datetime(&local).earliest()
            .or_else(|| GapInfo::new(&local, &timezone)?.end)
            .map(|instant| instant.with_timezone(&Utc))
            .context("Could not resolve the reporting day in this timezone.")
    };
    let next = date.succ_opt().context("The reporting date is out of range.")?;
    Ok((midnight(date)?, midnight(next)?))
}

pub struct TrackedTime {
    pub login: NaiveTime,
    pub logout: NaiveTime,
    pub breaks: i32,
    pub additions: i32,
    pub minutes: i32,
    pub sessions: usize,
}

impl TrackedTime {
    pub fn for_day(
        bounds: (DateTime<Utc>, DateTime<Utc>),
        timezone: Tz,
        sessions: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    ) -> Option<Self> {
        let (day_start, day_end) = bounds;
        let mut intervals: Vec<_> = sessions.into_iter()
            .map(|(start, end)| (start.max(day_start), end.min(day_end)))
            .filter(|(start, end)| start < end)
            .collect();
        intervals.sort_unstable();
        let &(first, mut end) = intervals.first()?;
        let mut elapsed = end - first;
        for &(next_start, next_end) in &intervals[1..] {
            if next_end > end {
                elapsed += next_end - next_start.max(end);
                end = next_end;
            }
        }
        let minutes = i32::try_from(elapsed.num_minutes()).ok()?;
        if minutes == 0 {
            return None;
        }
        let local_minute = |instant: DateTime<Utc>| {
            let time = instant.with_timezone(&timezone).time();
            NaiveTime::from_hms_opt(time.hour(), time.minute(), 0)
        };
        let login = local_minute(first)?;
        let logout = if end == day_end {
            NaiveTime::from_hms_opt(23, 59, 0)?
        } else {
            local_minute(end)?.max(login)
        };
        // The editor stores same-day clock times through 23:59. Preserve
        // measured elapsed minutes when midnight or a clock change limits that span.
        let difference = minutes_between(login, logout) - minutes;
        Some(Self {
            login, logout,
            breaks: difference.max(0),
            additions: (-difference).max(0),
            minutes,
            sessions: intervals.len(),
        })
    }
}

pub fn tracked_project_minutes(
    bounds: (DateTime<Utc>, DateTime<Utc>),
    sessions: impl IntoIterator<Item = (usize, DateTime<Utc>, DateTime<Utc>)>,
) -> Option<Vec<(usize, i32)>> {
    const NANOS_PER_MINUTE: i64 = 60_000_000_000;
    let mut intervals: Vec<_> = sessions.into_iter()
        .map(|(project, start, end)| (start.max(bounds.0), end.min(bounds.1), project))
        .filter(|(start, end, _)| start < end)
        .collect();
    intervals.sort_unstable();

    let mut elapsed_by_project = BTreeMap::<usize, i64>::new();
    let mut previous = None;
    for (start, end, project) in intervals {
        let effective_start = match previous {
            Some((previous_end, previous_project)) if start < previous_end => {
                if project != previous_project { return None; }
                previous_end
            }
            _ => start,
        };
        if effective_start < end {
            *elapsed_by_project.entry(project).or_default() += (end - effective_start).num_nanoseconds()?;
            previous = Some((end, project));
        }
    }

    // Assign leftover whole minutes to the largest fractional remainders.
    // This keeps their sum equal to the day's rounded-down tracked time.
    let remaining = elapsed_by_project.values().map(|nanos| nanos % NANOS_PER_MINUTE).sum::<i64>()
        / NANOS_PER_MINUTE;
    let mut ranked: Vec<_> = elapsed_by_project.into_iter().collect();
    ranked.sort_unstable_by_key(|&(project, nanos)| (std::cmp::Reverse(nanos % NANOS_PER_MINUTE), project));
    Some(ranked.into_iter().enumerate().filter_map(|(index, (project, nanos))| {
        let minutes = (nanos / NANOS_PER_MINUTE) as i32 + i32::from((index as i64) < remaining);
        (minutes > 0).then_some((project, minutes))
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holiday_import_keeps_only_the_selected_year_and_deduplicates_dates() -> Result<()> {
        let csv = b"Date,Name\n2026-10-02,Holiday\n2027-10-02,Holiday\n2026-10-02,Duplicate\n";
        let date = NaiveDate::from_ymd_opt(2026, 10, 2).context("Invalid test date")?;
        assert_eq!(read_holiday_dates(csv.as_slice(), 2026)?, BTreeSet::from([date]));
        assert!(read_holiday_dates(csv.as_slice(), 2028).is_err());
        Ok(())
    }

    #[test]
    fn october_eighth_reconciles_actual_target_and_launcher() -> Result<()> {
        let date = NaiveDate::parse_from_str("2026-10-08", "%Y-%m-%d")?;
        let mut entry = Entry { login: parse_time("10:10")?, logout: parse_time("19:20")?, breaks: 30, ..Entry::default() };
        entry.allocation_mut(1).minutes = 520;
        entry.validate()?;
        let totals = entry.totals(date, &WorkCalendar::default());
        assert_eq!((totals.actual, hours(totals.actual), signed_hours(totals.target_variance()), hours(totals.allocation_variance())),
            (520, "8.67".into(), "+0.67".into(), "0.00".into()));
        Ok(())
    }

    #[test]
    fn tracked_time_combines_overlaps_and_subtracts_gaps() -> Result<()> {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).context("Invalid test date")?;
        let timezone = chrono_tz::UTC;
        let bounds = reporting_day_bounds(date, timezone)?;
        let sessions = [(9, 11), (10, 12), (13, 17)].map(|(start, end)| (
            bounds.0 + chrono::TimeDelta::hours(start),
            bounds.0 + chrono::TimeDelta::hours(end),
        ));
        let tracked = TrackedTime::for_day(bounds, timezone, sessions.to_vec()).context("No tracked time")?;
        assert_eq!((tracked.minutes, tracked.breaks, tracked.additions), (420, 60, 0));
        Ok(())
    }

    #[test]
    fn tracked_time_preserves_minutes_on_both_sides_of_midnight() -> Result<()> {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).context("Invalid test date")?;
        let timezone = chrono_tz::Asia::Kolkata;
        let bounds = reporting_day_bounds(date, timezone)?;
        let hour = chrono::TimeDelta::hours(1);
        let session = (bounds.1 - hour, bounds.1 + hour);
        let first = TrackedTime::for_day(bounds, timezone, vec![session]).context("No time on first day")?;
        let next = date.succ_opt().context("Invalid test date")?;
        let second = TrackedTime::for_day(reporting_day_bounds(next, timezone)?, timezone, vec![session])
            .context("No time on second day")?;
        for tracked in [first, second] {
            let entry = Entry {
                login: Some(tracked.login), logout: Some(tracked.logout),
                breaks: tracked.breaks, additions: tracked.additions, ..Entry::default()
            };
            entry.validate()?;
            assert_eq!(entry.totals(date, &WorkCalendar::default()).actual, 60);
        }
        Ok(())
    }

    #[test]
    fn tracked_time_uses_elapsed_minutes_across_daylight_saving() -> Result<()> {
        let timezone = chrono_tz::America::New_York;
        let date = NaiveDate::from_ymd_opt(2026, 3, 8).context("Invalid test date")?;
        let bounds = reporting_day_bounds(date, timezone)?;
        let hours = chrono::TimeDelta::hours;
        let tracked = TrackedTime::for_day(bounds, timezone, vec![(bounds.0 + hours(1), bounds.0 + hours(3))])
            .context("No tracked time")?;
        assert_eq!((tracked.minutes, tracked.breaks), (120, 60));
        Ok(())
    }

    #[test]
    fn tracked_project_minutes_reconcile_to_the_day_total() -> Result<()> {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).context("Invalid test date")?;
        let bounds = reporting_day_bounds(date, chrono_tz::UTC)?;
        let time = |seconds| bounds.0 + chrono::TimeDelta::seconds(seconds);
        let sessions = [(2, time(0), time(100)), (3, time(110), time(190))];
        let mut allocations = tracked_project_minutes(bounds, sessions).context("Unallocatable time")?;
        allocations.sort_unstable();
        assert_eq!(allocations, [(2, 2), (3, 1)]);
        assert!(tracked_project_minutes(bounds, [(2, time(0), time(100)), (3, time(90), time(190))]).is_none());
        Ok(())
    }

    #[test]
    fn calendar_reduces_partial_leave_targets_and_hides_work_on_public_holidays() -> Result<()> {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).context("Invalid test date")?;
        let mut calendar = WorkCalendar { daily_target: 450, ..WorkCalendar::default() };
        let entry = Entry {
            login: parse_time("09:00")?, logout: parse_time("14:30")?,
            leave: Some(Leave::Sick), leave_minutes: Some(120), ..Entry::default()
        };
        entry.validate()?;
        let totals = entry.totals(date, &calendar);
        assert_eq!((totals.actual, totals.target), (330, 330));
        calendar.holidays.insert(date);
        let totals = entry.totals(date, &calendar);
        assert_eq!((totals.actual, totals.target, entry.status(date, &calendar)), (0, 0, "P"));
        Ok(())
    }
}
