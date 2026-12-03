use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::{
    WindowExt as _,
    checkbox::Checkbox,
    input::InputEvent,
    message::{Message, MessageAlignment, MessageContent, MessageHeader},
    message_scroller::{MessageScroller, MessageScrollerState},
    popover::Popover,
};

use super::ai_request_preview::AiRequestPreview;
use super::*;
use crate::{
    ai::{CommitEvidence, MonthConversation, MonthRequest, Provider, Suggestion},
    evidence::WorkingFile,
    timesheet::{TrackedTime, hours, reporting_day_bounds, time_text, tracked_project_minutes},
};

struct MonthFill {
    parent: AnyWindowHandle,
    desktop: WeakEntity<Desktop>,
    month: NaiveDate,
    profile: Profile,
    entries: Arc<Vec<(NaiveDate, Entry)>>,
    provider: Provider,
    stage: Stage,
    error: Option<String>,
    focus: FocusHandle,
    _appearance: Subscription,
}

enum Stage {
    Scanning,
    Preview(Arc<MonthRequest>, Entity<AiRequestPreview>),
    Sending,
    Review(Box<Review>),
    Failed,
}

struct Review {
    before: BTreeMap<NaiveDate, Entry>,
    timings: BTreeMap<NaiveDate, TrackedTime>,
    punches: BTreeMap<NaiveDate, Vec<Punch>>,
    rows: Vec<ReviewRow>,
    missing_dates: Vec<NaiveDate>,
    chat: ReviewChat,
}

struct ReviewChat {
    request: Arc<MonthRequest>,
    conversation: MonthConversation,
    input: Entity<TextareaState>,
    scroll: Entity<MessageScrollerState>,
    messages: Vec<(bool, SharedString)>,
    pending: bool,
    error: Option<String>,
    _input_changes: Subscription,
}

struct ReviewRow {
    date: NaiveDate,
    project: usize,
    name: String,
    description: Option<Entity<TextareaState>>,
    minutes: Option<i32>,
    commits: Vec<CommitEvidence>,
    files: Vec<WorkingFile>,
    confirmed_description: bool,
    ai_description: String,
    note: Option<&'static str>,
    show_evidence: bool,
    approve_description: bool,
    approve_minutes: bool,
}

impl Desktop {
    pub(super) fn open_month_fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(existing) = self.month_fill_window
            && existing
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        if !self.can_switch_day(cx) {
            return;
        }
        let provider = match self.store.ai_provider() {
            Ok(Some(provider)) => provider,
            Ok(None) => {
                window.push_notification(
                    "Select a provider and enable AI in Settings → Integrations.",
                    cx,
                );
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
        let entries = match self.store.month(month) {
            Ok(entries) => Arc::new(entries),
            Err(error) => {
                self.report(Err(error), "", cx);
                return;
            }
        };
        let timezone = profile.timezone;
        let desktop = cx.entity().downgrade();
        let parent = window.window_handle();
        let parent_bounds = window.bounds();
        let size = size(px(960.), px(680.));
        let origin = point(
            parent_bounds.origin.x + (parent_bounds.size.width - size.width).max(px(0.)) / 2.,
            parent_bounds.origin.y + (parent_bounds.size.height - size.height).max(px(0.)) / 2.,
        );
        let options = WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Fill {} with AI", month.format("%B %Y")).into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })),
            window_min_size: Some(gpui_kit::size(px(720.), px(440.))),
            ..Default::default()
        };
        let scanner = cx.background_spawn({
            let provider = provider.clone();
            let entries = entries.clone();
            let calendar = profile.calendar.clone();
            async move {
                MonthRequest::new(
                    &provider,
                    crate::evidence::month_history(&repositories, month, timezone)?,
                    crate::evidence::changed_working_files(&repositories, month, timezone)?,
                    &calendar,
                    &entries,
                )
            }
        });
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            appearance::refresh_caption(window, cx);
            cx.new(|cx: &mut Context<MonthFill>| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            let caption = cx.observe_window_activation(window, |_, window, cx| {
                appearance::refresh_caption(window, cx);
            });
            cx.spawn(async move |fill, cx| {
                let scanned = scanner.await;
                let _ = fill.update(cx, |fill, cx| {
                    match scanned {
                        Ok(request) => {
                            let preview = cx.new(|_| AiRequestPreview::new(
                                &fill.provider,
                                request.payload(),
                                "Send the selected month’s saved timesheet records, including leave, recorded times and project allocations, along with Git subjects and change metadata. Repository paths, commit bodies and source files stay local.",
                            ));
                            fill.stage = Stage::Preview(Arc::new(request), preview);
                        }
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
                parent,
                desktop,
                month,
                profile,
                entries,
                provider,
                stage: Stage::Scanning,
                error: None,
                focus,
                _appearance: caption,
            }
            })
        });
        match opened {
            Ok((window, _)) => self.month_fill_window = Some(window),
            Err(error) => {
                self.report(Err(error.context("Could not open month fill.")), "", cx);
            }
        }
    }
}

impl MonthFill {
    fn validate_request(&self, cx: &mut Context<Self>) -> Result<()> {
        self.desktop.update(cx, |desktop, _| {
            ensure!(desktop.store.ai_provider()?.as_ref() == Some(&self.provider),
                "The active AI provider changed. Reopen month fill to preview a fresh request.");
            let profile = desktop.store.profile()?;
            ensure!(profile.timezone == self.profile.timezone && profile.calendar == self.profile.calendar
                && desktop.store.month(self.month)? == *self.entries,
                "Saved timesheet records or the reporting calendar changed. Reopen month fill to preview a fresh request.");
            Ok(())
        }).context("Worklog has closed.")?
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Preview(request, preview) = &self.stage else {
            return;
        };
        if let Err(error) = self.validate_request(cx) {
            self.error = Some(format!("{error:#}"));
            cx.notify();
            return;
        }
        let request = request.clone();
        let preview = preview.clone();
        self.stage = Stage::Sending;
        self.error = None;
        cx.notify();
        let lookup = cx.background_spawn({
            let request = request.clone();
            async move { request.request_records_tool() }
        });
        cx.spawn_in(window, async move |fill, cx| {
            let ready = lookup.await.and_then(|record_call_id| {
                fill.update_in(cx, |fill, _, cx| fill.validate_request(cx))
                    .context("Month fill has closed.")??;
                Ok(record_call_id)
            });
            let response = match ready {
                Ok(record_call_id) => {
                    let draft_request = request.clone();
                    cx.background_executor()
                        .spawn(async move {
                            draft_request
                                .send(&record_call_id)
                                .map(|reply| (reply, record_call_id))
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            let _ = fill.update_in(cx, |fill, window, cx| {
                let review = response.and_then(|(reply, record_call_id)| {
                    let (conversation, suggestions) = MonthConversation::new(reply, record_call_id);
                    let input = cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .rows(3)
                            .placeholder("Make the descriptions shorter")
                    });
                    let input_changes = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change) {
                            cx.notify();
                        }
                    });
                    let chat = ReviewChat {
                        request: request.clone(),
                        conversation,
                        input,
                        scroll: cx.new(|cx| MessageScrollerState::new(0, cx)),
                        messages: Vec::new(),
                        pending: false,
                        error: None,
                        _input_changes: input_changes,
                    };
                    fill.prepare_review(suggestions, chat, window, cx)
                });
                match review {
                    Ok(review) => fill.stage = Stage::Review(Box::new(review)),
                    Err(error) => {
                        fill.stage = Stage::Preview(request, preview);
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
        chat: ReviewChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Review> {
        let (before, timings, reviewed_punches, planned, missing_dates) =
            self.desktop
                .update(cx, |desktop, _| -> Result<_> {
                    ensure!(
                        desktop.profile.timezone == self.profile.timezone
                            && desktop.profile.calendar == self.profile.calendar,
                        "The reporting calendar changed. Generate a fresh draft."
                    );
                    let current = desktop.store.month(self.month)?;
                    ensure!(
                        current == *self.entries,
                        "Saved timesheet records changed. Generate a fresh draft."
                    );
                    let before: BTreeMap<_, _> = current.into_iter().collect();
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
                        let intervals = punches.iter().filter_map(|punch| {
                            punch.end.map(|end| (punch.project, punch.start, end))
                        });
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
                    let evidence_dates: BTreeSet<_> = suggestions
                        .iter()
                        .map(|suggestion| suggestion.date)
                        .collect();
                    let missing_dates = before
                        .iter()
                        .filter_map(|(date, entry)| {
                            (!evidence_dates.contains(date)
                                && !self.profile.calendar.is_full_day_leave(*date, entry))
                            .then_some(*date)
                        })
                        .collect();
                    let planned: Vec<_> = suggestions
                        .into_iter()
                        .filter_map(|suggestion| {
                            let entry = before.get(&suggestion.date)?;
                            let project = desktop
                                .projects
                                .iter()
                                .find(|project| project.id == suggestion.project)?;
                            let note =
                                if self
                                    .profile
                                    .calendar
                                    .is_full_day_leave(suggestion.date, entry)
                                {
                                    Some("Full-day leave")
                                } else if entry.allocations.get(project.id).is_some_and(
                                    |allocation| !allocation.activity.trim().is_empty(),
                                ) {
                                    Some("Existing activity kept")
                                } else {
                                    None
                                };
                            let description = note
                                .is_none()
                                .then(|| suggestion.description.unwrap_or_default());
                            let minutes = minutes.get(&(suggestion.date, project.id)).copied();
                            Some((
                                suggestion.date,
                                project.id,
                                project.name.clone(),
                                description,
                                minutes,
                                suggestion.commits,
                                suggestion.files,
                                suggestion.confirmed_description,
                                note,
                            ))
                        })
                        .collect();
                    Ok((before, timings, reviewed_punches, planned, missing_dates))
                })
                .context("Worklog has closed.")??;

        let rows = planned
            .into_iter()
            .map(
                |(
                    date,
                    project,
                    name,
                    description,
                    minutes,
                    commits,
                    files,
                    confirmed_description,
                    note,
                )| {
                    let ai_description = description.clone().unwrap_or_default();
                    let approve_description = confirmed_description && !ai_description.is_empty();
                    let description = description.map(|text| textarea(&text, window, cx));
                    ReviewRow {
                        date,
                        project,
                        name,
                        approve_description,
                        approve_minutes: minutes.is_some(),
                        description,
                        minutes,
                        commits,
                        files,
                        confirmed_description,
                        ai_description,
                        note,
                        show_evidence: false,
                    }
                },
            )
            .collect();
        Ok(Review {
            before,
            timings,
            punches: reviewed_punches,
            rows,
            missing_dates,
            chat,
        })
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Review(review) = &self.stage else {
            return;
        };
        if review.chat.pending {
            return;
        }
        let result =
            (|| {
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
                self.parent
                    .update(cx, |_, parent, cx| {
                        self.desktop.update(cx, |desktop, cx| -> Result<()> {
                    ensure!(
                        desktop.month != self.month || !desktop.editor.dirty(cx),
                        "Save or revert the open timesheet entry before applying these changes."
                    );
                    desktop
                        .store
                        .apply_month_fill(&changes, &approved_punches, &self.profile)?;
                    if desktop.month == self.month {
                        desktop.days = desktop.store.month(self.month)?;
                        desktop.load_editor(parent, cx);
                    }
                    desktop.report(
                        Ok(()),
                        format!("Applied approved changes to {count} days."),
                        cx,
                    );
                    Ok(())
                    })
                    })
                    .context("Worklog has closed.")?
                    .context("Worklog has closed.")??;
                Ok(())
            })();
        match result {
            Ok(()) => self.close(window, cx),
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                cx.notify();
            }
        }
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.remove_window();
        let _ = self
            .parent
            .update(cx, |_, parent, _| parent.activate_window());
    }

    fn refine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Stage::Review(review) = &self.stage else {
            return;
        };
        let instruction = review.chat.input.read(cx).value().trim().to_owned();
        if review.chat.pending || instruction.is_empty() {
            return;
        }
        let request_check = self.validate_request(cx);
        let Stage::Review(review) = &mut self.stage else {
            return;
        };
        let chat = &mut review.chat;
        if let Err(error) = request_check {
            chat.error = Some(format!("{error:#}"));
            cx.notify();
            return;
        }
        chat.pending = true;
        chat.error = None;
        cx.notify();
        let work = cx.background_spawn({
            let request = chat.request.clone();
            let conversation = chat.conversation.clone();
            let instruction = instruction.clone();
            async move { request.refine(&conversation, &instruction) }
        });
        cx.spawn_in(window, async move |fill, cx| {
            let response = work.await;
            let _ = fill.update_in(cx, |fill, window, cx| {
                let Stage::Review(review) = &mut fill.stage else {
                    return;
                };
                let chat = &mut review.chat;
                chat.pending = false;
                match response {
                    Ok(reply) => {
                        let mut updated = 0;
                        let mut kept = 0;
                        let mut suggestions: BTreeMap<_, _> = reply
                            .suggestions
                            .iter()
                            .filter_map(|suggestion| {
                                Some((
                                    (suggestion.date, suggestion.project),
                                    (
                                        suggestion.description.as_deref()?,
                                        suggestion.confirmed_description,
                                    ),
                                ))
                            })
                            .collect();
                        for row in &mut review.rows {
                            let Some((text, confirmed)) =
                                suggestions.remove(&(row.date, row.project))
                            else {
                                continue;
                            };
                            let Some(input) = &row.description else {
                                kept += 1;
                                continue;
                            };
                            if input.read(cx).value().as_ref() != row.ai_description {
                                kept += 1;
                                continue;
                            }
                            if row.ai_description == text && row.confirmed_description == confirmed
                            {
                                continue;
                            }
                            input.update(cx, |input, cx| input.set_value(text, window, cx));
                            row.ai_description = text.to_owned();
                            row.confirmed_description = confirmed;
                            row.approve_description &= confirmed;
                            updated += 1;
                        }
                        let status = match (updated, kept) {
                            (0, 0) => "No drafts changed.".to_owned(),
                            (updated, 0) => format!("Drafts updated · {updated}"),
                            (updated, kept) => format!(
                                "Drafts updated · {updated}  ·  Protected entries kept · {kept}"
                            ),
                        };
                        let message = reply.message.as_ref().map_or_else(
                            || status.clone(),
                            |message| format!("{message}\n{status}"),
                        );
                        chat.messages.push((true, instruction.clone().into()));
                        chat.messages.push((false, message.into()));
                        chat.conversation.remember(instruction, reply);
                        chat.scroll.update(cx, |scroll, cx| {
                            scroll.append(2, cx);
                            scroll.scroll_to_end(cx);
                        });
                        chat.input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    Err(error) => chat.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for MonthFill {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted, danger) = (theme.border, theme.muted_foreground, theme.danger);
        let background = theme.background;
        let foreground = theme.foreground;
        let font = theme.font_family.clone();
        let mut selected = None;
        let mut footer = h_flex().justify_end().gap_2().child(
            command_button("close-month-fill")
                .label("Close")
                .on_click(cx.listener(|fill, _, window, cx| fill.close(window, cx))),
        );
        let body = match &self.stage {
            Stage::Scanning => div()
                .child("Scanning Git history locally…")
                .into_any_element(),
            Stage::Sending => div().child("Waiting for the provider…").into_any_element(),
            Stage::Failed => div().into_any_element(),
            Stage::Preview(_, preview) => {
                footer = footer.child(
                    command_button("send-month-fill")
                        .primary()
                        .label("Send request")
                        .on_click(cx.listener(|fill, _, window, cx| fill.send(window, cx))),
                );
                preview.clone().into_any_element()
            }
            Stage::Review(review) => {
                let count: usize = review
                    .rows
                    .iter()
                    .map(|row| {
                        usize::from(row.approve_description) + usize::from(row.approve_minutes)
                    })
                    .sum();
                selected = Some(count);
                footer = footer.child(
                    command_button("apply-month-fill")
                        .primary()
                        .label("Apply selected")
                        .disabled(count == 0 || review.chat.pending)
                        .on_click(cx.listener(|fill, _, window, cx| fill.apply(window, cx))),
                );
                h_flex()
                    .size_full()
                    .items_stretch()
                    .child(review_body(review, cx))
                    .child(review_chat(&review.chat, cx))
                    .into_any_element()
            }
        };
        v_flex()
            .id("month-fill-window")
            .key_context("WorklogMonthFill")
            .track_focus(&self.focus)
            .on_action(cx.listener(|fill, _: &DismissMonthFill, window, cx| fill.close(window, cx)))
            .size_full()
            .bg(background)
            .text_color(foreground)
            .font_family(font)
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(if matches!(self.stage, Stage::Review(_)) {
                        body
                    } else {
                        div()
                            .id("month-fill-content")
                            .size_full()
                            .p_4()
                            .overflow_y_scrollbar()
                            .child(body)
                            .into_any_element()
                    }),
            )
            .when_some(self.error.clone(), |body, error| {
                body.child(div().px_4().py_2().text_color(danger).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(border)
                    .px_4()
                    .py_3()
                    .when_some(selected, |row, count| {
                        row.child(div().text_xs().text_color(muted).child(if count == 1 {
                            "1 change selected".to_owned()
                        } else {
                            format!("{count} changes selected")
                        }))
                    })
                    .child(footer.ml_auto().flex_shrink_0()),
            )
    }
}

fn review_body(review: &Review, cx: &mut Context<MonthFill>) -> Div {
    let muted = cx.theme().muted_foreground;
    let missing = review.missing_dates.len();
    v_flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .flex_shrink_0()
                .px_4()
                .py_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(if review.rows.len() == 1 {
                            "1 project entry".to_owned()
                        } else {
                            format!("{} project entries", review.rows.len())
                        }),
                )
                .when(missing > 0, |row| {
                    row.child(
                        Popover::new("month-coverage")
                            .anchor(Anchor::TopRight)
                            .trigger(
                                command_button("month-missing-dates")
                                    .ghost()
                                    .icon(IconName::ChevronDown)
                                    .label(if missing == 1 {
                                        "1 day without evidence".to_owned()
                                    } else {
                                        format!("{missing} days without evidence")
                                    }),
                            )
                            .child(
                                div()
                                    .max_w(px(260.))
                                    .text_sm()
                                    .child(day_ranges(&review.missing_dates)),
                            ),
                    )
                }),
        )
        .child(
            div()
                .id("month-fill-review")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .child(v_flex().gap_2().px_4().pb_4().children(
                    review.rows.iter().enumerate().map(|(index, row)| {
                        review_card(index, row, review.timings.get(&row.date), cx)
                    }),
                )),
        )
}

fn review_chat(chat: &ReviewChat, cx: &mut Context<MonthFill>) -> Div {
    let (border, muted, danger, bubble) = (
        cx.theme().border,
        cx.theme().muted_foreground,
        cx.theme().danger,
        cx.theme().muted,
    );
    let messages = chat.messages.clone();
    let transcript = MessageScroller::new(
        "month-fill-chat-messages",
        chat.scroll.clone(),
        move |index, _, _| {
            let (user, text) = &messages[index];
            Message::new()
                .id(("month-fill-chat-message", index))
                .alignment(if *user {
                    MessageAlignment::End
                } else {
                    MessageAlignment::Start
                })
                .header(
                    MessageHeader::new().content_inset(false).child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(if *user { "You" } else { "AI" }),
                    ),
                )
                .content(
                    MessageContent::new().child(
                        div()
                            .min_w_0()
                            .rounded_md()
                            .bg(bubble)
                            .px_2()
                            .py_1()
                            .child(text.clone()),
                    ),
                )
                .px_3()
                .py_1()
        },
    );
    v_flex()
        .w(relative(0.36))
        .max_w(px(400.))
        .min_w(px(245.))
        .min_h_0()
        .border_l_1()
        .border_color(border)
        .child(div().flex_shrink_0().px_3().py_3().font_semibold().child("Refine with AI"))
        .child(
            div().flex_1().min_h_0().when_else(
                chat.messages.is_empty(),
                |body| body.px_3().text_color(muted).child("Ask to revise a date or the whole month."),
                |body| body.child(transcript.size_full()),
            ),
        )
        .child(
            v_flex()
                .gap_2()
                .flex_shrink_0()
                .border_t_1()
                .border_color(border)
                .p_3()
                .when_some(chat.error.clone(), |composer, error| {
                    composer.child(div().text_xs().text_color(danger).child(error))
                })
                .child(
                    Textarea::new(&chat.input)
                        .small()
                        .disabled(chat.pending)
                        .aria_label("Month draft refinement message"),
                )
                .child(div().text_xs().text_color(muted).child(
                    "Sends your message, prior replies, and the previewed timesheet records and Git evidence.",
                ))
                .child(h_flex().justify_end().child(
                    command_button("send-month-refinement")
                        .outline()
                        .label(if chat.pending { "Waiting for AI…" } else { "Send" })
                        .disabled(chat.pending || chat.input.read(cx).value().trim().is_empty())
                        .on_click(cx.listener(|fill, _, window, cx| fill.refine(window, cx))),
                )),
        )
}

fn day_ranges(dates: &[NaiveDate]) -> String {
    let mut remaining = dates.iter().copied().peekable();
    let mut ranges = Vec::new();
    while let Some(first) = remaining.next() {
        let mut last = first;
        while let Some(next) = remaining.next_if(|next| Some(*next) == last.succ_opt()) {
            last = next;
        }
        ranges.push(if first == last {
            first.day().to_string()
        } else {
            format!("{}–{}", first.day(), last.day())
        });
    }
    dates.first().map_or_else(String::new, |date| {
        format!("{} {}", ranges.join(", "), date.format("%b"))
    })
}

fn review_card(
    index: usize,
    row: &ReviewRow,
    timing: Option<&TrackedTime>,
    cx: &mut Context<MonthFill>,
) -> Div {
    let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
    let heading = format!("{} · {}", row.date.format("%-d %b"), row.name);
    let status = row.note.or_else(|| {
        if row.ai_description.is_empty() {
            Some("No AI draft")
        } else if !row.confirmed_description {
            Some("Uncommitted evidence")
        } else {
            None
        }
    });
    v_flex()
        .gap_2()
        .p_3()
        .border_1()
        .border_color(border)
        .rounded_md()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .flex_wrap()
                .child(div().font_semibold().child(heading.clone()))
                .when_some(status, |header, status| {
                    header.child(status_badge(status, cx))
                }),
        )
        .child(review_evidence(index, row, cx))
        .when_some(row.description.as_ref(), |card, text| {
            card.child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_2()
                            .flex_wrap()
                            .child(div().text_sm().font_medium().child("Activity description"))
                            .child(
                                Checkbox::new(("month-description", index))
                                    .label("Include")
                                    .accessibility_label(format!(
                                        "Include activity description for {heading}"
                                    ))
                                    .checked(row.approve_description)
                                    .on_click(cx.listener(move |fill, checked: &bool, _, cx| {
                                        if let Stage::Review(review) = &mut fill.stage {
                                            review.rows[index].approve_description = *checked;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(
                        Textarea::new(text)
                            .small()
                            .aria_label(format!("Activity description for {heading}")),
                    )
                    .when(row.ai_description.is_empty(), |field| {
                        field.child(div().text_xs().text_color(muted).child(
                            "Review the evidence, then enter a description if you have one.",
                        ))
                    }),
            )
        })
        .when_some(row.minutes, |card, minutes| {
            card.child(
                v_flex()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        Checkbox::new(("month-minutes", index))
                            .label(format!("Include {} h of tracked time", hours(minutes)))
                            .checked(row.approve_minutes)
                            .on_click(cx.listener(move |fill, checked: &bool, _, cx| {
                                if let Stage::Review(review) = &mut fill.stage {
                                    review.rows[index].approve_minutes = *checked;
                                    cx.notify();
                                }
                            })),
                    )
                    .when_some(timing, |section, timing| {
                        section.child(div().text_xs().text_color(muted).child(format!(
                            "Fills day timing · {}–{} · {} min break · {} min additional",
                            time_text(Some(timing.login)),
                            time_text(Some(timing.logout)),
                            timing.breaks,
                            timing.additions,
                        )))
                    }),
            )
        })
}

fn review_evidence(index: usize, row: &ReviewRow, cx: &mut Context<MonthFill>) -> Div {
    let theme = cx.theme();
    let mut counts = Vec::new();
    if !row.commits.is_empty() {
        counts.push(if row.commits.len() == 1 {
            "1 commit".into()
        } else {
            format!("{} commits", row.commits.len())
        });
    }
    if !row.files.is_empty() {
        counts.push(if row.files.len() == 1 {
            "1 modified file".into()
        } else {
            format!("{} modified files", row.files.len())
        });
    }
    v_flex()
        .gap_1()
        .items_start()
        .child(
            command_button(("month-show-evidence", index))
                .ghost()
                .icon(if row.show_evidence {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .label(counts.join(" · "))
                .accessibility_label(format!(
                    "{} Git evidence",
                    if row.show_evidence { "Hide" } else { "Show" }
                ))
                .on_click(cx.listener(move |fill, _, _, cx| {
                    if let Stage::Review(review) = &mut fill.stage {
                        review.rows[index].show_evidence = !review.rows[index].show_evidence;
                        cx.notify();
                    }
                })),
        )
        .when(row.show_evidence, |section| {
            section.child(
                v_flex()
                    .w_full()
                    .gap_2()
                    .p_2()
                    .rounded(CONTROL_RADIUS)
                    .bg(theme.secondary)
                    .text_xs()
                    .children(row.commits.iter().enumerate().map(|(index, commit)| {
                        let hash: String = commit.hash.chars().take(10).collect();
                        h_flex()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .py_1()
                            .when(index > 0, |row| row.border_t_1().border_color(theme.border))
                            .child(div().flex_1().min_w_0().child(
                                if commit.subject.trim().is_empty() {
                                    "No commit subject".to_owned()
                                } else {
                                    commit.subject.clone()
                                },
                            ))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family("monospace")
                                    .text_color(theme.muted_foreground)
                                    .child(hash),
                            )
                    }))
                    .children(row.files.iter().map(|file| {
                        v_flex()
                            .gap_1()
                            .child(div().child(format!("{} · {}", file.repository, file.path)))
                            .when_some(file.reference.as_ref(), |file_row, reference| {
                                let hash: String = reference.hash.chars().take(10).collect();
                                file_row
                                    .child(div().text_color(theme.muted_foreground).child(format!(
                                        "Earlier commit · {hash} · {}",
                                        reference.date.format("%-d %b %Y")
                                    )))
                                    .when(!reference.subject.is_empty(), |row| {
                                        row.child(div().child(reference.subject.clone()))
                                    })
                            })
                    })),
            )
        })
}
