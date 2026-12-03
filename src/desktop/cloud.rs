use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::WindowExt as _;

use super::*;
use crate::{
    cloud_sync::{self, Merge, Record, Records, SyncState},
    provider_profiles::{NamedProvider, ProviderKind},
    store::TaskStatus,
    timesheet::time_text,
};

#[derive(Default)]
pub(super) struct CloudSync {
    profile: Option<NamedProvider>,
    generation: u64,
    pub(super) bound: bool,
    pub(super) details: String,
    pub(super) phase: Phase,
}

#[derive(Default)]
pub(super) enum Phase {
    #[default]
    Idle,
    Checking,
    Pulling,
    Pushing,
    Review(Arc<ReviewPlan>),
    Failed,
}

pub(super) struct ReviewPlan {
    expected: SyncState,
    local: Records,
    cloud: SyncState,
    merge: Merge,
}

impl CloudSync {
    pub(super) fn label(&self) -> &'static str {
        match self.phase {
            Phase::Pulling | Phase::Pushing => "Syncing…",
            Phase::Checking => "Checking sync…",
            Phase::Review(_) => "Sync conflicts",
            Phase::Failed => "Sync paused",
            Phase::Idle => match &self.profile {
                Some(profile) if profile.custom_sync_url().is_some() => "Cloud sync",
                Some(_) => "Sync unavailable",
                None => "Local only",
            },
        }
    }

    pub(super) fn busy(&self) -> bool {
        matches!(
            self.phase,
            Phase::Checking | Phase::Pulling | Phase::Pushing
        )
    }
}

impl Desktop {
    pub(super) fn test_cloud(
        &mut self,
        profile: &NamedProvider,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.cloud.profile.as_ref() == Some(profile),
            "The active cloud profile changed."
        );
        ensure!(
            matches!(self.cloud.phase, Phase::Idle | Phase::Failed),
            "Finish the current sync before testing the connection."
        );
        let (state, _, _) = self.store.cloud_info(profile)?;
        self.cloud.generation += 1;
        let generation = self.cloud.generation;
        self.cloud.phase = Phase::Checking;
        self.cloud.details = "Checking server and token…".into();
        cx.notify();
        let profile = profile.clone();
        let check =
            cx.background_spawn(
                async move { cloud_sync::check(&profile, state.workspace.as_deref()) },
            );
        cx.spawn(async move |desktop, cx| {
            let result = check.await;
            let _ = desktop.update(cx, |desktop, cx| {
                if desktop.cloud.generation != generation {
                    return;
                }
                match result {
                    Ok(()) => {
                        desktop.cloud.phase = Phase::Idle;
                        desktop.cloud.details = "Connection verified.".into();
                        cx.notify();
                    }
                    Err(error) => desktop.cloud_failed(error, cx),
                }
            });
        })
        .detach();
        Ok(())
    }

    pub(super) fn start_cloud_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |desktop, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                if desktop
                    .update_in(cx, |desktop, window, cx| {
                        if desktop.cloud.bound
                            && matches!(desktop.cloud.phase, Phase::Idle | Phase::Failed)
                            && !desktop.editor.dirty(cx)
                            && let Some(profile) = desktop.cloud.profile.clone()
                            && let Err(error) = desktop.sync_cloud(&profile, window, cx)
                        {
                            desktop.cloud_failed(error, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn refresh_cloud_profile(&mut self, cx: &mut Context<Self>) {
        let result = self.store.provider_profiles();
        let profile = match result {
            Ok(profiles) => profiles.active(ProviderKind::Cloud).cloned(),
            Err(error) => return self.cloud_failed(error, cx),
        };
        if self.cloud.profile != profile {
            self.cloud.profile = profile;
            self.cloud.generation += 1;
            self.cloud_idle(cx);
        }
    }

    fn cloud_idle(&mut self, cx: &mut Context<Self>) {
        self.cloud.phase = Phase::Idle;
        self.cloud.bound = false;
        self.cloud.details = match &self.cloud.profile {
            None => "Local only".into(),
            Some(profile) if profile.custom_sync_url().is_none() => {
                "Supabase sync transport is pending.".into()
            }
            Some(profile) => match self.store.cloud_info(profile) {
                Ok((state, bound, dirty)) => {
                    self.cloud.bound = bound;
                    if !bound {
                        "Confirm what to share before the first sync with this profile.".into()
                    } else if state.pending.is_some() || dirty {
                        "Local changes pending".into()
                    } else if let Some(time) = state.last_sync {
                        format!(
                            "Last synced {}",
                            time.with_timezone(&self.profile.timezone)
                                .format("%d %b · %H:%M")
                        )
                    } else {
                        "Ready to sync".into()
                    }
                }
                Err(error) => return self.cloud_failed(error, cx),
            },
        };
        cx.notify();
    }

    fn cloud_failed(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        self.cloud.phase = Phase::Failed;
        self.cloud.details = format!("{error:#}");
        cx.notify();
    }

    pub(super) fn sync_cloud(
        &mut self,
        profile: &NamedProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            self.cloud.profile.as_ref() == Some(profile),
            "The active cloud profile changed."
        );
        ensure!(!self.cloud.busy(), "Cloud sync is already running.");
        ensure!(
            !self.editor.dirty(cx),
            "Save or revert your open timesheet entry before syncing."
        );
        let (checkpoint, _, _) = self.store.cloud_info(profile)?;
        self.cloud.generation += 1;
        let generation = self.cloud.generation;
        self.cloud.phase = Phase::Pulling;
        self.cloud.details = "Checking for cloud changes…".into();
        cx.notify();
        let profile = profile.clone();
        let worker_profile = profile.clone();
        let expected = checkpoint.clone();
        let download =
            cx.background_spawn(async move { cloud_sync::pull(&worker_profile, checkpoint) });
        cx.spawn_in(window, async move |desktop, cx| {
            let response = download.await;
            let _ = desktop.update_in(cx, |desktop, window, cx| {
                if desktop.cloud.generation != generation {
                    return;
                }
                let result = (|| {
                    let (base, cloud) = response?;
                    let local = desktop.store.cloud_snapshot()?;
                    let merge = cloud_sync::merge(&base.records, &local, &cloud.records);
                    let plan = ReviewPlan {
                        expected,
                        local,
                        cloud,
                        merge,
                    };
                    if plan.merge.conflicts.is_empty() {
                        desktop.apply_cloud(&profile, &plan, &plan.merge.desired, window, cx)?;
                    } else {
                        desktop.cloud.details =
                            format!("{} records need a decision.", plan.merge.conflicts.len());
                        desktop.cloud.phase = Phase::Review(Arc::new(plan));
                        cx.notify();
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    desktop.cloud_failed(error, cx);
                }
            });
        })
        .detach();
        Ok(())
    }

    fn apply_cloud(
        &mut self,
        profile: &NamedProvider,
        plan: &ReviewPlan,
        desired: &Records,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        ensure!(
            !self.editor.dirty(cx),
            "Save or revert your open timesheet entry before applying cloud changes."
        );
        let staged = self.store.stage_cloud(
            profile,
            &plan.expected,
            &plan.local,
            plan.cloud.clone(),
            desired,
        )?;
        if plan.local != *desired {
            self.profile = self.store.profile()?;
            self.reload(cx)?;
            self.refresh_projects(self.store.projects()?, window, cx);
        }
        if staged.pending.is_none() {
            self.cloud_idle(cx);
            return Ok(());
        }
        self.cloud.bound = true;
        self.cloud.phase = Phase::Pushing;
        self.cloud.details = "Sending queued changes…".into();
        cx.notify();
        let generation = self.cloud.generation;
        let profile = profile.clone();
        let worker_profile = profile.clone();
        let queued = staged.clone();
        let upload = cx.background_spawn(async move { cloud_sync::push(&worker_profile, &queued) });
        cx.spawn_in(window, async move |desktop, cx| {
            let response = upload.await;
            let _ = desktop.update(cx, |desktop, cx| {
                let result = response.and_then(|response| {
                    let cursor = response.context("Cloud data changed during upload. Sync again to review the latest changes.")?;
                    desktop.store.acknowledge_cloud(&profile, &staged, cursor)
                });
                if desktop.cloud.generation == generation {
                    match result {
                        Ok(()) => desktop.cloud_idle(cx),
                        Err(error) => desktop.cloud_failed(error, cx),
                    }
                }
            });
        }).detach();
        Ok(())
    }
}

pub(super) fn review_conflicts(
    plan: Arc<ReviewPlan>,
    profile: NamedProvider,
    desktop: WeakEntity<Desktop>,
    parent: AnyWindowHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let review = cx.new(|_| ConflictReview {
        plan: plan.clone(),
        choices: BTreeMap::new(),
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let (review, plan, desktop, profile) = (review.clone(), plan.clone(), desktop.clone(), profile.clone());
        dialog.title("Review cloud conflicts").width(px(600.))
            .child(review.clone())
            .footer(super::modules::confirm_footer("Apply choices"))
            .on_ok(move |_, window, cx| {
                let result = (|| -> Result<()> {
                    let choices = &review.read(cx).choices;
                    ensure!(choices.len() == plan.merge.conflicts.len(), "Choose a version for each record.");
                    let mut desired = plan.merge.desired.clone();
                    for conflict in &plan.merge.conflicts {
                        if choices.get(&conflict.key) == Some(&true) {
                            if let Some(record) = &conflict.cloud {
                                desired.insert(conflict.key.clone(), record.clone());
                            } else {
                                desired.remove(&conflict.key);
                            }
                        }
                    }
                    parent.update(cx, |_, parent, cx| {
                        desktop.update(cx, |desktop, cx| {
                            ensure!(matches!(&desktop.cloud.phase, Phase::Review(current) if Arc::ptr_eq(current, &plan)),
                                "This review has changed. Start sync again.");
                            desktop.apply_cloud(&profile, &plan, &desired, parent, cx)
                        })
                    }).context("Worklog has closed.")?.context("Worklog has closed.")??;
                    Ok(())
                })();
                if let Err(error) = result {
                    window.push_notification(format!("{error:#}"), cx);
                    return false;
                }
                true
            })
    });
}

struct ConflictReview {
    plan: Arc<ReviewPlan>,
    choices: BTreeMap<String, bool>,
}

impl Render for ConflictReview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        v_flex()
            .gap_3()
            .child("Choose which version to keep for each record.")
            .child(
                div()
                    .id("cloud-conflicts")
                    .max_h(window.viewport_size().height * 0.55)
                    .overflow_y_scrollbar()
                    .child(
                        v_flex()
                            .gap_3()
                            .pr_2()
                            .children(self.plan.merge.conflicts.iter().map(|conflict| {
                                let key = conflict.key.clone();
                                let label = if let Some(day) = key.strip_prefix("day:") {
                                    format!("Timesheet · {day}")
                                } else {
                                    match conflict.local.as_ref().or(conflict.cloud.as_ref()) {
                                        Some(Record::Project { .. }) => "Project".into(),
                                        Some(Record::Todo { .. }) => "Task".into(),
                                        _ => "Reporting calendar".into(),
                                    }
                                };
                                v_flex()
                                    .gap_2()
                                    .border_1()
                                    .border_color(border)
                                    .rounded_md()
                                    .p_2()
                                    .child(div().font_semibold().child(label))
                                    .child(
                                        h_flex().items_stretch().gap_2().children(
                                            [
                                                (
                                                    false,
                                                    "Keep local",
                                                    conflict.local.as_ref(),
                                                    &self.plan.local,
                                                ),
                                                (
                                                    true,
                                                    "Keep cloud",
                                                    conflict.cloud.as_ref(),
                                                    &self.plan.cloud.records,
                                                ),
                                            ]
                                            .map(
                                                |(cloud, button, record, records)| {
                                                    let key = key.clone();
                                                    let selected =
                                                        self.choices.get(&key) == Some(&cloud);
                                                    v_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .gap_1()
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .whitespace_normal()
                                                                .child(record_summary(
                                                                    record, records,
                                                                )),
                                                        )
                                                        .child(
                                                            command_button(SharedString::from(
                                                                format!("keep-{cloud}-{key}"),
                                                            ))
                                                            .label(if selected {
                                                                format!("{button} (selected)")
                                                            } else {
                                                                button.into()
                                                            })
                                                            .when(selected, |button| {
                                                                button.primary()
                                                            })
                                                            .on_click(cx.listener(
                                                                move |review, _, _, cx| {
                                                                    review
                                                                        .choices
                                                                        .insert(key.clone(), cloud);
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        )
                                                },
                                            ),
                                        ),
                                    )
                            })),
                    ),
            )
    }
}

fn project_label<'a>(key: &'a str, records: &'a Records) -> &'a str {
    match records.get(key) {
        Some(Record::Project { name }) => name,
        _ => "Unknown project",
    }
}

fn record_summary(record: Option<&Record>, records: &Records) -> String {
    match record {
        None => "Deleted or absent".into(),
        Some(Record::Project { name }) => name.clone(),
        Some(Record::Todo {
            title,
            project,
            due,
            notes,
            status,
        }) => {
            let status = match status {
                TaskStatus::Todo => "To do",
                TaskStatus::InProgress => "In progress",
                TaskStatus::Done => "Done",
            };
            format!(
                "{title}\n{} · {status}{}\n{notes}",
                project_label(project, records),
                due.map_or(String::new(), |date| format!(" · Due {date}"))
            )
        }
        Some(Record::Day {
            timing,
            allocations,
        }) => {
            let mut result = format!(
                "{}–{}{} · {} min break · {} min extra",
                time_text(timing.login),
                time_text(timing.logout),
                if timing.estimated_logout {
                    " (estimated)"
                } else {
                    ""
                },
                timing.breaks,
                timing.additions
            );
            if let Some(leave) = timing.leave {
                result.push_str(&format!(
                    "\nLeave {} · {}",
                    leave.code(),
                    timing
                        .leave_minutes
                        .map_or("Full day".into(), |minutes| format!("{minutes} min"))
                ));
            }
            for (project, allocation) in allocations {
                result.push_str(&format!(
                    "\n{} · {} min\n{}\n{}",
                    project_label(project, records),
                    allocation.minutes,
                    allocation.activity,
                    allocation.others
                ));
            }
            result
        }
        Some(Record::Calendar { timezone, calendar }) => {
            const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            let days = |enabled: [bool; 7]| {
                DAYS.into_iter()
                    .zip(enabled)
                    .filter_map(|(day, on)| on.then_some(day))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let holidays = calendar
                .holidays
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "{timezone}\n{} min target · {} min default break\nWorkdays · {}\nOffice days · {}\nRound swipes · {}\nHolidays · {}",
                calendar.daily_target,
                calendar.swipe_break,
                days(calendar.working_days),
                days(calendar.office_days),
                if calendar.round_swipes { "On" } else { "Off" },
                holidays
            )
        }
    }
}
