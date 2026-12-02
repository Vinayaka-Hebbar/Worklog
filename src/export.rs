use std::{fmt::Write as _, fs::OpenOptions, io::Write as _, path::{Path, PathBuf}};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use rust_xlsxwriter::{Format, Workbook};

use crate::timesheet::{Allocation, Entry, Project, WorkCalendar, hours, time_text};

#[derive(Clone, Copy)]
pub enum ExportFormat { Csv, Html, Xlsx }

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self { Self::Csv => "csv", Self::Html => "html", Self::Xlsx => "xlsx" }
    }
}

const BASE_COLUMNS: [&str; 10] = [
    "Date", "Login", "Logout", "Break (min)", "Additional (min)", "Actual (h)",
    "Target (h)", "Actual − target (h)", "Actual − allocated (h)", "Leave",
];

fn headers(projects: &[Project]) -> Vec<String> {
    BASE_COLUMNS.into_iter().map(str::to_owned).chain(projects.iter().flat_map(|project| {
        ["Hours", "Activity Description", "Others"].map(|field| format!("{} {field}", project.name))
    })).collect()
}

fn text_row(date: NaiveDate, entry: &Entry, projects: &[Project], calendar: &WorkCalendar) -> Vec<String> {
    let totals = entry.totals(date, calendar);
    let leave = calendar.leave(date, entry);
    let working = !calendar.is_full_day_leave(date, entry);
    let mut cells = vec![
        date.format("%d/%m/%Y").to_string(),
        time_text(entry.login.filter(|_| working)),
        time_text(entry.logout.filter(|_| working)),
        if working { entry.breaks.to_string() } else { String::new() },
        if working { entry.additions.to_string() } else { String::new() },
        hours(totals.actual),
        hours(totals.target),
        hours(totals.target_variance()),
        hours(totals.allocation_variance()),
        leave.map_or("", |leave| leave.code()).to_owned(),
    ];
    let empty = Allocation::default();
    for project in projects {
        let item = entry.allocations.get(project.id).unwrap_or(&empty);
        if working {
            cells.extend([hours(item.minutes), item.activity.clone(), item.others.clone()]);
        } else {
            cells.extend([String::new(), String::new(), String::new()]);
        }
    }
    cells
}

pub fn export_month(
    directory: &Path, month: NaiveDate, entries: &[(NaiveDate, Entry)], projects: &[Project],
    calendar: &WorkCalendar, format: ExportFormat,
) -> Result<PathBuf> {
    let title = format!("worklog-{}", month.format("%Y-%m"));
    let path = directory.join(format!("{title}.{}", format.extension()));
    let bytes = match format {
        ExportFormat::Csv => csv(entries, projects, calendar)?,
        ExportFormat::Html => html(&title, entries, projects, calendar)?.into_bytes(),
        ExportFormat::Xlsx => xlsx(entries, projects, calendar)?,
    };
    let mut file = OpenOptions::new().write(true).create_new(true).open(&path)
        .with_context(|| format!("Could not create {}. Choose an existing folder and an unused file name.", path.display()))?;
    if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error).with_context(|| format!("Could not write {}.", path.display()));
    }
    Ok(path)
}

fn csv(entries: &[(NaiveDate, Entry)], projects: &[Project], calendar: &WorkCalendar) -> Result<Vec<u8>> {
    let mut output = csv::Writer::from_writer(Vec::new());
    output.write_record(headers(projects).into_iter().map(csv_text))?;
    for (date, entry) in entries {
        let mut cells = text_row(*date, entry, projects, calendar);
        for project in 0..projects.len() {
            for field in [1, 2] {
                let cell = &mut cells[BASE_COLUMNS.len() + project * 3 + field];
                *cell = csv_text(std::mem::take(cell));
            }
        }
        output.write_record(cells)?;
    }
    Ok(output.into_inner()?)
}

fn csv_text(mut text: String) -> String {
    if text.starts_with(['\t', '\r', '\n']) || text.trim_start().starts_with(['=', '+', '-', '@']) {
        text.insert(0, '\'');
    }
    text
}

fn html_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn html(title: &str, entries: &[(NaiveDate, Entry)], projects: &[Project], calendar: &WorkCalendar) -> Result<String> {
    let mut output = String::from("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><style>body{font:13px system-ui;margin:20px}table{border-collapse:collapse}th,td{border:1px solid #bbb;padding:5px;white-space:pre-wrap}thead{display:table-header-group}tr{break-inside:avoid}@page{size:landscape}</style>");
    write!(output, "<title>{title}</title><h1>{title}</h1><table><thead><tr>")?;
    for title in headers(projects) { write!(output, "<th scope=\"col\">{}</th>", html_text(&title))?; }
    output.push_str("</tr></thead><tbody>");
    for (date, entry) in entries {
        output.push_str("<tr>");
        for cell in text_row(*date, entry, projects, calendar) {
            write!(output, "<td>{}</td>", html_text(&cell))?;
        }
        output.push_str("</tr>");
    }
    output.push_str("</tbody></table></html>");
    Ok(output)
}

fn xlsx(entries: &[(NaiveDate, Entry)], projects: &[Project], calendar: &WorkCalendar) -> Result<Vec<u8>> {
    anyhow::ensure!(BASE_COLUMNS.len() + projects.len() * 3 <= 16384, "There are too many project columns for XLSX.");
    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    let heading = Format::new().set_bold();
    let date_format = Format::new().set_num_format("dd/mm/yyyy");
    let time_format = Format::new().set_num_format("hh:mm");
    let hour_format = Format::new().set_num_format("0.00");
    let wrapped = Format::new().set_text_wrap();
    for (column, name) in headers(projects).into_iter().enumerate() {
        let column = column as u16;
        sheet.write_string_with_format(0, column, name.as_str(), &heading)?;
        let width = if column >= BASE_COLUMNS.len() as u16 && (column - BASE_COLUMNS.len() as u16) % 3 != 0 {
            36
        } else {
            name.chars().count().max(13) + 2
        };
        sheet.set_column_width(column, width as f64)?;
    }
    sheet.set_freeze_panes(1, 1)?;
    for (index, (date, entry)) in entries.iter().enumerate() {
        let row = index as u32 + 1;
        let totals = entry.totals(*date, calendar);
        sheet.write_date_with_format(row, 0, *date, &date_format)?;
        if let Some(leave) = calendar.leave(*date, entry) { sheet.write_string(row, 9, leave.code())?; }
        if !calendar.is_full_day_leave(*date, entry) {
            if let Some(login) = entry.login { sheet.write_time_with_format(row, 1, login, &time_format)?; }
            if let Some(logout) = entry.logout { sheet.write_time_with_format(row, 2, logout, &time_format)?; }
            sheet.write_number(row, 3, entry.breaks)?;
            sheet.write_number(row, 4, entry.additions)?;
            let empty = Allocation::default();
            for (index, project) in projects.iter().enumerate() {
                let item = entry.allocations.get(project.id).unwrap_or(&empty);
                let column = BASE_COLUMNS.len() as u16 + index as u16 * 3;
                sheet.write_number_with_format(row, column, f64::from(item.minutes) / 60.0, &hour_format)?;
                sheet.write_string_with_format(row, column + 1, &item.activity, &wrapped)?;
                sheet.write_string_with_format(row, column + 2, &item.others, &wrapped)?;
            }
        }
        for (column, minutes) in [(5, totals.actual), (6, totals.target), (7, totals.target_variance()), (8, totals.allocation_variance())] {
            sheet.write_number_with_format(row, column, f64::from(minutes) / 60.0, &hour_format)?;
        }
    }
    Ok(workbook.save_to_buffer()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timesheet::parse_time;

    #[test]
    fn october_twelfth_keeps_login_and_scout_description_in_their_columns() -> Result<()> {
        let date = NaiveDate::parse_from_str("2026-10-12", "%Y-%m-%d")?;
        let mut entry = Entry { login: parse_time("10:20")?, logout: parse_time("18:50")?, breaks: 30, ..Entry::default() };
        entry.allocation_mut(7).activity = "Improved signal list and file input UI.".into();
        let projects = [Project { id: 7, name: "Scout".into() }];
        let rows = [(date, entry)];
        let encoded = csv(&rows, &projects, &WorkCalendar::default())?;
        let mut reader = ::csv::Reader::from_reader(encoded.as_slice());
        let header = reader.headers()?.clone();
        let record = reader.records().next().context("Missing October 12")??;
        let cell = |name| header.iter().position(|column| column == name).and_then(|index| record.get(index));
        assert_eq!((cell("Login"), cell("Actual (h)"), cell("Scout Activity Description")),
            (Some("10:20"), Some("8.00"), Some("Improved signal list and file input UI.")));
        assert!(xlsx(&rows, &projects, &WorkCalendar::default())?.starts_with(b"PK"));
        Ok(())
    }
}
