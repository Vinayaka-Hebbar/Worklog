use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::{WindowExt as _, checkbox::Checkbox, input::InputContentType};

use super::*;
use crate::{
    ai::{MonthRequest, Provider, Suggestion},
    timesheet::{TrackedTime, hours, reporting_day_bounds, time_text, tracked_project_minutes},
};

struct MonthFill {
    desktop: WeakEntity<Desktop>,
    month: NaiveDate,
    profile: Profile,
    provider: Provider,
    stage: Stage,
    error: Option<String>,
}

enum Stage {
    Scanning,
    Preview(Arc<MonthRequest>),
    Sending,
    Review(Review),
    Failed,
}

struct Review {
    before: BTreeMap<NaiveDate, Entry>,
    timings: BTreeMap<NaiveDate, TrackedTime>,
    punches: BTreeMap<NaiveDate, Vec<Punch>>,
    rows: Vec<ReviewRow>,
}

struct ReviewRow {
    date: NaiveDate,
    project: usize,
    name: String,
    description: Option<Entity<TextareaState>>,
    minutes: Option<i32>,
    commits: Vec<String>,
    approve_description: bool,
    approve_minutes: bool,
}

impl Desktop {
    pub(super) fn open_month_fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch_day(cx) {
            return;
        }
        let provider = match self.store.ai_provider() {
            Ok(Some(provider)) => provider,
            Ok(None) => {
                window.push_notification("Set up a provider in Settings → Integrations first.", cx);
                return;
            }
            Err(error) => {
                self.report(Err(error), "", cx);
                return;
            }
        };
        let filter = selected_index(&self.project_filter, cx)
            .checked_sub(1)
            .and_then(|index| self.projects.get(index))
            .map(|project| project.id);
        let repositories: Vec<_> = self
            .repositories
            .iter()
            .filter(|repository| filter.is_none_or(|project| repository.project == project))
            .cloned()
            .collect();
        if repositories.is_empty() {
            window.push_notification(
                "Connect a Git repository to a project in this selection first.",
                cx,
            );
            return;
        }
        let month = self.month;
        let profile = self.profile.clone();
        let timezone = profile.timezone;
        let desktop = cx.entity().downgrade();
        let scanner = cx.background_spawn({
            let provider = provider.clone();
            async move {
                MonthRequest::new(
                    &provider,
                    crate::evidence::month_history(&repositories, month, timezone)?,
                )
            }
        });
        let fill = cx.new(|cx: &mut Context<MonthFill>| {
            cx.spawn(async move |fill, cx| {
                let scanned = scanner.await;
                let _ = fill.update(cx, |fill, cx| {
                    match scanned {
                        Ok(request) => fill.stage = Stage::Preview(Arc::new(request)),
                        Err(error) => {
                            fill.stage = Stage::Failed;
                            fill.error = Some(format!("{error:#}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            MonthFill {
                desktop,
                month,
                profile,
                provider,
                stage: Stage::Scanning,
                error: None,
            }
        });
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(format!("Fill {} with AI", month.format("%B %Y")))
                .width(px(620.))
                .child(fill.clone())
        });
    }
}

pub(super) fn configure_provider(desktop: WeakEntity<Desktop>, window: &mut Window, cx: &mut App) {
    let current = match desktop
        .update(cx, |view, _| view.store.ai_provider())
        .context("Worklog has closed.")
        .and_then(|result| result)
    {
        Ok(current) => current,
        Err(error) => {
            window.push_notification(format!("{error:#}"), cx);
            return;
        }
    };
    let configured = current.is_some();
    let endpoint = input(
        current
            .as_ref()
            .map_or("https://api.openai.com/v1", Provider::endpoint),
        window,
        cx,
    );
    let model = input(current.as_ref().map_or("", Provider::model), window, cx);
    let key = cx.new(|cx| InputState::new(window, cx).masked(true));
    window.open_dialog(cx, move |dialog, _, _| {
        let (endpoint, model, key, desktop) = (endpoint.clone(), model.clone(), key.clone(), desktop.clone());
        let disable = desktop.clone();
        dialog.title("AI month-fill provider").width(px(480.))
            .child(v_flex().gap_3()
                .child(entry_field("OpenAI-compatible URL", &endpoint))
                .child(entry_field("Model", &model))
                .child(field("API key", control_input(&key).content_type(InputContentType::Password).aria_label("API key")))
                .child(div().text_sm().child("Leave the key blank to reuse a stored key or to use an unauthenticated loopback provider."))
                .when(configured, |body| body.child(command_button("disable-month-provider").ghost().label("Turn off AI")
                    .on_click(move |_, window, cx| {
                        match disable.update(cx, |view, _| view.store.save_ai_provider(None))
                            .context("Worklog has closed.").and_then(|result| result) {
                            Ok(()) => window.close_dialog(cx),
                            Err(error) => window.push_notification(format!("{error:#}"), cx),
                        }
                    }))))
            .footer(super::modules::confirm_footer("Save provider"))
            .on_ok(move |_, window, cx| {
                let result: Result<()> = (|| {
                    let provider = Provider::new(&endpoint.read(cx).value(), &model.read(cx).value())?;
                    let secret = key.read(cx).text().to_string();
                    provider.save_key(&secret)?;
                    desktop.update(cx, |view, _| view.store.save_ai_provider(Some(&provider)))
                        .context("Worklog has closed.")??;
                    Ok(())
                })();
                match result {
                    Ok(()) => true,
                    Err(error) => {
                        window.push_notification(format!("{error:#}"), cx);
                        false
                    }
                }
            })
    });
}

impl MonthFill {
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Preview(request) = &self.stage else {
            return;
        };
        let request = request.clone();
        self.stage = Stage::Sending;
        self.error = None;
        cx.notify();
        let work = cx.background_spawn({
            let request = request.clone();
            async move { request.send() }
        });
        cx.spawn_in(window, async move |fill, cx| {
            let response = work.await;
            let _ = fill.update_in(cx, |fill, window, cx| {
                let review =
                    response.and_then(|suggestions| fill.prepare_review(suggestions, window, cx));
                match review {
                    Ok(review) => fill.stage = Stage::Review(review),
                    Err(error) => {
                        fill.stage = Stage::Preview(request);
                        fill.error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prepare_review(
        &self,
        suggestions: Vec<Suggestion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Review> {
        let (before, timings, reviewed_punches, planned) = self
            .desktop
            .update(cx, |desktop, cx| -> Result<_> {
                ensure!(
                    desktop.month == self.month && !desktop.editor.dirty(cx),
                    "The open entry or month changed. Generate a fresh draft."
                );
                ensure!(
                    desktop.profile.timezone == self.profile.timezone
                        && desktop.profile.calendar == self.profile.calendar,
                    "The reporting calendar changed. Generate a fresh draft."
                );
                let before: BTreeMap<_, _> = desktop.store.month(self.month)?.into_iter().collect();
                let mut requested = BTreeMap::<_, BTreeSet<_>>::new();
                for suggestion in suggestions
                    .iter()
                    .filter(|suggestion| suggestion.use_tracked_time)
                {
                    requested
                        .entry(suggestion.date)
                        .or_default()
                        .insert(suggestion.project);
                }
                let mut timings = BTreeMap::new();
                let mut reviewed_punches = BTreeMap::new();
                let mut minutes = BTreeMap::new();
                for (date, projects) in requested {
                    let Some(entry) = before.get(&date) else {
                        continue;
                    };
                    if self.profile.calendar.is_full_day_leave(date, entry) {
                        continue;
                    }
                    let bounds = reporting_day_bounds(date, self.profile.timezone)?;
                    let punches = desktop.store.closed_punches_between(bounds.0, bounds.1)?;
                    let intervals = punches
                        .iter()
                        .filter_map(|punch| punch.end.map(|end| (punch.project, punch.start, end)));
                    let Some(parts) = tracked_project_minutes(bounds, intervals) else {
                        continue;
                    };
                    let totals = entry.totals(date, &self.profile.calendar);
                    let empty_timing = entry.login.is_none()
                        && entry.logout.is_none()
                        && entry.breaks == 0
                        && entry.additions == 0;
                    let timing = if empty_timing {
                        TrackedTime::for_day(
                            bounds,
                            self.profile.timezone,
                            punches
                                .iter()
                                .filter_map(|punch| punch.end.map(|end| (punch.start, end)))
                                .collect(),
                        )
                    } else {
                        None
                    };
                    let mut remaining = timing
                        .as_ref()
                        .map_or(totals.actual, |timing| timing.minutes)
                        - totals.allocated;
                    for (project, amount) in parts {
                        if projects.contains(&project)
                            && desktop.projects.iter().any(|item| item.id == project)
                            && entry
                                .allocations
                                .get(project)
                                .is_none_or(|allocation| allocation.minutes == 0)
                            && amount <= remaining
                        {
                            minutes.insert((date, project), amount);
                            remaining -= amount;
                        }
                    }
                    if let Some(timing) = timing {
                        timings.insert(date, timing);
                    }
                    reviewed_punches.insert(date, punches);
                }
                let planned: Vec<_> = suggestions
                    .into_iter()
                    .filter_map(|suggestion| {
                        let entry = before.get(&suggestion.date)?;
                        if self
                            .profile
                            .calendar
                            .is_full_day_leave(suggestion.date, entry)
                        {
                            return None;
                        }
                        let project = desktop
                            .projects
                            .iter()
                            .find(|project| project.id == suggestion.project)?;
                        let description = suggestion.description.filter(|_| {
                            entry
                                .allocations
                                .get(project.id)
                                .is_none_or(|allocation| allocation.activity.trim().is_empty())
                        });
                        let minutes = minutes.get(&(suggestion.date, project.id)).copied();
                        (description.is_some() || minutes.is_some()).then_some((
                            suggestion.date,
                            project.id,
                            project.name.clone(),
                            description,
                            minutes,
                            suggestion.commits,
                        ))
                    })
                    .collect();
                Ok((before, timings, reviewed_punches, planned))
            })
            .context("Worklog has closed.")??;

        let rows = planned
            .into_iter()
            .map(|(date, project, name, description, minutes, commits)| {
                let description = description.map(|text| textarea(&text, window, cx));
                ReviewRow {
                    date,
                    project,
                    name,
                    approve_description: description.is_some(),
                    approve_minutes: minutes.is_some(),
                    description,
                    minutes,
                    commits,
                }
            })
            .collect();
        Ok(Review {
            before,
            timings,
            punches: reviewed_punches,
            rows,
        })
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Review(review) = &self.stage else {
            return;
        };
        let result = (|| {
            let mut changed = BTreeMap::<NaiveDate, Entry>::new();
            let mut approved_punches = BTreeMap::new();
            for row in &review.rows {
                if !row.approve_description && !row.approve_minutes {
                    continue;
                }
                let before = &review.before[&row.date];
                let entry = changed.entry(row.date).or_insert_with(|| before.clone());
                if row.approve_minutes
                    && let Some(minutes) = row.minutes
                {
                    approved_punches.insert(row.date, review.punches[&row.date].as_slice());
                    if let Some(timing) = review.timings.get(&row.date) {
                        entry.login = Some(timing.login);
                        entry.logout = Some(timing.logout);
                        entry.breaks = timing.breaks;
                        entry.additions = timing.additions;
                        entry.estimated_logout = false;
                    }
                    entry.allocation_mut(row.project).minutes = minutes;
                }
                if row.approve_description
                    && let Some(description) = &row.description
                {
                    let text = description.read(cx).value();
                    ensure!(
                        !text.trim().is_empty(),
                        "Enter an activity or deselect its approval."
                    );
                    entry.allocation_mut(row.project).activity = text.trim().to_owned();
                }
            }
            let changes: Vec<_> = changed
                .into_iter()
                .map(|(date, entry)| (date, review.before[&date].clone(), entry))
                .collect();
            ensure!(!changes.is_empty(), "Select at least one change to apply.");
            let count = changes.len();
            self.desktop
                .update(cx, |desktop, cx| -> Result<()> {
                    ensure!(
                        desktop.month == self.month && !desktop.editor.dirty(cx),
                        "Save or revert your current entry, then generate a fresh draft."
                    );
                    desktop
                        .store
                        .apply_month_fill(&changes, &approved_punches, &self.profile)?;
                    desktop.reload(cx)?;
                    desktop.load_editor(window, cx);
                    desktop.report(
                        Ok(()),
                        format!("Applied approved changes to {count} days."),
                        cx,
                    );
                    Ok(())
                })
                .context("Worklog has closed.")??;
            Ok(())
        })();
        match result {
            Ok(()) => window.close_dialog(cx),
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                cx.notify();
            }
        }
    }
}

impl Render for MonthFill {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::scroll::ScrollableElement as _;

        let theme = cx.theme();
        let body_height = window.viewport_size().height * 0.56;
        let mut footer = h_flex().justify_end().gap_2().child(
            command_button("close-month-fill")
                .label("Close")
                .on_click(|_, window, cx| window.close_dialog(cx)),
        );
        let body = match &self.stage {
            Stage::Scanning => div()
                .child("Scanning Git history locally…")
                .into_any_element(),
            Stage::Sending => div().child("Waiting for the provider…").into_any_element(),
            Stage::Failed => div().into_any_element(),
            Stage::Preview(request) => {
                footer = footer.child(
                    command_button("send-month-fill")
                        .primary()
                        .label("Send request")
                        .on_click(cx.listener(|fill, _, window, cx| fill.send(window, cx))),
                );
                let payload = request.payload().to_owned();
                let copy = payload.clone();
                v_flex().gap_2()
                    .child(div().text_sm().child(self.provider.endpoint().to_owned()))
                    .child(div().text_xs().text_color(theme.muted_foreground)
                        .child("The request contains Git history categories and temporary IDs. Review the outgoing JSON before sending."))
                    .child(div().id("month-fill-payload").max_h(body_height).overflow_scroll().p_2()
                        .bg(theme.secondary).rounded(CONTROL_RADIUS).text_xs().font_family("monospace")
                        .children(payload.lines().map(|line| {
                            div().whitespace_nowrap().child(line.replace(' ', "\u{00a0}"))
                        })))
                    .child(command_button("copy-month-fill").ghost().label("Copy request")
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))))
                    .into_any_element()
            }
            Stage::Review(review) => {
                footer = footer.child(
                    command_button("apply-month-fill")
                        .primary()
                        .label("Apply selected changes")
                        .disabled(
                            !review
                                .rows
                                .iter()
                                .any(|row| row.approve_description || row.approve_minutes),
                        )
                        .on_click(cx.listener(|fill, _, window, cx| fill.apply(window, cx))),
                );
                v_flex().gap_2()
                    .child(div().text_xs().text_color(theme.muted_foreground)
                        .child("Review each proposal. Existing descriptions and project minutes are preserved."))
                    .when(review.rows.is_empty(), |body| body.child("There are no eligible changes to apply."))
                    .child(v_flex().id("month-fill-review").max_h(body_height).overflow_y_scrollbar().gap_2()
                        .children(review.rows.iter().enumerate().map(|(index, row)| {
                            let references = row.commits.iter().map(|commit| commit.chars().take(10).collect::<String>())
                                .collect::<Vec<_>>().join(", ");
                            v_flex().gap_2().p_2().border_1().border_color(theme.border).rounded(CONTROL_RADIUS)
                                .child(div().font_semibold().child(format!("{} · {}", row.date.format("%d %b"), row.name)))
                                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("Git evidence · {references}")))
                                .when_some(row.description.as_ref(), |card, text| {
                                    card.child(Checkbox::new(("month-description", index)).label("Apply activity description")
                                        .checked(row.approve_description)
                                        .on_click(cx.listener(move |fill, checked: &bool, _, cx| {
                                            if let Stage::Review(review) = &mut fill.stage {
                                                review.rows[index].approve_description = *checked;
                                                cx.notify();
                                            }
                                        })))
                                        .child(field("Activity description", Textarea::new(text).small()))
                                })
                                .when_some(row.minutes, |card, minutes| {
                                    card.child(Checkbox::new(("month-minutes", index))
                                        .label(format!("Apply {} h of tracked project time", hours(minutes)))
                                        .checked(row.approve_minutes)
                                        .on_click(cx.listener(move |fill, checked: &bool, _, cx| {
                                            if let Stage::Review(review) = &mut fill.stage {
                                                review.rows[index].approve_minutes = *checked;
                                                cx.notify();
                                            }
                                        })))
                                        .when_some(review.timings.get(&row.date), |card, timing| {
                                            card.child(div().text_xs().text_color(theme.muted_foreground).child(format!(
                                                "Also fill day timing · {}–{} · {} min break · {} min additional",
                                                time_text(Some(timing.login)), time_text(Some(timing.logout)),
                                                timing.breaks, timing.additions,
                                            )))
                                        })
                                })
                        })))
                    .into_any_element()
            }
        };
        v_flex()
            .gap_3()
            .child(body)
            .when_some(self.error.clone(), |body, error| {
                body.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(footer)
    }
}
