use anyhow::{Context, Result, ensure};
use chrono::{Datelike, NaiveDate, NaiveTime, Timelike};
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
}
