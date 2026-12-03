use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use serde_json::{Value, json};

use super::{Provider, encode_tool_request, request_tool};
use crate::timesheet::{Entry, Leave, WorkCalendar};

pub(super) const NAME: &str = "get_month_records";
const REQUEST: &str = "Read the saved timesheet and leave records for the selected month.";
const CALL_ID_PLACEHOLDER: &str = "<provider-tool-call-id>";

pub(super) struct MonthRecords {
    content: String,
    project_refs: BTreeMap<usize, usize>,
}

impl MonthRecords {
    pub(super) fn new(
        calendar: &WorkCalendar,
        entries: &[(NaiveDate, Entry)],
        evidence_projects: impl Iterator<Item = usize>,
    ) -> Result<Self> {
        let project_refs: BTreeMap<_, _> = evidence_projects
            .chain(entries.iter().flat_map(|(_, entry)| {
                entry
                    .allocations
                    .iter()
                    .enumerate()
                    .filter_map(|(project, allocation)| allocation.is_filled().then_some(project))
            }))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .enumerate()
            .map(|(index, project)| (project, index + 1))
            .collect();
        let records: Vec<_> = entries
            .iter()
            .map(|(date, entry)| day_record(&project_refs, calendar, *date, entry))
            .collect();
        Ok(Self {
            content: serde_json::to_string(&records)?,
            project_refs,
        })
    }

    pub(super) fn project_ref(&self, project: usize) -> usize {
        self.project_refs[&project]
    }

    pub(super) fn messages(&self) -> [Value; 3] {
        [
            json!({ "role": "user", "content": REQUEST }),
            json!({ "role": "assistant", "tool_calls": [{
                "id": CALL_ID_PLACEHOLDER, "type": "function",
                "function": { "name": NAME, "arguments": "{}" }
            }] }),
            json!({ "role": "tool", "tool_call_id": CALL_ID_PLACEHOLDER, "content": self.content }),
        ]
    }
}

fn day_record(
    project_refs: &BTreeMap<usize, usize>,
    calendar: &WorkCalendar,
    date: NaiveDate,
    entry: &Entry,
) -> Value {
    let totals = entry.totals(date, calendar);
    let allocations: Vec<_> = entry
        .allocations
        .iter()
        .enumerate()
        .filter(|(_, allocation)| allocation.is_filled())
        .map(|(project, allocation)| {
            json!({
                "project_ref": project_refs[&project],
                "minutes": allocation.minutes,
                "activity": allocation.activity,
                "others": allocation.others
            })
        })
        .collect();
    let leave = calendar.leave(date, entry).map(|kind| {
        json!({
            "kind": kind,
            "full_day": calendar.is_full_day_leave(date, entry),
            "minutes": if kind == Leave::Public { None } else { entry.leave_minutes }
        })
    });
    json!({
        "date": date, "workday": calendar.is_workday(date), "leave": leave,
        "login": entry.login, "logout": entry.logout, "estimated_logout": entry.estimated_logout,
        "break_minutes": entry.breaks, "additional_minutes": entry.additions,
        "target_minutes": totals.target, "actual_minutes": totals.actual,
        "allocations": allocations
    })
}

pub(super) fn definition() -> Value {
    json!({ "type": "function", "function": {
        "name": NAME, "description": "Read the saved records for every date in the selected month.",
        "parameters": { "type": "object", "properties": {}, "additionalProperties": false }
    }})
}

pub(super) fn lookup_request(provider: &Provider) -> Result<String> {
    encode_tool_request(
        provider,
        json!({
            "model": provider.model(),
            "messages": [{ "role": "user", "content": REQUEST }],
            "tools": [definition()],
            "tool_choice": { "type": "function", "function": { "name": NAME } }
        }),
    )
}

pub(super) fn request_id(provider: &Provider, lookup: String) -> Result<String> {
    let (arguments, id) = request_tool(provider, lookup, NAME)?;
    ensure!(
        serde_json::from_str::<Value>(&arguments)? == json!({}),
        "The month records tool does not accept arguments."
    );
    id.filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
        .context("The AI provider did not return a valid month records tool call ID.")
}
