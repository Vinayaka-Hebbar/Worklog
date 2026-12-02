use std::{path::PathBuf, sync::Arc};

use anyhow::Context as _;
use gpui_kit::component::WindowExt as _;

use super::*;
use crate::{
    export::{ExportFormat, export_month},
    timesheet::{WorkCalendar, hours, month_totals},
};

const FORMATS: [ExportFormat; 3] = [ExportFormat::Xlsx, ExportFormat::Csv, ExportFormat::Html];

struct ExportDialog {
    month: NaiveDate,
    entries: Arc<[(NaiveDate, Entry)]>,
    projects: Arc<[Project]>,
    calendar: WorkCalendar,
    format: Choice,
    folder: Entity<InputState>,
    busy: bool,
    dismissed: bool,
    error: Option<String>,
    _format_subscription: Subscription,
}

impl Desktop {
    pub(super) fn open_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let directory = directories::UserDirs::new()
            .and_then(|dirs| dirs.download_dir().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        let month = self.month;
        let entries = Arc::from(self.days.clone());
        let projects = Arc::from(self.projects.clone());
        let content = cx.new(|cx| {
            let format = choice(vec!["Excel workbook (.xlsx)", "CSV spreadsheet (.csv)", "Printable report (.html)"], window, cx);
            let subscription = cx.subscribe(&format, |_, _, _: &SelectEvent<Vec<SharedString>>, cx| cx.notify());
            ExportDialog {
                month, entries, projects, format, calendar: self.profile.calendar.clone(),
                folder: input(&directory.to_string_lossy(), window, cx),
                busy: false, dismissed: false, error: None, _format_subscription: subscription,
            }
        });
        window.open_dialog(cx, move |dialog, _, _| {
            let view = content.downgrade();
            dialog.title("Export timesheet").width(px(480.)).child(content.clone())
                .on_close(move |_, _, cx| {
                    let _ = view.update(cx, |view, _| view.dismissed = true);
                })
        });
    }
}

impl ExportDialog {
    fn format(&self, cx: &App) -> ExportFormat {
        FORMATS.get(selected_index(&self.format, cx)).copied().unwrap_or(ExportFormat::Xlsx)
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select export folder".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = result.await.context("Folder picker closed unexpectedly.").and_then(|result| result);
            let _ = view.update_in(cx, |view, window, cx| {
                match result {
                    Ok(Some(paths)) => if let Some(path) = paths.first() {
                        view.folder.update(cx, |field, cx| field.set_value(path.to_string_lossy().into_owned(), window, cx));
                        view.error = None;
                    },
                    Ok(None) => {}
                    Err(error) => view.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        }).detach();
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy { return; }
        let folder = self.folder.read(cx).value();
        if folder.trim().is_empty() {
            self.error = Some("Choose a destination folder.".into());
            cx.notify();
            return;
        }
        let folder = PathBuf::from(folder.trim());
        let (month, format) = (self.month, self.format(cx));
        let (entries, projects) = (self.entries.clone(), self.projects.clone());
        let calendar = self.calendar.clone();
        self.busy = true;
        self.error = None;
        cx.notify();
        let export = cx.background_spawn(async move { export_month(&folder, month, &entries, &projects, &calendar, format) });
        cx.spawn_in(window, async move |view, cx| {
            let result = export.await;
            let _ = view.update_in(cx, |view, window, cx| {
                if view.dismissed {
                    return;
                }
                view.busy = false;
                match result {
                    Ok(path) => {
                        let path = std::path::absolute(&path).unwrap_or(path);
                        window.close_dialog(cx);
                        cx.reveal_path(&path);
                    }
                    Err(error) => {
                        view.error = Some(format!("{error:#}"));
                        cx.notify();
                    }
                }
            });
        }).detach();
    }
}

impl Render for ExportDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let totals = month_totals(&self.entries, &self.calendar);
        let remaining = self.entries.iter().filter(|(date, entry)| entry.totals(*date, &self.calendar).allocation_variance() != 0).count();
        let file = format!("worklog-{}.{}", self.month.format("%Y-%m"), self.format(cx).extension());
        let theme = cx.theme();
        v_flex().gap_3().text_size(px(13.))
            .child(v_flex().gap_2().rounded(px(5.)).p_3().bg(theme.secondary).border_1().border_color(theme.border)
                .child(h_flex().gap_2()
                    .child(Icon::new(IconName::Calendar).small().text_color(theme.primary))
                    .child(div().font_semibold().child(self.month.format("%B %Y").to_string())))
                .child(h_flex().gap_2().text_size(px(12.)).text_color(theme.muted_foreground)
                    .child(format!("{} days", self.entries.len()))
                    .child("·").child(format!("{} h reported", hours(totals.actual)))
                    .child("·").child(format!("{} h target", hours(totals.target)))))
            .when(remaining > 0, |body| body.child(div().text_size(px(12.)).text_color(theme.muted_foreground)
                .child(format!("Allocation differences on {remaining} {}.", if remaining == 1 { "day" } else { "days" }))))
            .child(v_flex().gap_1()
                .child(div().font_semibold().child("File format"))
                .child(select(&self.format).w_full().accessibility_label("File format").disabled(self.busy)))
            .child(v_flex().gap_1()
                .child(div().font_semibold().child("Destination folder"))
                .child(h_flex().gap_2()
                    .child(div().flex_1().min_w_0().child(control_input(&self.folder).aria_label("Destination folder").disabled(self.busy)))
                    .child(command_button("browse-export-folder").flex_shrink_0().icon(IconName::Folder)
                        .label("Browse…").disabled(self.busy)
                        .on_click(cx.listener(|view, _, window, cx| view.browse(window, cx)))))
                .child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(file)))
            .when_some(self.error.as_ref(), |body, error| body.child(
                div().text_size(px(12.)).text_color(theme.danger).child(error.clone())
            ))
            .child(h_flex().justify_end().gap_2().pt_3().border_t_1().border_color(theme.border)
                .child(command_button("cancel-export").label(if self.busy { "Close" } else { "Cancel" })
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.dismissed = true;
                        window.close_dialog(cx);
                    })))
                .child(command_button("start-export").primary().icon(IconName::Download)
                    .label(if self.busy { "Exporting" } else { "Export" }).loading(self.busy).disabled(self.busy)
                    .on_click(cx.listener(|view, _, window, cx| view.export(window, cx)))))
    }
}
