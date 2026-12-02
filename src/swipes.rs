use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use chrono::{Duration, NaiveDate, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};

use crate::timesheet::{Entry, WorkCalendar};

#[derive(Clone)]
pub struct Mapping {
    pub date: String,
    pub time: String,
    pub date_format: String,
    pub floor_to_ten: bool,
    pub break_minutes: i32,
    pub estimate_missing_logout: bool,
    pub calendar: WorkCalendar,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SwipeEvidence {
    pub row: usize,
    pub date: String,
    pub time: String,
}

#[derive(Clone)]
pub struct SwipeDay {
    pub date: NaiveDate,
    pub entry: Option<Entry>,
    pub evidence: Vec<SwipeEvidence>,
    pub note: String,
}

pub fn read(path: &Path, mapping: &Mapping) -> Result<Vec<SwipeDay>> {
    ensure!((0..=180).contains(&mapping.break_minutes), "Use a break from 0 to 180 minutes.");
    let mut csv = csv::ReaderBuilder::new().trim(csv::Trim::All).from_path(path)?;
    let headers = csv.headers()?;
    let column = |name: &str| headers.iter().position(|header| header.eq_ignore_ascii_case(name))
        .with_context(|| format!("Missing CSV column {name}."));
    let (date_col, time_col) = (column(&mapping.date)?, column(&mapping.time)?);
    ensure!(date_col != time_col, "Choose separate date and time columns.");
    let mut groups = BTreeMap::<NaiveDate, Vec<(NaiveTime, SwipeEvidence)>>::new();
    for (index, record) in csv.records().enumerate() {
        let record = record?;
        let row = index + 2;
        let date_text = &record[date_col];
        let time_text = &record[time_col];
        let date = NaiveDate::parse_from_str(date_text, &mapping.date_format)
            .with_context(|| format!("Row {row} has an invalid date ({date_text})."))?;
        let time = NaiveTime::parse_from_str(time_text, "%H:%M:%S")
            .or_else(|_| NaiveTime::parse_from_str(time_text, "%H:%M"))
            .with_context(|| format!("Row {row} has an invalid swipe time ({time_text})."))?;
        groups.entry(date).or_default().push((time, SwipeEvidence {
            row, date: date_text.into(), time: time_text.into(),
        }));
    }
    groups.into_iter().map(|(date, mut events)| {
        events.sort_by_key(|(time, _)| *time);
        let mut times: Vec<_> = events.iter().map(|(time, _)| *time).collect();
        times.dedup();
        let duplicates = times.len() < events.len();
        if mapping.floor_to_ten {
            for time in &mut times {
                *time = floor(*time)?;
            }
        } else {
            for time in &mut times {
                *time = time.with_second(0).context("Invalid swipe time.")?;
            }
        }
        let login = times.first().copied().context("Missing swipe.")?;
        let mut note = String::new();
        if duplicates { note.push_str("Duplicate swipe. "); }
        let (logout, estimated) = match times.as_slice() {
            [_] if mapping.estimate_missing_logout && mapping.calendar.is_office_day(date) => {
                let (logout, days) = login.overflowing_add_signed(Duration::minutes(i64::from(mapping.calendar.daily_target + mapping.break_minutes)));
                if days == 0 {
                    note.push_str(&format!("Estimated logout using a {}-minute work target. ", mapping.calendar.daily_target));
                    (Some(logout), true)
                } else {
                    note.push_str("Missing logout. The estimate crosses midnight. ");
                    (None, false)
                }
            }
            [_] => { note.push_str("Missing logout. "); (None, false) }
            _ => {
                if times.len() > 2 { note.push_str("Uses the first and last swipe. "); }
                (times.last().copied(), false)
            }
        };
        let entry = logout.and_then(|logout| {
            let worked = (logout - login).num_minutes() - i64::from(mapping.break_minutes);
            if !(1..=16 * 60).contains(&worked) {
                note.push_str("Implausible interval. ");
                return None;
            }
            Some(Entry {
                login: Some(login), logout: Some(logout), breaks: mapping.break_minutes,
                estimated_logout: estimated, ..Entry::default()
            })
        });
        let evidence = events.into_iter().map(|(_, evidence)| evidence).collect();
        Ok(SwipeDay { date, entry, evidence, note })
    }).collect()
}

fn floor(time: NaiveTime) -> Result<NaiveTime> {
    NaiveTime::from_hms_opt(time.hour(), time.minute() / 10 * 10, 0).context("Invalid rounded swipe time.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floors_each_timestamp_without_rounding_up() -> Result<()> {
        assert_eq!(floor(NaiveTime::parse_from_str("11:22", "%H:%M")?)?.format("%H:%M").to_string(), "11:20");
        assert_eq!(floor(NaiveTime::parse_from_str("19:52", "%H:%M")?)?.format("%H:%M").to_string(), "19:50");
        Ok(())
    }
}
