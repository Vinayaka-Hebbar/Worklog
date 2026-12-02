use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::{GapInfo, Tz};
use serde::{Deserialize, Serialize};

pub const DAILY_TARGET: i32 = 480;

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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    pub login: Option<NaiveTime>,
    pub logout: Option<NaiveTime>,
    #[serde(default)]
    pub estimated_logout: bool,
    pub breaks: i32,
    pub additions: i32,
    pub allocations: Vec<Allocation>,
    pub leave: Option<Leave>,
}

impl Entry {
    pub fn allocation_mut(&mut self, project_id: usize) -> &mut Allocation {
        if self.allocations.len() <= project_id {
            self.allocations.resize_with(project_id + 1, Allocation::default);
        }
        &mut self.allocations[project_id]
    }

    pub fn validate(&self) -> Result<()> {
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

    pub fn totals(&self, date: NaiveDate) -> Totals {
        if self.leave.is_some() {
            return Totals::default();
        }
        let interval = self.login.zip(self.logout).map_or(0, |(from, to)| minutes_between(from, to));
        Totals {
            actual: interval - self.breaks + self.additions,
            target: if date.weekday().number_from_monday() <= 5 { DAILY_TARGET } else { 0 },
            allocated: self.allocations.iter().map(|item| item.minutes).sum(),
        }
    }

    pub fn status(&self, date: NaiveDate) -> &'static str {
        if let Some(leave) = self.leave {
            return leave.code();
        }
        if self.login.is_some() || self.additions > 0 {
            return if self.estimated_logout { "Estimated" } else { "Reported" };
        }
        if date.weekday().number_from_monday() > 5 { "Weekend" } else { "Open" }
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

pub fn month_totals(entries: &[(NaiveDate, Entry)]) -> Totals {
    entries.iter().fold(Totals::default(), |mut month, (date, entry)| {
        let day = entry.totals(*date);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn october_eighth_reconciles_actual_target_and_launcher() -> Result<()> {
        let date = NaiveDate::parse_from_str("2026-10-08", "%Y-%m-%d")?;
        let mut entry = Entry { login: parse_time("10:10")?, logout: parse_time("19:20")?, breaks: 30, ..Entry::default() };
        entry.allocation_mut(1).minutes = 520;
        entry.validate()?;
        let totals = entry.totals(date);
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
            assert_eq!(entry.totals(date).actual, 60);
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
}
