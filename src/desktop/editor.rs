use anyhow::{Context as _, Result};
use chrono::Timelike as _;
use gpui_kit::component::{
    WindowExt as _, checkbox::Checkbox, input::InputEvent, scroll::ScrollableElement,
};

use super::*;
use crate::timesheet::{
    Allocation, TrackedTime, hours, month_totals, parse_time, reporting_day_bounds, signed_hours,
    time_text, tracked_project_minutes,
};

const GRID_HEADER_HEIGHT: Pixels = px(26.);
const GRID_SCROLLBAR_WIDTH: Pixels = px(12.);

#[derive(Clone, Copy)]
enum DayReview {
    Draft,
    Unallocated,
    Overallocated,
    Estimated,
}

impl DayReview {
    fn label(self) -> &'static str {
        match self {
            Self::Draft => "Draft ready",
            Self::Unallocated => "Unallocated time",
            Self::Overallocated => "Overallocated time",
            Self::Estimated => "Estimated logout",
        }
    }

    fn appearance(self, cx: &App) -> (IconName, Hsla) {
        let theme = cx.theme();
        match self {
            Self::Draft => (IconName::Sparkles, theme.success),
            Self::Unallocated => (IconName::TriangleAlert, theme.warning),
            Self::Overallocated => (IconName::TriangleAlert, theme.danger),
            Self::Estimated => (IconName::Clock, theme.primary),
        }
    }
}

pub(super) struct Editor {
    timing: [Entity<InputState>; 4],
    projects: Vec<AllocationFields>,
    _minute_subscriptions: Vec<Subscription>,
    baseline: Vec<SharedString>,
    tracked_timing: bool,
}

struct AllocationFields {
    id: usize,
    name: String,
    shown: bool,
    minutes: Entity<InputState>,
    activity: Entity<TextareaState>,
    others: Entity<TextareaState>,
}

#[derive(Clone)]
struct TrackedAllocation {
    project: usize,
    name: String,
    minutes: Option<i32>,
    activity: Option<String>,
}

impl Editor {
    pub(super) fn new(projects: &[Project], window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        Self::from_entry(&Entry::default(), projects, window, cx)
    }

    fn from_entry(entry: &Entry, projects: &[Project], window: &mut Window, cx: &mut Context<Desktop>) -> Self {
        let timing = [
            input(&time_text(entry.login), window, cx),
            input(&time_text(entry.logout), window, cx),
            input(&entry.breaks.to_string(), window, cx),
            input(&entry.additions.to_string(), window, cx),
        ];
        let empty = Allocation::default();
        let projects: Vec<_> = projects.iter().map(|project| {
            let allocation = entry.allocations.get(project.id).unwrap_or(&empty);
            AllocationFields {
                id: project.id, name: project.name.clone(),
                shown: allocation.is_filled(),
                minutes: input(&allocation.minutes.to_string(), window, cx),
                activity: textarea(&allocation.activity, window, cx),
                others: textarea(&allocation.others, window, cx),
            }
        }).collect();
        let minute_subscriptions = timing.iter().chain(projects.iter().map(|fields| &fields.minutes))
            .map(|input| cx.subscribe(input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }))
            .collect();
        let mut editor = Self { timing, projects, _minute_subscriptions: minute_subscriptions, baseline: vec![], tracked_timing: false };
        editor.baseline = editor.values(cx);
        editor
    }

    fn values(&self, cx: &App) -> Vec<SharedString> {
        self.timing.iter().map(|input| input.read(cx).value())
            .chain(self.projects.iter().flat_map(|project| [
                project.minutes.read(cx).value(),
                project.activity.read(cx).value(),
                project.others.read(cx).value(),
            ])).collect()
    }

    pub(super) fn dirty(&self, cx: &App) -> bool { self.tracked_timing || self.values(cx) != self.baseline }

    fn read(&self, existing: &Entry, cx: &App) -> Result<Entry> {
        let mut entry = existing.clone();
        entry.login = parse_time(self.timing[0].read(cx).value().as_ref())?;
        entry.logout = parse_time(self.timing[1].read(cx).value().as_ref())?;
        if self.tracked_timing || entry.logout != existing.logout { entry.estimated_logout = false; }
        entry.breaks = integer(&self.timing[2], "Break", cx)?;
        entry.additions = integer(&self.timing[3], "Additional", cx)?;
        for fields in &self.projects {
            let allocation = entry.allocation_mut(fields.id);
            allocation.minutes = integer(&fields.minutes, &fields.name, cx)?;
            allocation.activity = fields.activity.read(cx).value().to_string();
            allocation.others = fields.others.read(cx).value().to_string();
        }
        entry.validate()?;
        Ok(entry)
    }

    fn tracked_allocations(
        &self,
        project_minutes: Vec<(usize, i32)>,
        sessions: &[Punch],
        tracked_minutes: i32,
        cx: &App,
    ) -> Result<Vec<TrackedAllocation>> {
        let mut changes = Vec::new();
        let mut total = 0_i64;
        for fields in &self.projects {
            let current_minutes = integer(&fields.minutes, &fields.name, cx)?;
            let minutes = project_minutes.iter().find(|(project, _)| *project == fields.id)
                .and_then(|(_, minutes)| (current_minutes == 0).then_some(*minutes));
            anyhow::ensure!(current_minutes >= 0, "Use nonnegative allocation minutes.");
            total += i64::from(minutes.unwrap_or(current_minutes));
            let activity = if fields.activity.read(cx).value().trim().is_empty() {
                let titles: std::collections::BTreeSet<_> = sessions.iter()
                    .filter(|session| session.project == fields.id)
                    .filter_map(|session| session.task_title.as_deref())
                    .filter(|title| !title.trim().is_empty())
                    .collect();
                (!titles.is_empty()).then(|| titles.into_iter().collect::<Vec<_>>().join("\n"))
            } else {
                None
            };
            if minutes.is_some() || activity.is_some() {
                changes.push(TrackedAllocation { project: fields.id, name: fields.name.clone(), minutes, activity });
            }
        }
        anyhow::ensure!(total <= i64::from(tracked_minutes), "Existing allocations and tracked project minutes exceed the tracked total.");
        Ok(changes)
    }
}

fn integer(field: &Entity<InputState>, label: &str, cx: &App) -> Result<i32> {
    let value = field.read(cx).value();
    if value.trim().is_empty() { return Ok(0); }
    value.trim().parse().with_context(|| format!("{label} needs a whole number of minutes."))
}

pub(super) fn time_entry_field(
    label: &'static str,
    input: &Entity<InputState>,
    timezone: chrono_tz::Tz,
) -> impl IntoElement {
    let picker_label = format!("Choose {} time", label.to_lowercase());
    let value = input.clone();
    field(label, h_flex().w_full().gap_1()
        .child(div().flex_1().min_w_0().child(control_input(input).aria_label(label)))
        .child(toolbar_icon_button(label, IconName::Clock, picker_label)
            .on_click(move |_, window, cx| {
                let time = parse_time(&value.read(cx).value()).ok().flatten()
                    .unwrap_or_else(|| Utc::now().with_timezone(&timezone).time());
                let hour = choice((0..24).map(|hour| format!("{hour:02}")).collect(), window, cx);
                let minute = choice((0..60).map(|minute| format!("{minute:02}")).collect(), window, cx);
                for (choice, row) in [(&hour, time.hour()), (&minute, time.minute())] {
                    choice.update(cx, |state, cx| {
                        state.set_selected_index(Some(IndexPath { row: row as usize, ..IndexPath::default() }), window, cx);
                    });
                }
                let value = value.clone();
                window.open_dialog(cx, move |dialog, _, _| {
                    let (hour, minute, value) = (hour.clone(), minute.clone(), value.clone());
                    dialog.title(format!("{label} time")).width(px(300.))
                        .child(h_flex().gap_2()
                            .child(field("Hour (24-hour)", fixed_width_select(&hour, px(116.), "Hour")))
                            .child(field("Minute", fixed_width_select(&minute, px(100.), "Minute"))))
                        .footer(super::modules::confirm_footer("Set time"))
                        .on_ok(move |_, window, cx| {
                            let hour = selected_index(&hour, cx);
                            let minute = selected_index(&minute, cx);
                            value.update(cx, |state, cx| {
                                state.set_value(format!("{hour:02}:{minute:02}"), window, cx);
                            });
                            true
                        })
                });
            })))
}

impl Desktop {
    fn selected_entry(&self) -> Entry {
        self.days.iter().find(|(date, _)| *date == self.selected)
            .map(|(_, entry)| entry.clone()).unwrap_or_default()
    }

    pub(super) fn load_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor = Editor::from_entry(&self.selected_entry(), &self.projects, window, cx);
        self.inspector_scroll = ScrollHandle::new();
    }

    fn save_entry(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let existing = self.selected_entry();
        if self.profile.calendar.is_full_day_leave(self.selected, &existing) {
            self.report(Err(anyhow::anyhow!("Remove leave before editing this day.")), "", cx);
            return;
        }
        let result = self.editor.read(&existing, cx).and_then(|entry| {
            let requeued = self.store.save_entry(self.selected, &entry)?;
            self.reload(cx)?;
            self.editor.baseline = self.editor.values(cx);
            self.editor.tracked_timing = false;
            Ok(requeued)
        });
        let mut message = format!("Saved {}.", self.selected.format("%d %B"));
        if result.as_ref().is_ok_and(|count| *count > 0) {
            message.push_str(" Removed project drafts returned to review.");
        }
        self.report(result.map(|_| ()), message, cx);
    }

    fn review_tracked_time(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let date = self.selected;
        let timezone = self.profile.timezone;
        let tracked = reporting_day_bounds(date, timezone).and_then(|bounds| {
            let sessions: Vec<_> = self.store.closed_punches_between(bounds.0, bounds.1)?.into_iter()
                .filter(|session| session.end.is_some_and(|end| session.start.max(bounds.0) < end.min(bounds.1)))
                .collect();
            let intervals = sessions.iter().filter_map(|session| session.end.map(|end| (session.start, end)));
            let tracked = TrackedTime::for_day(bounds, timezone, intervals.collect())
                .context("No completed punch sessions total a full minute on this day.")?;
            let project_intervals = sessions.iter()
                .filter_map(|session| session.end.map(|end| (session.project, session.start, end)));
            let allocations = tracked_project_minutes(bounds, project_intervals)
                .context("Overlapping punches for different projects need manual allocation.")
                .and_then(|minutes| self.editor.tracked_allocations(minutes, &sessions, tracked.minutes, cx));
            Ok((tracked, allocations))
        });
        let (tracked, allocations) = match tracked {
            Ok(tracked) => tracked,
            Err(error) => {
                self.report(Err(error), "", cx);
                return;
            }
        };
        let fields = self.editor.timing.clone();
        let before = fields.each_ref().map(|field| field.read(cx).value());
        let after = [
            time_text(Some(tracked.login)), time_text(Some(tracked.logout)),
            tracked.breaks.to_string(), tracked.additions.to_string(),
        ];
        let (allocations, allocation_error) = match allocations {
            Ok(allocations) => (allocations, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        let apply_allocations = cx.new(|_| false);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let labels = ["Login", "Logout", "Break (min)", "Additional (min)"];
            let cells = labels.into_iter().zip(before.iter().zip(&after)).map(|(label, (old, new))| {
                h_flex().gap_2().child(div().flex_1().child(label))
                    .child(div().w_20().child(if old.is_empty() { "—".into() } else { old.clone() }))
                    .child(div().w_20().font_semibold().child(new.clone()))
            });
            let (fields, after, view) = (fields.clone(), after.clone(), view.clone());
            let allocation_rows = allocations.iter().map(|allocation| {
                v_flex().gap_1()
                    .child(div().font_semibold().child(allocation.name.clone()))
                    .when_some(allocation.minutes, |row, minutes| row.child(format!("{minutes} min")))
                    .when_some(allocation.activity.clone(), |row, activity| row.child(div().whitespace_normal().child(activity)))
            });
            let (selection, apply_allocations, allocations) =
                (apply_allocations.clone(), apply_allocations.clone(), allocations.clone());
            dialog.title(format!("Tracked time · {}", date.format("%d %B"))).width(px(460.))
                .child(v_flex().id("tracked-time-preview").max_h(px(360.)).overflow_y_scrollbar().gap_3()
                    .child(format!("{} min tracked across {} completed sessions", tracked.minutes, tracked.sessions))
                    .child(v_flex().gap_2()
                        .child(h_flex().gap_2().text_xs().text_color(cx.theme().muted_foreground)
                            .child(div().flex_1().child("Field"))
                            .child(div().w_20().child("Current"))
                            .child(div().w_20().child("From punches")))
                        .children(cells))
                    .when_some(allocation_error.clone(), |body, error| body.child(div().text_sm().child(error)))
                    .when(!allocations.is_empty(), |body| body
                        .child(Checkbox::new("apply-tracked-allocations")
                            .label("Fill empty project fields from punches")
                            .checked(*selection.read(cx))
                            .on_click(move |checked, window, cx| {
                                selection.update(cx, |enabled, _| *enabled = *checked);
                                window.refresh();
                            }))
                        .child(v_flex().gap_2().text_sm().children(allocation_rows)))
                    .child(div().text_sm().child("Use these values to replace the timing fields. Save the entry to report the time.")))
                .footer(super::modules::confirm_footer("Use tracked time"))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        if this.selected != date || this.profile.calendar.is_full_day_leave(date, &this.selected_entry()) {
                            return false;
                        }
                        for (field, value) in fields.iter().zip(&after) {
                            field.update(cx, |state, cx| state.set_value(value.clone(), window, cx));
                        }
                        if *apply_allocations.read(cx) {
                            for allocation in &allocations {
                                let Some(fields) = this.editor.projects.iter_mut().find(|fields| fields.id == allocation.project) else { continue; };
                                if let Some(minutes) = allocation.minutes {
                                    fields.minutes.update(cx, |state, cx| state.set_value(minutes.to_string(), window, cx));
                                }
                                if let Some(activity) = &allocation.activity {
                                    fields.activity.update(cx, |state, cx| state.set_value(activity.clone(), window, cx));
                                }
                                fields.shown = true;
                            }
                        }
                        this.editor.tracked_timing = true;
                        this.report(Ok(()), "Tracked time filled. Save the entry to report it.", cx)
                    }).unwrap_or(false)
                })
        });
    }

    fn visible_days(&self, cx: &App) -> impl Iterator<Item = &(NaiveDate, Entry)> {
        let status = selected_index(&self.status_filter, cx);
        let project = selected_index(&self.project_filter, cx).checked_sub(1).and_then(|index| self.projects.get(index)).map(|project| project.id);
        self.days.iter().filter(move |(date, entry)| {
            let calendar = &self.profile.calendar;
            let on_leave = calendar.leave(*date, entry).is_some();
            let matches_status = match status {
                1 => calendar.is_workday(*date) && !calendar.is_full_day_leave(*date, entry),
                2 => on_leave,
                3 => self.day_review(*date, entry).is_some(),
                _ => true,
            };
            matches_status && project.is_none_or(|id| !calendar.is_full_day_leave(*date, entry) && entry.allocations.get(id).is_some_and(Allocation::is_filled))
        })
    }

    fn day_review(&self, date: NaiveDate, entry: &Entry) -> Option<DayReview> {
        if self.profile.calendar.is_full_day_leave(date, entry) {
            return None;
        }
        if self.drafts.iter().any(|draft| draft.draft.work_date == date) {
            return Some(DayReview::Draft);
        }
        match entry.totals(date, &self.profile.calendar).allocation_variance().cmp(&0) {
            std::cmp::Ordering::Greater => Some(DayReview::Unallocated),
            std::cmp::Ordering::Less => Some(DayReview::Overallocated),
            std::cmp::Ordering::Equal if entry.estimated_logout => Some(DayReview::Estimated),
            std::cmp::Ordering::Equal => None,
        }
    }

    fn step_day(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let dates: Vec<_> = self.visible_days(cx).map(|(day, _)| *day).collect();
        let index = if backwards {
            dates.iter().rposition(|date| *date < self.selected)
        } else {
            dates.iter().position(|date| *date > self.selected)
        };
        if let Some(index) = index
            && self.open_date(dates[index], window, cx) {
            self.grid_scroll.scroll_to_item(index);
        }
    }

    pub(super) fn timesheet(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let totals = month_totals(&self.days, &self.profile.calendar);
        let unallocated: i64 = self.days.iter()
            .map(|(date, entry)| i64::from(entry.totals(*date, &self.profile.calendar).allocation_variance().max(0)))
            .sum();
        let metrics = [
            ("Actual hours", hours(totals.actual)),
            ("Target hours", hours(totals.target)),
            ("Actual − target", signed_hours(totals.target_variance())),
            ("Unallocated hours", format!("{:.2}", unallocated as f64 / 60.0)),
        ];
        let can_show_inspector = self.workspace_width(window) >= px(820.);
        let show_inspector = self.show_inspector && can_show_inspector;
        let dates: Vec<_> = self.visible_days(cx).collect();
        let metrics = h_flex().w_full().flex_shrink_0().bg(cx.theme().secondary)
            .border_b_1().border_color(cx.theme().border)
            .children(metrics.into_iter().enumerate().map(|(index, (label, value))| {
                h_flex().flex_1().h(rems(3.5)).gap_3().min_w_0()
                    .when(index > 0, |item| item.child(div().h_8().w(px(1.)).bg(cx.theme().border)))
                    .when(index == 0, |item| item.pl_3())
                    .child(v_flex().gap_1().min_w_0()
                        .child(div().text_xs().truncate().text_color(cx.theme().muted_foreground).child(label))
                        .child(div().text_size(px(17.)).font_semibold().child(format!("{value} h"))))
            }));
        let min_columns_width = if self.detail_columns { 810. } else { 510. };
        let rows = div().id("days-scroll").flex_1().min_h_0().w_full()
            .bg(cx.theme().background).overflow_y_scroll().track_scroll(&self.grid_scroll)
            .track_focus(&self.grid_focus).tab_index(0).key_context("WorklogGrid")
            .on_action(cx.listener(|view, _: &PreviousDay, window, cx| view.step_day(true, window, cx)))
            .on_action(cx.listener(|view, _: &NextDay, window, cx| view.step_day(false, window, cx)))
            .when(dates.is_empty(), |grid| grid.child(div().p_4().child("No days match these filters.")))
            .children(dates.into_iter().map(|entry| self.table_row(Some(entry), cx)));
        let grid = v_flex().flex_1().h_full().min_w_0().min_h_0()
            .child(h_flex().w_full().min_h(px(46.)).flex_wrap().gap_2().px_2().py_1().flex_shrink_0()
                .border_b_1().border_color(cx.theme().border)
                .child(h_flex().gap_1().flex_shrink_0()
                    .child(Button::new("previous-month").xsmall().ghost().icon(IconName::ChevronLeft).tooltip("Previous month")
                        .on_click(cx.listener(|this, _, window, cx| this.change_month(-1, window, cx))))
                    .child(div().text_size(px(13.)).font_semibold().child(self.month.format("%B %Y").to_string()))
                    .child(Button::new("next-month").xsmall().ghost().icon(IconName::ChevronRight).tooltip("Next month")
                        .on_click(cx.listener(|this, _, window, cx| this.change_month(1, window, cx)))))
                .child(h_flex().gap_2().ml_auto().flex_shrink_0()
                    .child(fixed_width_select(&self.status_filter, px(116.), "Filter by day status"))
                    .child(fixed_width_select(&self.project_filter, px(116.), "Filter by project"))
                    .child(command_button("leave").icon(IconName::Calendar).label("Record leave…")
                        .on_click(cx.listener(|view, _, window, cx| view.open_leave(window, cx))))
                    .child(toolbar_icon_button("export", IconName::Download, "Export timesheet…")
                        .text_color(cx.theme().primary)
                        .on_click(cx.listener(|view, _, window, cx| view.open_export(window, cx))))))
            .child(h_flex().flex_1().min_h_0().min_w_0().items_stretch()
                .child(div().id("timesheet-columns-scroll").flex_1().min_h_0().min_w_0().overflow_x_scrollbar()
                    .child(v_flex().h_full().w_full().min_w(px(min_columns_width))
                        .child(self.table_row(None, cx))
                        .child(rows)))
                .child(v_flex().w(GRID_SCROLLBAR_WIDTH).flex_shrink_0().bg(cx.theme().scrollbar)
                    .child(div().h(GRID_HEADER_HEIGHT).flex_shrink_0().bg(cx.theme().table_head)
                        .border_b_1().border_color(cx.theme().table_row_border))
                    .child(div().relative().flex_1().min_h_0()
                        .border_l_1().border_color(cx.theme().table_row_border)
                        .vertical_scrollbar(&self.grid_scroll))))
            .child(h_flex().gap_2().px_2().h_9().flex_shrink_0().border_t_1().border_color(cx.theme().border)
                .child(command_button("month-fill").ghost().icon(IconName::Sparkles).label("Fill month with AI…")
                    .on_click(cx.listener(|view, _, window, cx| view.open_month_fill(window, cx))))
                .child(command_button("import-swipes").ghost().label("Import swipes…")
                    .on_click(cx.listener(|view, _, window, cx| view.open_swipes(window, cx))))
                .child(command_button("detail-columns").ghost().selected(self.detail_columns).label("Columns")
                    .on_click(cx.listener(|view, _, _, cx| { view.detail_columns = !view.detail_columns; cx.notify(); })))
                .when(can_show_inspector, |bar| bar.child(
                    command_button("inspector-visibility").ghost().label(if show_inspector { "Hide details" } else { "Show details" })
                        .on_click(cx.listener(|view, _, _, cx| { view.show_inspector = !view.show_inspector; cx.notify(); }))
                ))
                .when(!show_inspector, |bar| bar.child(
                    command_button("edit-day").label("Edit day…")
                        .on_click(cx.listener(|view, _, window, cx| view.open_inspector(window, cx)))
                )));
        v_flex().id("timesheet").key_context("WorklogTimesheet").flex_1().min_h_0()
            .on_action(cx.listener(|view, _: &SaveEntry, window, cx| view.save_entry(window, cx)))
            .child(metrics)
            .child(h_flex().flex_1().min_h_0().items_start()
                .child(grid)
                .when(show_inspector, |content| content.child(self.inspector(window, cx))))
    }

    fn table_row(&self, entry: Option<&(NaiveDate, Entry)>, cx: &mut Context<Self>) -> AnyElement {
        let review = entry.and_then(|(date, entry)| self.day_review(*date, entry));
        let review_icon = review.map(|review| review.appearance(cx));
        let calendar = &self.profile.calendar;
        let leave = entry.and_then(|(date, entry)| calendar.leave(*date, entry));
        let full_leave = entry.is_some_and(|(date, entry)| calendar.is_full_day_leave(*date, entry));
        let mut labels = match entry {
            Some((date, entry)) => {
                let totals = entry.totals(*date, calendar);
                let show_times = !full_leave;
                let projects = if show_times { self.projects.iter()
                    .filter(|project| entry.allocations.get(project.id).is_some_and(Allocation::is_filled))
                    .map(|project| project.name.as_str()).collect::<Vec<_>>().join(", ")
                } else { String::new() };
                vec![
                    date.format("%d %a").to_string(), projects,
                    time_text(entry.login.filter(|_| show_times)), time_text(entry.logout.filter(|_| show_times)),
                    hours(totals.actual), hours(totals.target), signed_hours(totals.allocation_variance()),
                ]
            }
            None => ["Day", "Project", "Login", "Logout", "Actual", "Target", "Project Δ"].map(str::to_owned).to_vec(),
        };
        let mut widths = vec![88., 103., 56., 56., 59., 59., 73.];
        if self.detail_columns {
            match entry {
                Some((date, entry)) => {
                    labels.push(if !full_leave { entry.breaks.to_string() } else { String::new() });
                    labels.push(signed_hours(entry.totals(*date, calendar).target_variance()));
                    labels.push(if !full_leave {
                        entry.allocations.iter().map(|item| item.activity.as_str()).filter(|value| !value.is_empty()).collect::<Vec<_>>().join(" · ")
                    } else { String::new() });
                }
                None => labels.extend(["Break", "Target Δ", "Activity"].map(str::to_owned)),
            }
            widths.extend([55., 65., 180.]);
        }
        let theme = cx.theme();
        let row = h_flex().relative().w_full().h(if entry.is_some() { px(31.) } else { GRID_HEADER_HEIGHT })
            .flex_shrink_0().text_size(if entry.is_some() { px(12.) } else { px(10.) })
            .border_b_1().border_color(theme.table_row_border)
            .children(labels.into_iter().zip(widths).enumerate().map(|(index, (text, width))| {
                let cell = div().flex_1().min_w(px(width)).px_2().truncate()
                    .when((4..=8).contains(&index), |cell| cell.text_right())
                    .when(index == 0 && entry.is_some(), |cell| cell.font_semibold().text_color(theme.primary));
                if index == 0 && entry.is_some() {
                    cell.child(h_flex().gap_1().child(text)
                        .when_some(review_icon.clone(), |day, (icon, color)| {
                            day.child(Icon::new(icon).xsmall().text_color(color))
                        })
                        .when_some(leave, |day, leave| {
                            day.child(div().text_xs().text_color(theme.muted_foreground).child(leave.code()))
                        }))
                } else {
                    cell.child(if text.is_empty() { "—".to_owned() } else { text })
                }
            }));
        if let Some((date, _)) = entry {
            let date = *date;
            let focus = self.grid_focus.clone();
            let highlight = review_icon.map(|(_, color)| color.opacity(0.13));
            row.id(("date", i64::from(date.num_days_from_ce()) as usize))
                .when(date != self.selected && (leave.is_some() || !calendar.is_workday(date)),
                    |row| row.bg(cx.theme().table_even).text_color(cx.theme().muted_foreground))
                .when(date == self.selected, |row| row.bg(cx.theme().table_active)
                    .child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(cx.theme().table_active_border)))
                .when(date != self.selected, |row| {
                    row.when_some(highlight, |row, highlight| row.bg(highlight))
                        .hover(|style| style.bg(highlight.unwrap_or(cx.theme().table_hover)))
                })
                .when_some(review, |row, review| row.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(review.label()).build(window, cx)
                }))
                .on_click(cx.listener(move |view, _, window, cx| {
                    focus.focus(window, cx);
                    view.open_date(date, window, cx);
                })).into_any_element()
        } else {
            row.bg(cx.theme().table_head).text_color(cx.theme().table_head_foreground).font_semibold().into_any_element()
        }
    }

    fn inspector(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = if self.workspace_width(window) <= px(912.) { 264. } else { 320. };
        let entry = self.selected_entry();
        let tag = entry.status(self.selected, &self.profile.calendar);
        v_flex().w(px(width)).h_full().flex_shrink_0().bg(cx.theme().secondary).border_l_1().border_color(cx.theme().border)
            .child(h_flex().h(px(46.)).flex_shrink_0().justify_between().px_3().border_b_1().border_color(cx.theme().border)
                .child(div().text_size(px(13.)).font_semibold().child(self.selected.format("%a %d %B").to_string()))
                .child(super::status_badge(tag, cx)))
            .child(div().id("day-inspector-scroll").flex_1().min_h_0().overflow_y_scroll()
                .track_scroll(&self.inspector_scroll).vertical_scrollbar(&self.inspector_scroll)
                .child(div().p_3().pr_4().child(self.inspector_body(cx))))
            .child(div().flex_shrink_0().px_3().pt_2().pb_3().bg(cx.theme().secondary)
                .border_t_1().border_color(cx.theme().border)
                .child(self.inspector_actions(false, cx)))
    }

    fn inspector_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let entry = self.selected_entry();
        if let Some(leave) = self.profile.calendar.leave(self.selected, &entry)
            && self.profile.calendar.is_full_day_leave(self.selected, &entry) {
            return div().child(format!("Leave · {}", leave.code())).into_any_element();
        }
        let inputs = &self.editor.timing;
        let totals = self.editor.read(&entry, cx).unwrap_or_else(|_| entry.clone()).totals(self.selected, &self.profile.calendar);
        let variance = totals.allocation_variance();
        v_flex().gap_2()
            .when_some(entry.leave_minutes, |body, minutes| body.child(
                div().text_xs().text_color(cx.theme().muted_foreground).child(format!("Partial leave · {minutes} min")),
            ))
            .when_some(self.day_review(self.selected, &entry), |body, review| {
                let (icon, color) = review.appearance(cx);
                body.child(h_flex().gap_2().text_xs()
                    .child(Icon::new(icon).xsmall().text_color(color))
                    .child(review.label()))
            })
            .child(h_flex().gap_2()
                .child(div().flex_1().min_w_0().child(time_entry_field("Login", &inputs[0], self.profile.timezone)))
                .child(div().flex_1().min_w_0().child(time_entry_field("Logout", &inputs[1], self.profile.timezone))))
            .child(h_flex().gap_2()
                .child(div().flex_1().min_w_0().child(entry_field("Break (min)", &inputs[2])))
                .child(div().flex_1().min_w_0().child(entry_field("Additional (min)", &inputs[3]))))
            .child(command_button("review-tracked-time").icon(IconName::Clock).label("Use tracked time…")
                .on_click(cx.listener(|view, _, window, cx| view.review_tracked_time(window, cx))))
            .child(h_flex().py_2().justify_between().text_xs()
                .child(div().font_semibold().child(format!("Actual {} h", hours(totals.actual))))
                .child(div().text_color(cx.theme().muted_foreground).child(format!("Target {} h", hours(totals.target)))))
            .child(v_flex().gap_2().border_t_1().border_color(cx.theme().border).pt_2()
                .child(h_flex().gap_2().flex_wrap().justify_between()
                    .child(div().text_sm().font_semibold().child("Project allocations"))
                    .when(self.editor.projects.iter().any(|fields| !fields.shown), |row| {
                        row.child(command_button("add-allocation").icon(IconName::Plus).label("Add project…")
                            .on_click(cx.listener(|view, _, window, cx| view.add_allocation(window, cx))))
                    }))
                .child(h_flex().flex_wrap().gap_2().text_xs().text_color(cx.theme().muted_foreground)
                    .child(format!("{} h allocated", hours(totals.allocated)))
                    .when(variance != 0, |row| row.child(format!(
                        "{} h {}", hours(variance.abs()), if variance > 0 { "remaining" } else { "overallocated" }
                    ))))
                .when(!self.editor.projects.iter().any(|fields| fields.shown), |section| {
                    section.child(div().text_xs().text_color(cx.theme().muted_foreground).child("No project allocations for this day."))
                })
                .children(self.editor.projects.iter().filter(|fields| fields.shown).map(|fields| {
                    let id = fields.id;
                    v_flex().gap_2().p_2().rounded(CONTROL_RADIUS).bg(cx.theme().background)
                        .border_1().border_color(cx.theme().border)
                        .child(h_flex().gap_2().justify_between()
                            .child(div().flex_1().min_w_0().truncate().text_sm().font_semibold().child(fields.name.clone()))
                            .child(command_button(("remove-allocation", id)).ghost().label("Remove")
                                .accessibility_label(format!("Remove {} from this day", fields.name))
                                .on_click(cx.listener(move |view, _, window, cx| view.remove_allocation(id, window, cx)))))
                        .child(h_flex().items_end().gap_2()
                            .child(div().flex_1().min_w_0().child(entry_field("Allocated minutes", &fields.minutes)))
                            .child(command_button(("match-actual", id)).label("Use remaining")
                                .on_click(cx.listener(move |view, _, window, cx| view.match_actual(id, window, cx)))))
                        .child(field("Activity description", Textarea::new(&fields.activity).small()))
                        .child(field("Others", Textarea::new(&fields.others).small()))
                })))
            .into_any_element()
    }

    fn add_allocation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let projects: Vec<_> = self.editor.projects.iter()
            .filter(|fields| !fields.shown)
            .map(|fields| (fields.id, fields.name.clone()))
            .collect();
        if projects.is_empty() {
            return;
        }
        let selection = choice(projects.iter().map(|(_, name)| name.clone()).collect(), window, cx);
        let date = self.selected;
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (projects, selection, view) = (projects.clone(), selection.clone(), view.clone());
            dialog.title("Add project to day").width(px(360.))
                .child(field("Project", select(&selection).accessibility_label("Project to allocate")))
                .footer(super::modules::confirm_footer("Add project"))
                .on_ok(move |_, window, cx| {
                    let Some((id, _)) = projects.get(selected_index(&selection, cx)) else { return false; };
                    view.update(cx, |view, cx| {
                        if view.selected != date || view.profile.calendar.is_full_day_leave(date, &view.selected_entry()) { return false; }
                        let Some(fields) = view.editor.projects.iter_mut().find(|fields| fields.id == *id) else { return false; };
                        fields.shown = true;
                        let focus = fields.minutes.read(cx).focus_handle(cx);
                        window.defer(cx, move |window, cx| focus.focus(window, cx));
                        cx.notify();
                        true
                    }).unwrap_or(false)
                })
        });
    }

    fn remove_allocation(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = self.editor.projects.iter_mut().find(|fields| fields.id == project) else { return; };
        fields.shown = false;
        fields.minutes.update(cx, |state, cx| state.set_value("0", window, cx));
        fields.activity.update(cx, |state, cx| state.set_value("", window, cx));
        fields.others.update(cx, |state, cx| state.set_value("", window, cx));
        self.report(Ok(()), "Project allocation removed from the editor. Save the entry to apply it.", cx);
    }

    fn inspector_actions(&self, in_dialog: bool, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::WindowExt as _;

        let entry = self.selected_entry();
        let calendar = &self.profile.calendar;
        let full_leave = calendar.is_full_day_leave(self.selected, &entry);
        let actions = h_flex().gap_2().flex_wrap().when(in_dialog, |row| row.justify_end())
            .when(!full_leave, |row| row
                .child(command_button("revert-day").label("Revert")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.load_editor(window, cx);
                        this.report(Ok(()), "", cx);
                    })))
                .child(command_button("save-day").primary().label("Save entry")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.save_entry(window, cx);
                        if in_dialog && !this.failed { window.close_dialog(cx); }
                    }))))
            .when(entry.leave.is_some() && !calendar.holidays.contains(&self.selected), |row| row.child(command_button("remove-leave").label("Remove leave")
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !this.can_switch_day(cx) { return; }
                    let mut entry = this.selected_entry();
                    entry.leave = None;
                    entry.leave_minutes = None;
                    let result = this.store.save_entry(this.selected, &entry).and_then(|_| this.reload(cx));
                    if this.report(result, "Leave removed.", cx) { this.load_editor(window, cx); }
                }))));
        v_flex().gap_2()
            .when(in_dialog && self.failed, |footer| footer.child(div().text_xs()
                .text_color(cx.theme().danger).child(self.status.clone())))
            .child(actions)
    }

    fn match_actual(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fields) = self.editor.projects.iter().find(|fields| fields.id == project) else { return; };
        let result = self.editor.read(&self.selected_entry(), cx).map(|entry| {
            let totals = entry.totals(self.selected, &self.profile.calendar);
            let current = entry.allocations.get(fields.id).map_or(0, |value| value.minutes);
            let remaining = (totals.allocation_variance() + current).max(0);
            fields.minutes.update(cx, |state, cx| state.set_value(remaining.to_string(), window, cx));
        });
        self.report(result, "", cx);
    }

    fn open_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::WindowExt as _;
        self.report(Ok(()), "", cx);
        let view = cx.entity();
        let title = self.selected.format("%A, %d %B").to_string();
        window.open_dialog(cx, move |dialog, window, cx| {
            let body_height = window.viewport_size().height * 0.6;
            let (body, actions) = view.update(cx, |this, cx| {
                let body = div().id("narrow-day-inspector").key_context("WorklogTimesheet")
                    .pr_2().max_h(body_height).overflow_y_scrollbar()
                    .on_action(cx.listener(|this, _: &SaveEntry, window, cx| {
                        this.save_entry(window, cx);
                        if !this.failed { window.close_dialog(cx); }
                    }))
                    .child(this.inspector_body(cx));
                let actions = div().pt_3().border_t_1().border_color(cx.theme().border)
                    .child(this.inspector_actions(true, cx));
                (body, actions)
            });
            dialog.title(title.clone()).child(body).footer(actions)
        });
    }
}
