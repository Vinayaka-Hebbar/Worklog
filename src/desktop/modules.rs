use std::path::PathBuf;

use anyhow::{Context as _, Result, ensure};
use chrono::TimeZone as _;
use gpui_kit::component::{
    WindowExt as _,
    dialog::{DialogAction, DialogClose, DialogFooter},
    scroll::ScrollableElement as _,
};

use super::*;
use crate::{
    evidence,
    store::TaskStatus,
    swipes::{self, Mapping, SwipeDay},
    timesheet::{Leave, hours, month_totals, parse_time, signed_hours, time_text},
};

#[derive(Clone)]
struct TaskDrag {
    id: i64,
    status: TaskStatus,
    title: String,
}

impl Render for TaskDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        card(cx).w(px(220.)).p_2().shadow_md()
            .child(div().text_sm().font_semibold().truncate().child(self.title.clone()))
    }
}

impl Desktop {
    pub(super) fn today(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active_punch();
        let active_tasks = self.todos.iter().filter(|task| task.status != TaskStatus::Done).count();
        let month = self.month.format("%B %Y");
        let totals = month_totals(&self.days, &self.profile.calendar);
        let recent = panel_body().when(self.punches.iter().all(|punch| punch.end.is_none()), |body| {
            body.child(muted("No completed sessions yet.", cx))
        }).children(self.punches.iter().filter(|punch| punch.end.is_some()).take(5)
            .map(|punch| div().child(self.punch_description(punch))));
        module("today").child(h_flex().gap_3().items_start()
            .child(panel(cx).flex_grow(1.35).flex_basis(px(0.)).min_w_0()
                .child(panel_header("Current work", cx).child(status_badge(if active.is_some() { "Clocked in" } else { "Clocked out" }, cx)))
                .child(panel_body()
                    .when_some(active, |body, punch| body.child(title(punch.task_title.clone().unwrap_or_else(|| "Project session".into()))))
                    .child(if let Some(punch) = active {
                        div().child(field("Project", div().child(self.project_name(punch.project).to_owned())))
                    } else {
                        div().child(field("Project", fixed_width_select(&self.punch_project, px(180.), "Punch project")))
                    })
                    .child(h_flex().gap_2()
                        .child(command_button("today-punch").primary().icon(IconName::Clock)
                            .label(if active.is_some() { "Punch out" } else { "Punch in" })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_punch(cx))))
                        .child(command_button("today-open-board").label("Open board")
                            .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Todos, cx)))))
                    .when_some(active, |body, punch| body.child(muted(format!("Started {}", punch.start.with_timezone(&self.profile.timezone).format("%d %b %H:%M")), cx))))
                .child(panel_header("Recent sessions", cx).border_t_1()
                    .child(command_button("open-punch-log").label("View log")
                        .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Punches, cx)))))
                .child(recent))
            .child(panel(cx).flex_grow(1.).flex_basis(px(0.)).min_w(px(240.))
                .child(panel_header("Work to review", cx))
                .child(panel_body()
                    .child(review_link("Timesheet", format!("{month} · {} h recorded", hours(totals.actual)),
                        command_button("today-month").label("Open month")
                            .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Timesheet, cx))), cx))
                    .child(review_link("AI drafts", format!("{} pending", self.drafts.len()),
                        command_button("today-drafts").label("View drafts")
                            .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Drafts, cx))), cx))
                    .child(review_link("Task board", format!("{active_tasks} open"),
                        command_button("today-todos").label("View board")
                            .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Todos, cx))), cx)))))
    }

    pub(super) fn projects(&self, cx: &mut Context<Self>) -> impl IntoElement {
        module("projects")
            .child(h_flex().justify_between().gap_2()
                .child(title("Projects"))
                .child(command_button("new-project").primary().label("Add project…").icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| this.edit_project(None, window, cx)))))
            .child(card(cx)
                .child(h_flex().justify_between().gap_2().flex_wrap()
                    .child(format!("Evidence for {}", self.selected.format("%d %B %Y")))
                    .child(self.scan_actions(cx)))
                .when_some(self.scan_feedback.as_ref(), |body, feedback| body.child(scan_message(feedback, cx)))
                .when(!self.drafts.is_empty(), |body| body.child(h_flex().child(
                    command_button("scan-review").label("Review drafts")
                        .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Drafts, cx))),
                )))
                .when(self.repositories.is_empty(), |body| body.child("Connect a local Git repository to a project to scan for commits.")))
            .children(self.projects.iter().map(|project| {
                let project_id = project.id;
                let repos: Vec<_> = self.repositories.iter().filter(|repo| repo.project == project_id).collect();
                panel(cx)
                    .child(panel_header(project.name.clone(), cx)
                        .child(h_flex().gap_2().flex_shrink_0()
                            .child(toolbar_icon_button(("rename-project", project_id), IconName::Pencil, "Rename project…")
                                .ghost()
                                .accessibility_label(format!("Rename {}", project.name))
                                .on_click(cx.listener(move |this, _, window, cx| this.edit_project(Some(project_id), window, cx))))
                            .when(repos.is_empty(), |actions| actions.child(
                                command_button(("connect-repo", project_id)).label("Connect repository…").icon(IconName::GitBranch)
                                    .on_click(cx.listener(move |this, _, window, cx| this.add_repository(project_id, window, cx))),
                            ))))
                    .child(panel_body()
                        .when(repos.is_empty(), |body| body.child(muted("No repositories connected.", cx)))
                        .children(repos.into_iter().map(|repo| {
                            let change_project = repo.clone();
                            let disconnect = repo.clone();
                            h_flex().gap_3().justify_between()
                                .child(v_flex().gap_1().flex_1().min_w_0()
                                    .child(div().truncate().child(repo.path.clone()))
                                    .child(muted(format!("Authors · {}", repo.authors), cx)))
                                .child(h_flex().gap_2().flex_shrink_0()
                                    .when(self.projects.len() > 1, |actions| actions.child(
                                        toolbar_icon_button(
                                            SharedString::from(format!("change-repository-project:{}", repo.path)),
                                            IconName::ArrowRightLeft,
                                            "Change project…",
                                        ).ghost()
                                            .on_click(cx.listener(move |this, _, window, cx| this.change_repository_project(&change_project, window, cx))),
                                    ))
                                    .child(toolbar_icon_button(
                                        SharedString::from(format!("disconnect-repository:{}", repo.path)),
                                        IconName::Link2Off,
                                        "Disconnect repository…",
                                    ).ghost()
                                        .on_click(cx.listener(move |this, _, window, cx| this.confirm_disconnect_repository(&disconnect, window, cx)))))
                        })))
            }))
    }

    fn edit_project(&mut self, project_id: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let (title, action, success) = if project_id.is_some() {
            ("Rename project", "Save name", "Project renamed.")
        } else {
            ("Add project", "Create project", "Project created.")
        };
        let name = input(project_id.map_or("", |id| self.project_name(id)), window, cx);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (name, view) = (name.clone(), view.clone());
            dialog.title(title).width(px(360.))
                .child(entry_field("Project name", &name))
                .footer(confirm_footer(action))
                .on_ok(move |_, window, cx| view.update(cx, |this, cx| {
                    let result = (|| {
                        ensure!(!this.editor.dirty(cx), "Save or revert the open timesheet entry before changing projects.");
                        let projects = this.store.save_settings(&this.profile, &[(project_id, value(&name, cx))])?;
                        this.refresh_projects(projects, window, cx);
                        Ok(())
                    })();
                    dialog_result(this, result, success, window, cx)
                }).unwrap_or(false))
        });
    }

    fn add_repository(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let path = input("", window, cx);
        let authors = input("", window, cx);
        let project_name = self.project_name(project).to_owned();
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (path, authors, view) = (path.clone(), authors.clone(), view.clone());
            let browse_path = path.clone();
            dialog.title("Connect repository")
                .child(v_flex().gap_3()
                    .child(field("Project", div().child(project_name.clone())))
                    .child(field("Working tree path", h_flex().gap_2()
                        .child(div().flex_1().min_w_0().child(control_input(&path).aria_label("Working tree path")))
                        .child(command_button("browse-repository").label("Browse…").icon(IconName::Folder)
                            .on_click(move |_, window, cx| browse_repository(&browse_path, window, cx)))))
                    .child(entry_field("Author names or emails, comma separated", &authors)))
                .footer(confirm_footer("Connect"))
                .on_ok(move |_, window, cx| {
                    let path = value(&path, cx);
                    let authors = value(&authors, cx);
                    if path.is_empty() || !authors.split(',').any(|author| !author.trim().is_empty()) {
                        window.push_notification("Enter a working tree path and at least one author.", cx);
                        return false;
                    }
                    let view = view.clone();
                    let work = cx.background_spawn(async move {
                        let name = evidence::repository_name(path.as_ref())?;
                        Ok::<_, anyhow::Error>(Repository { name, path, project, authors })
                    });
                    let _ = view.update(cx, |this, cx| this.report(Ok(()), "Checking repository…", cx));
                    cx.spawn(async move |cx| {
                        let result = work.await;
                        let _ = view.update(cx, |this, cx| {
                            let result = result.and_then(|repo| this.store.add_repository(&repo)).and_then(|()| this.reload(cx));
                            this.report(result, "Repository connected.", cx);
                        });
                    }).detach();
                    true
                })
        });
    }

    fn change_repository_project(&mut self, repo: &Repository, window: &mut Window, cx: &mut Context<Self>) {
        let targets: Vec<_> = self.projects.iter().filter(|project| project.id != repo.project).cloned().collect();
        if targets.is_empty() {
            window.push_notification("Create a destination project first.", cx);
            return;
        }
        let selection = choice(project_choices(&targets, None), window, cx);
        let repo = repo.clone();
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (selection, repo, targets, view) = (selection.clone(), repo.clone(), targets.clone(), view.clone());
            dialog.title("Change repository project").width(px(380.))
                .child(muted(repo.name.clone(), cx))
                .child(field("Destination project", select(&selection).accessibility_label("Destination project")))
                .footer(confirm_footer("Change project"))
                .on_ok(move |_, window, cx| view.update(cx, |this, cx| {
                    let result = targets.get(selected_index(&selection, cx))
                        .context("Select a destination project.")
                        .and_then(|target| this.store.move_repository(&repo, target.id))
                        .and_then(|()| this.reload(cx));
                    dialog_result(this, result, "Repository project changed.", window, cx)
                }).unwrap_or(false))
        });
    }

    fn confirm_disconnect_repository(&mut self, repo: &Repository, window: &mut Window, cx: &mut Context<Self>) {
        let repo = repo.clone();
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (repo, view) = (repo.clone(), view.clone());
            dialog.title(format!("Disconnect {}?", repo.name)).width(px(420.))
                .child("Worklog will stop scanning this repository. Your local files and existing drafts stay available.")
                .footer(DialogFooter::new().gap_2()
                    .child(DialogClose::new().child(command_button("cancel-disconnect").label("Cancel")))
                    .child(DialogAction::new().child(command_button("confirm-disconnect").danger().label("Disconnect"))))
                .on_ok(move |_, window, cx| view.update(cx, |this, cx| {
                    let result = this.store.disconnect_repository(&repo).and_then(|()| this.reload(cx));
                    dialog_result(this, result, "Repository disconnected.", window, cx)
                }).unwrap_or(false))
        });
    }

    fn scan_actions(&self, cx: &mut Context<Self>) -> Div {
        let disabled = self.scanning || self.repositories.is_empty();
        h_flex().gap_2().flex_wrap()
            .child(command_button("git-scan").label("Scan selected day").icon(IconName::Scan)
                .disabled(disabled)
                .on_click(cx.listener(|this, _, _, cx| this.scan(false, cx))))
            .child(command_button("git-scan-month").label(format!("Scan {}", self.month.format("%B")))
                .accessibility_label(format!("Scan {}", self.month.format("%B %Y")))
                .disabled(disabled)
                .on_click(cx.listener(|this, _, _, cx| this.scan(true, cx))))
    }

    fn scan(&mut self, whole_month: bool, cx: &mut Context<Self>) {
        if self.scanning || self.repositories.is_empty() {
            return;
        }
        let (dates, period) = if whole_month {
            let Some(last) = self.month.checked_add_months(Months::new(1)).and_then(|date| date.pred_opt()) else {
                return;
            };
            (self.month..=last, self.month.format("%B %Y").to_string())
        } else {
            (self.selected..=self.selected, self.selected.format("%-d %B %Y").to_string())
        };
        self.scanning = true;
        let repositories = self.repositories.clone();
        let timezone = self.profile.timezone;
        self.scan_feedback = Some((false, format!("Scanning Git history for {period}…")));
        cx.notify();
        let work = cx.background_spawn(async move { evidence::scan(&repositories, dates, timezone) });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |this, cx| {
                this.scanning = false;
                let result = result.and_then(|drafts| {
                    let queued = this.store.add_drafts(&drafts)?;
                    this.reload(cx)?;
                    Ok((drafts.len(), queued))
                });
                this.scan_feedback = Some(match result {
                    Ok((0, _)) => (false, format!(
                        "No commits matched the configured Git authors for {period} in {}.", timezone.name()
                    )),
                    Ok((found, 0)) => (false, format!(
                        "Found {found} matching commits for {period}. Drafts for those commits already exist."
                    )),
                    Ok((_, 1)) => (false, format!("Queued 1 draft for {period}.")),
                    Ok((_, queued)) => (false, format!("Queued {queued} drafts for {period}.")),
                    Err(error) => (true, format!("Could not scan {period}. {error:#}")),
                });
                cx.notify();
            });
        }).detach();
    }

    pub(super) fn drafts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for draft in &self.drafts {
            groups.entry((std::cmp::Reverse(draft.draft.work_date), draft.draft.project))
                .or_default().push(draft);
        }
        let pending_projects = groups.len();
        let body = panel_body()
            .when(!self.repositories.is_empty(), |body| body.child(
                h_flex().justify_between().gap_2().flex_wrap()
                    .child(muted(format!("Selected day · {}", self.selected.format("%-d %B %Y")), cx))
                    .child(self.scan_actions(cx)),
            ))
            .when_some(self.scan_feedback.as_ref(), |body, feedback| body.child(scan_message(feedback, cx)))
            .when(self.drafts.is_empty(), |body| body
                .child(title("No pending drafts"))
                .when(self.repositories.is_empty(), |body| body
                    .child(muted("Connect a local Git repository to scan for drafts.", cx))
                    .child(h_flex().gap_2().child(command_button("drafts-projects").label("Open projects")
                        .on_click(cx.listener(|this, _, _, cx| this.select_view(View::Projects, cx)))))))
            .children(groups.into_iter().map(|((std::cmp::Reverse(date), project), drafts)| {
                panel(cx)
                    .child(panel_header(format!("{} · {}", date.format("%d %B %Y"), self.project_name(project)), cx)
                        .child(status_badge(if drafts.len() == 1 { "1 draft".into() } else { format!("{} drafts", drafts.len()) }, cx)))
                    .child(panel_body().children(drafts.into_iter().map(|saved| self.pending_draft_card(saved, cx))))
            }));
        module("drafts")
            .when(!self.applied_drafts.is_empty(), |page| page.child(self.applied_draft_history(cx)))
            .child(panel(cx)
                .child(panel_header("Draft review", cx).child(status_badge(format!("{pending_projects} pending"), cx)))
                .child(body))
    }

    fn pending_draft_card(&self, saved: &SavedDraft, cx: &mut Context<Self>) -> Div {
        let draft = &saved.draft;
        let selected = saved.clone();
        let id = saved.id;
        v_flex().gap_2().p_3().rounded(px(5.)).border_1().border_color(cx.theme().border).bg(cx.theme().secondary)
            .when_some(draft.reviewed_activity.clone(), |card, activity| card.child(activity))
            .child(muted(format!("{} · {} · {}", draft.repository, draft.author, draft.commit), cx))
            .child(div().text_xs().child(format!("Commit date {} · Work date uses author time", draft.commit_date.format("%d %B %Y %H:%M %:z"))))
            .when(!draft.files.is_empty(), |card| card.child(self.changed_files(saved, cx)))
            .child(h_flex().gap_2()
                .child(command_button(("review-draft", id as usize)).primary().label("Review activity…")
                    .on_click(cx.listener(move |this, _, window, cx| this.review_draft(&selected, window, cx))))
                .child(command_button(("dismiss-draft", id as usize)).label("Dismiss")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let result = this.store.dismiss_draft(id).and_then(|()| this.reload(cx));
                        this.report(result, "Draft dismissed.", cx);
                    }))))
    }

    pub(super) fn punch_log(&self, cx: &mut Context<Self>) -> impl IntoElement {
        module("punch-log").child(title("Punch clock"))
            .when(self.punches.is_empty(), |body| body.child("Punch in to start the first session."))
            .children(self.punches.iter().map(|punch| {
                let session = punch.clone();
                card(cx).child(h_flex().gap_2().justify_between()
                    .child(div().flex_1().min_w_0().child(self.punch_description(punch)))
                    .when(punch.end.is_some(), |row| row.child(
                        command_button(("edit-punch", punch.id as usize)).label("Edit session…").flex_shrink_0()
                            .on_click(cx.listener(move |view, _, window, cx| view.edit_punch(&session, window, cx))),
                    )))
            }))
    }

    fn edit_punch(&mut self, punch: &Punch, window: &mut Window, cx: &mut Context<Self>) {
        let Some(end) = punch.end else { return; };
        let history = match self.store.punch_corrections(punch.id) {
            Ok(history) => std::rc::Rc::new(history),
            Err(error) => {
                dialog_result(self, Err(error), "", window, cx);
                return;
            }
        };
        let timezone = self.profile.timezone;
        let inputs = [punch.start, end].map(|instant| {
            let local = instant.with_timezone(&timezone);
            [
                input(&local.date_naive().to_string(), window, cx),
                input(&time_text(Some(local.time())), window, cx),
            ]
        });
        let punch = punch.clone();
        let title = self.punch_description(&punch);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, cx| {
            let format_time = |value: DateTime<Utc>| {
                value.with_timezone(&timezone).format("%d %b %Y %H:%M %:z").to_string()
            };
            let (inputs, punch, view) = (inputs.clone(), punch.clone(), view.clone());
            dialog.title("Edit punch session").width(px(480.))
                .child(v_flex().id("edit-punch-body").max_h(window.viewport_size().height * 0.65)
                    .overflow_y_scrollbar().gap_3()
                    .child(muted(title.clone(), cx))
                    .children(["Start", "End"].into_iter().zip(&inputs).map(|(label, [date, time])| {
                        h_flex().gap_2()
                            .child(div().flex_1().min_w_0().child(entry_field(format!("{label} date"), date)))
                            .child(div().flex_1().min_w_0().child(super::editor::time_entry_field(label, time, timezone)))
                    }))
                    .child(muted(format!("Reporting timezone · {}", timezone.name()), cx))
                    .when(!history.is_empty(), |body| body
                        .child(div().font_semibold().child("Correction history"))
                        .children(history.iter().map(|correction| {
                            let [old_start, old_end] = correction.before.map(format_time);
                            let [new_start, new_end] = correction.after.map(format_time);
                            v_flex().gap_1().text_xs()
                                .child(format_time(correction.changed))
                                .child(format!("Before · {old_start} to {old_end}"))
                                .child(format!("After · {new_start} to {new_end}"))
                        }))))
                .footer(confirm_footer("Save correction"))
                .on_ok(move |_, window, cx| view.update(cx, |view, cx| {
                    let result = (|| {
                        let start = corrected_punch_time(&inputs[0], punch.start, timezone, cx)?;
                        let end = corrected_punch_time(&inputs[1], end, timezone, cx)?;
                        view.store.correct_punch(&punch, start, end)?;
                        view.reload(cx)
                    })();
                    dialog_result(view, result, "Session updated. Review tracked time again for any affected timesheet days.", window, cx)
                }).unwrap_or(false))
        });
    }

    fn punch_description(&self, punch: &Punch) -> String {
        let start = punch.start.with_timezone(&self.profile.timezone);
        let project = self.project_name(punch.project);
        let task = punch.task_title.as_deref().unwrap_or("Project session");
        let (end, elapsed) = match punch.end {
            Some(end) => (
                end.with_timezone(&self.profile.timezone).format("%d %b %H:%M").to_string(),
                format!("{} min", (end - punch.start).num_minutes().max(0)),
            ),
            None => ("Running".to_owned(), elapsed_text(punch.start, Utc::now())),
        };
        format!("{task} · {project} · {} → {end} · {elapsed}", start.format("%d %b %H:%M"))
    }

    pub(super) fn history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let calendar = &self.profile.calendar;
        let totals = month_totals(&self.days, calendar);
        let differences = self.days.iter().map(|(date, entry)| entry.totals(*date, calendar).allocation_variance());
        let (unallocated, overallocated) = differences.fold((0, 0), |(less, more), difference| {
            (less + difference.max(0), more + (-difference).max(0))
        });
        module("history").child(title("History"))
            .child(card(cx)
                .child(h_flex().gap_2()
                    .child(command_button("history-prev").icon(IconName::ChevronLeft).tooltip("Previous month")
                        .on_click(cx.listener(|view, _, window, cx| view.change_month(-1, window, cx))))
                    .child(title(self.month.format("%B %Y").to_string()))
                    .child(command_button("history-next").icon(IconName::ChevronRight).tooltip("Next month")
                        .on_click(cx.listener(|view, _, window, cx| view.change_month(1, window, cx)))))
                .child(format!("{} h actual · {} h target · {} h variance", hours(totals.actual), hours(totals.target), signed_hours(totals.target_variance())))
                .child(format!("{} h unallocated · {} h overallocated", hours(unallocated), hours(overallocated)))
                .children(self.projects.iter().map(|project| {
                    let minutes = self.days.iter().filter(|(date, entry)| !calendar.is_full_day_leave(*date, entry))
                        .filter_map(|(_, entry)| entry.allocations.get(project.id)).map(|allocation| allocation.minutes).sum();
                    div().child(format!("{} · {} h", project.name, hours(minutes)))
                }))
                .child(command_button("history-open").label("Open timesheet")
                    .on_click(cx.listener(|view, _, _, cx| view.select_view(View::Timesheet, cx)))))
    }

    pub(super) fn todos(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().id("todo-board").flex_1().min_h_0().min_w_0().gap_3().p_4()
            .on_drag_move::<TaskDrag>(|event, window, cx| {
                if event.event.pressed_button.is_none() {
                    cx.stop_active_drag(window);
                }
            })
            .child(h_flex().flex_shrink_0().justify_end()
                .child(command_button("add-task").primary().label("Add task…").icon(IconName::Plus)
                    .on_click(cx.listener(|this, _, window, cx| this.add_todo(window, cx)))))
            .child(h_flex().items_stretch().flex_1().min_h_0().gap_3()
                .child(self.task_lane("todo-lane", "To do", TaskStatus::Todo, cx))
                .child(self.task_lane("in-progress-lane", "In progress", TaskStatus::InProgress, cx))
                .child(self.task_lane("done-lane", "Done", TaskStatus::Done, cx)))
    }

    fn task_lane(&self, id: &'static str, label: &'static str, status: TaskStatus, cx: &mut Context<Self>) -> impl IntoElement {
        let tasks: Vec<_> = self.todos.iter().filter(|task| task.status == status).collect();
        let theme = cx.theme();
        panel(cx).id(id).flex_1().min_w_0().min_h_0().bg(theme.secondary)
            .drag_over::<TaskDrag>(move |style, drag, _, cx| {
                if drag.status == status {
                    style
                } else {
                    style.bg(cx.theme().tokens.drop_target).border_color(cx.theme().primary)
                }
            })
            // Let GPUI finish and repaint even when a task returns to its own lane.
            // Rejecting through can_drop consumes the drag without requesting a repaint.
            .on_drop(cx.listener(move |view, drag: &TaskDrag, _, cx| {
                if drag.status != status {
                    view.move_task(drag.id, status, cx);
                }
            }))
            .child(panel_header(label, cx).flex_shrink_0()
                .child(status_badge(tasks.len().to_string(), cx)))
            .child(v_flex().id("task-lane-scroll").flex_1().min_h_0().gap_2().p_2().overflow_y_scrollbar()
                .when(tasks.is_empty(), |body| body.child(muted("No tasks", cx).py_2().text_center()))
                .children(tasks.into_iter().map(|task| self.task_card(task, cx))))
    }

    fn task_card(&self, task: &Todo, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = task.id;
        let (next, next_icon, next_label) = match task.status {
            TaskStatus::Todo => (TaskStatus::InProgress, IconName::ChevronRight, "Move to In progress"),
            TaskStatus::InProgress => (TaskStatus::Done, IconName::Check, "Mark done"),
            TaskStatus::Done => (TaskStatus::Todo, IconName::RotateCcw, "Move back to To do"),
        };
        card(cx).id(("todo-card", id as usize)).flex_shrink_0().min_w_0().gap_1().p_2()
            .on_drag(TaskDrag { id, status: task.status, title: task.title.clone() }, |drag, _, _, cx| {
                cx.new(|_| drag.clone())
            })
            .child(div().cursor_grab().text_sm().font_semibold().child(task.title.clone()))
            .child(muted(self.project_name(task.project).to_owned(), cx))
            .when(!task.notes.is_empty(), |card| card.child(muted(task.notes.clone(), cx)))
            .child(h_flex().flex_wrap().gap_x_2().gap_y_1()
                .when_some(task.due, |row, due| {
                    row.child(muted(format!("Due {}", due.format("%-d %b %Y")), cx))
                })
                .child(h_flex().gap_1().flex_shrink_0().ml_auto()
                    .when(task.status != TaskStatus::Done, |actions| actions.child(
                        toolbar_icon_button(("track-task", id as usize), IconName::Play, "Start tracking")
                            .ghost().accessibility_label(format!("Start tracking {}", task.title))
                            .disabled(self.active_punch().is_some())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let result = view.store.punch_in(0, Some(id)).and_then(|()| view.reload(cx));
                                view.report(result, "Task session started.", cx);
                            }))
                    ))
                    .when(task.status == TaskStatus::InProgress, |actions| actions.child(
                        self.task_move_button(task, TaskStatus::Todo, IconName::ChevronLeft, "Move back to To do", cx)
                    ))
                    .child(self.task_move_button(task, next, next_icon, next_label, cx))))
    }

    fn task_move_button(
        &self, task: &Todo, status: TaskStatus, icon: IconName, label: &'static str, cx: &mut Context<Self>,
    ) -> Button {
        let id = task.id;
        let button_id = SharedString::from(format!("move-task-{id}-{status:?}"));
        toolbar_icon_button(button_id, icon, label).ghost()
            .accessibility_label(format!("{label} for {}", task.title))
            .on_click(cx.listener(move |view, _, _, cx| view.move_task(id, status, cx)))
    }

    fn move_task(&mut self, id: i64, status: TaskStatus, cx: &mut Context<Self>) {
        match self.store.set_todo_status(id, status) {
            Ok(true) => {
                let result = self.reload(cx);
                self.report(result, "Task status updated.", cx);
            }
            Ok(false) => {}
            Err(error) => {
                self.report(Err(error), "", cx);
            }
        }
    }

    fn add_todo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = input("", window, cx);
        let due = input("", window, cx);
        let notes = input("", window, cx);
        let projects = self.projects.clone();
        let project = choice(project_choices(&projects, None), window, cx);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (title, due, notes, project, view) = (title.clone(), due.clone(), notes.clone(), project.clone(), view.clone());
            let projects = projects.clone();
            dialog.title("Add task").child(v_flex().gap_3()
                .child(entry_field("Task title", &title)).child(field("Project", select(&project)))
                .child(entry_field("Due date · YYYY-MM-DD", &due)).child(entry_field("Notes", &notes)))
                .footer(confirm_footer("Add task")).on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        let result = (|| {
                            let title = value(&title, cx);
                            ensure!(!title.is_empty(), "Enter a task title.");
                            let due = value(&due, cx);
                            let due = (!due.is_empty()).then(|| NaiveDate::parse_from_str(&due, "%Y-%m-%d")).transpose()
                                .context("Enter the due date as YYYY-MM-DD.")?;
                            let project = projects.get(selected_index(&project, cx)).context("Add a project on the Projects page first.")?;
                            this.store.add_todo(Todo { id: 0, title, due, notes: value(&notes, cx),
                                project: project.id, status: TaskStatus::Todo })?;
                            this.reload(cx)
                        })();
                        dialog_result(this, result, "Task added.", window, cx)
                    }).unwrap_or(false)
                })
        });
    }

    pub(super) fn open_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch_day(cx) { return; }
        let date = self.selected.to_string();
        let start = input(&date, window, cx);
        let end = input(&date, window, cx);
        let duration = input("", window, cx);
        let kind = choice(vec!["Sick leave", "Vacation", "Restricted holiday", "Public holiday"], window, cx);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (start, end, duration, kind, view) = (start.clone(), end.clone(), duration.clone(), kind.clone(), view.clone());
            dialog.title("Record leave").child(v_flex().gap_3()
                .child(field("Leave code", select(&kind)))
                .child(entry_field("Start date · YYYY-MM-DD", &start))
                .child(entry_field("End date · YYYY-MM-DD", &end))
                .child(entry_field("Partial leave minutes (blank for full day)", &duration)))
                .footer(confirm_footer("Preview dates")).on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        let preview = (|| {
                            let start = NaiveDate::parse_from_str(&value(&start, cx), "%Y-%m-%d").context("Enter a valid start date.")?;
                            let end = NaiveDate::parse_from_str(&value(&end, cx), "%Y-%m-%d").context("Enter a valid end date.")?;
                            ensure!(start <= end, "End date must be on or after the start date.");
                            ensure!(start >= this.month && end.year() == this.month.year() && end.month() == this.month.month(),
                                "Choose dates in the open month.");
                            let leave = [Leave::Sick, Leave::Vacation, Leave::Restricted, Leave::Public][selected_index(&kind, cx)];
                            let duration = value(&duration, cx);
                            let minutes = if duration.is_empty() {
                                None
                            } else {
                                let minutes: i32 = duration.parse().context("Enter partial leave in whole minutes.")?;
                                ensure!(leave != Leave::Public && (1..this.profile.calendar.daily_target).contains(&minutes),
                                    "Partial leave must be shorter than the daily target and use a non-public leave code.");
                                Some(minutes)
                            };
                            let days: Vec<_> = this.days.iter().filter(|(date, entry)| {
                                *date >= start && *date <= end && this.profile.calendar.is_workday(*date)
                                    && this.profile.calendar.leave(*date, entry) != Some(Leave::Public)
                            }).map(|(date, entry)| {
                                let mut entry = entry.clone();
                                entry.leave = Some(leave);
                                entry.leave_minutes = minutes;
                                (*date, entry)
                            }).collect();
                            ensure!(!days.is_empty(), "No working days are eligible in this range.");
                            Ok::<_, anyhow::Error>(days)
                        })();
                        match preview {
                            Ok(days) => {
                                this.preview_leave(days, window, cx);
                                true
                            }
                            Err(error) => {
                                window.push_notification(format!("{error:#}"), cx);
                                false
                            }
                        }
                    }).unwrap_or(false)
                })
        });
    }

    fn preview_leave(&self, days: Vec<(NaiveDate, Entry)>, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity().downgrade();
        window.defer(cx, move |window, cx| {
            window.open_dialog(cx, move |dialog, _, _| {
                let (days, view) = (days.clone(), view.clone());
                let dates = days.iter().map(|(date, _)| date.format("%d %b").to_string()).collect::<Vec<_>>().join(", ");
                let affected = days.iter().filter(|(_, entry)| entry.login.is_some() || entry.additions > 0
                    || entry.allocations.iter().any(|item| item.minutes > 0 || !item.activity.is_empty())).count();
                let partial = days.first().and_then(|(_, entry)| entry.leave_minutes);
                dialog.title("Confirm leave")
                    .child(v_flex().gap_3().child(dates)
                        .when_some(partial, |content, minutes| content.child(format!(
                            "Reduce each day's target by {minutes} minutes. Recorded work stays reportable."
                        )))
                        .when(affected > 0 && partial.is_none(), |content| content.child(format!("{affected} days have existing work. Remove leave to restore the underlying entries."))))
                    .footer(confirm_footer("Record leave")).on_ok(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            let result = this.store.save_leave(&days).and_then(|()| this.reload(cx));
                            if result.is_ok() { this.load_editor(window, cx); }
                            dialog_result(this, result, "Leave recorded.", window, cx)
                        }).unwrap_or(false)
                    })
            });
        });
    }

    pub(super) fn open_swipes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch_day(cx) { return; }
        let path = input("", window, cx);
        let date = input("Date", window, cx);
        let time = input("Time", window, cx);
        let format = input("%Y-%m-%d", window, cx);
        let calendar = self.profile.calendar.clone();
        let breaks = input(&calendar.swipe_break.to_string(), window, cx);
        let rounding = choice(vec!["Keep recorded minute", "Floor to ten minutes"], window, cx);
        rounding.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath { row: usize::from(calendar.round_swipes), ..IndexPath::default() }), window, cx);
        });
        let fallback = choice(vec!["Skip missing logout", "Estimate on office days"], window, cx);
        let view = cx.entity().downgrade();
        let month = self.month;
        window.open_dialog(cx, move |dialog, _, _| {
            let (path, date, time, format, breaks, rounding, fallback, view) =
                (path.clone(), date.clone(), time.clone(), format.clone(), breaks.clone(), rounding.clone(), fallback.clone(), view.clone());
            let calendar = calendar.clone();
            dialog.title("Import swipe CSV").child(v_flex().gap_2()
                .child(entry_field("CSV file path", &path))
                .child(entry_field("Date column", &date)).child(entry_field("Time column", &time))
                .child(entry_field("CSV date format", &format)).child(entry_field("Break minutes", &breaks))
                .child(field("Rounding", select(&rounding))).child(field("Missing logout", select(&fallback))))
                .footer(confirm_footer("Preview import")).on_ok(move |_, window, cx| {
                    let Ok(break_minutes) = value(&breaks, cx).parse() else {
                        window.push_notification("Enter a whole number for the break.", cx);
                        return false;
                    };
                    let file = PathBuf::from(value(&path, cx));
                    if file.as_os_str().is_empty() {
                        window.push_notification("Enter the CSV file path.", cx);
                        return false;
                    }
                    let mapping = Mapping {
                        date: value(&date, cx), time: value(&time, cx), date_format: value(&format, cx),
                        floor_to_ten: selected_index(&rounding, cx) == 1, break_minutes,
                        estimate_missing_logout: selected_index(&fallback, cx) == 1,
                        calendar: calendar.clone(),
                    };
                    let view = view.clone();
                    let _ = view.update(cx, |view, cx| view.report(Ok(()), "Reading swipe CSV…", cx));
                    let work = cx.background_spawn(async move { swipes::read(&file, &mapping) });
                    window.spawn(cx, async move |cx| {
                        let result = work.await;
                        let _ = cx.update(|window, cx| view.update(cx, |view, cx| {
                            if view.month != month || !view.can_switch_day(cx) {
                                window.push_notification("Return to the original month and reopen the swipe import.", cx);
                                return;
                            }
                            match result {
                                Ok(mut days) => {
                                    days.retain(|day| day.date.year() == month.year() && day.date.month() == month.month());
                                    view.preview_swipes(days, window, cx);
                                }
                                Err(error) => {
                                    window.push_notification(format!("{error:#}"), cx);
                                    view.report(Err(error), "", cx);
                                }
                            }
                        }));
                    }).detach();
                    true
                })
        });
    }

    fn preview_swipes(&mut self, mut days: Vec<SwipeDay>, window: &mut Window, cx: &mut Context<Self>) {
        for day in &mut days {
            if self.days.iter().any(|(date, entry)| *date == day.date &&
                (entry.login.is_some() || self.profile.calendar.is_full_day_leave(*date, entry) || entry.additions > 0)) {
                day.entry = None;
                day.note.push_str("Existing times or leave. Skipped.");
            }
        }
        let count = days.iter().filter(|day| day.entry.is_some()).count();
        let view = cx.entity().downgrade();
        self.report(Ok(()), "", cx);
        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            let days = days.clone();
            let preview = div().id("swipe-preview").max_h(px(330.)).overflow_y_scrollbar()
                .children(days.iter().map(|day| {
                    let raw = day.evidence.iter().map(|event| format!("#{} {}", event.row, event.time)).collect::<Vec<_>>().join(", ");
                    let interval = day.entry.as_ref().map_or_else(|| "Skipped".into(), |entry| format!("{}–{}",
                        crate::timesheet::time_text(entry.login), crate::timesheet::time_text(entry.logout)));
                    v_flex().gap_1().py_2()
                        .child(format!("{} · {interval}", day.date))
                        .child(div().text_xs().child(raw))
                        .when(!day.note.is_empty(), |row| row.child(div().text_xs().child(day.note.clone())))
                }));
            dialog.title("Preview swipe import")
                .child(v_flex().gap_2().child(format!("{count} eligible days in the open month.")).child(preview))
                .footer(DialogFooter::new().gap_2()
                    .child(DialogClose::new().child(command_button("cancel-swipes").label("Cancel")))
                    .child(DialogAction::new().child(command_button("confirm-swipes").label("Import eligible days").primary().disabled(count == 0))))
                .on_ok(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        if count == 0 || !this.can_switch_day(cx) { return false; }
                        let result = this.store.import_swipes(&days);
                        match result {
                            Ok(imported) => {
                                let result = this.reload(cx);
                                if result.is_ok() { this.load_editor(window, cx); }
                                dialog_result(this, result, &format!("Imported {imported} days."), window, cx)
                            }
                            Err(error) => dialog_result(this, Err(error), "", window, cx),
                        }
                    }).unwrap_or(false)
                })
        });
    }
}

fn value(input: &Entity<InputState>, cx: &App) -> String { input.read(cx).value().trim().to_owned() }

fn corrected_punch_time(
    fields: &[Entity<InputState>; 2],
    original: DateTime<Utc>,
    timezone: chrono_tz::Tz,
    cx: &App,
) -> Result<DateTime<Utc>> {
    let date = NaiveDate::parse_from_str(&value(&fields[0], cx), "%Y-%m-%d")
        .context("Enter a date in YYYY-MM-DD format.")?;
    let time_input = value(&fields[1], cx);
    let time = parse_time(&time_input)?.context("Choose a time for both ends of the session.")?;
    let previous = original.with_timezone(&timezone);
    if date == previous.date_naive() && time_input == time_text(Some(previous.time())) {
        return Ok(original);
    }
    timezone.from_local_datetime(&date.and_time(time)).single()
        .map(|instant| instant.with_timezone(&Utc))
        .context("That time is skipped or repeated in the reporting timezone. Choose an unambiguous time.")
}

fn browse_repository(path: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let result = cx.prompt_for_paths(PathPromptOptions {
        files: false, directories: true, multiple: false,
        prompt: Some("Select a Git working tree".into()),
    });
    let path = path.downgrade();
    window.spawn(cx, async move |cx| {
        let result = result.await.context("The folder picker closed unexpectedly.").and_then(|result| result);
        let _ = cx.update(|window, cx| match result {
            Ok(Some(paths)) => {
                if let Some(selected) = paths.first() {
                    let _ = path.update(cx, |state, cx| {
                        state.set_value(selected.to_string_lossy().into_owned(), window, cx);
                    });
                }
            }
            Ok(None) => {}
            Err(error) => window.push_notification(format!("{error:#}"), cx),
        });
    }).detach();
}

fn dialog_result(view: &mut Desktop, result: Result<()>, message: &str, window: &mut Window, cx: &mut Context<Desktop>) -> bool {
    if let Err(error) = &result { window.push_notification(format!("{error:#}"), cx); }
    view.report(result, message, cx)
}

pub(super) fn confirm_footer(label: &'static str) -> DialogFooter {
    DialogFooter::new().gap_2()
        .child(DialogClose::new().child(command_button("cancel").label("Cancel")))
        .child(DialogAction::new().child(command_button("confirm").label(label).primary()))
}

fn title(text: impl Into<SharedString>) -> Div { div().text_base().font_semibold().child(text.into()) }

fn module(id: &'static str) -> impl ParentElement + IntoElement {
    v_flex().id(id).flex_1().min_h_0().min_w_0().gap_3().p_4().overflow_y_scrollbar()
}

fn card(cx: &App) -> Div {
    v_flex().p_3().gap_3().border_1().rounded_md().border_color(cx.theme().border).bg(cx.theme().background)
}

fn panel(cx: &App) -> Div {
    v_flex().rounded(px(6.)).border_1().border_color(cx.theme().border).bg(cx.theme().background)
}

fn panel_header(label: impl Into<SharedString>, cx: &App) -> Div {
    h_flex().min_h(px(43.)).px_3().gap_2().justify_between().border_b_1().border_color(cx.theme().border)
        .child(div().text_size(px(13.)).font_semibold().child(label.into()))
}

fn panel_body() -> Div {
    v_flex().p_3().gap_2()
}

fn muted(label: impl Into<SharedString>, cx: &App) -> Div {
    div().text_size(px(12.)).text_color(cx.theme().muted_foreground).child(label.into())
}

fn scan_message((failed, message): &(bool, String), cx: &App) -> Div {
    muted(message.clone(), cx).when(*failed, |message| message.text_color(cx.theme().danger))
}

fn review_link(label: &'static str, summary: impl Into<SharedString>, button: Button, cx: &App) -> Div {
    h_flex().justify_between().gap_3().py_1()
        .child(v_flex().gap_1().min_w_0()
            .child(div().text_size(px(13.)).font_semibold().child(label)).child(muted(summary, cx)))
        .child(button.flex_shrink_0())
}
