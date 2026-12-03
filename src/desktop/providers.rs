use anyhow::{Context as _, Result};
use gpui_kit::component::{WindowExt as _, input::InputContentType, switch::Switch};

use super::*;
use crate::{
    ai::Provider,
    provider_profiles::{CloudKind, Connection, NamedProvider, ProviderKind, ProviderProfiles},
};

const KINDS: [ProviderKind; 2] = [ProviderKind::Ai, ProviderKind::Cloud];

pub(super) struct ProviderSettings {
    parent: AnyWindowHandle,
    desktop: WeakEntity<Desktop>,
    profiles: ProviderProfiles,
    selections: [Choice; 2],
    error: Option<String>,
    _selection_events: [Subscription; 2],
    _cloud_feedback: Option<Subscription>,
}

impl ProviderSettings {
    pub(super) fn new(
        parent: AnyWindowHandle,
        desktop: WeakEntity<Desktop>,
        result: Result<ProviderProfiles>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (profiles, error) = match result {
            Ok(profiles) => (profiles, None),
            Err(error) => (ProviderProfiles::default(), Some(format!("{error:#}"))),
        };
        let selections = KINDS.map(|kind| choice(selection_items(&profiles, kind), window, cx));
        let selection_events = KINDS.map(|kind| {
            let selection = &selections[kind_index(kind)];
            set_selected(selection, &profiles, kind, window, cx);
            cx.subscribe_in(
                selection,
                window,
                move |settings, _, _: &SelectEvent<Vec<SharedString>>, window, cx| {
                    settings.select_provider(kind, window, cx);
                },
            )
        });
        let cloud_feedback = desktop
            .upgrade()
            .map(|desktop| cx.observe(&desktop, |_, _, cx| cx.notify()));
        Self {
            parent,
            desktop,
            profiles,
            selections,
            error,
            _selection_events: selection_events,
            _cloud_feedback: cloud_feedback,
        }
    }

    fn save_profiles(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ProviderProfiles) -> Result<()>,
    ) -> Result<()> {
        let profiles = self
            .desktop
            .update(cx, |desktop, cx| {
                let profiles = desktop.store.update_provider_profiles(change)?;
                desktop.refresh_cloud_profile(cx);
                Ok::<_, anyhow::Error>(profiles)
            })
            .context("Worklog has closed.")??;
        self.profiles = profiles;
        for kind in KINDS {
            let selection = &self.selections[kind_index(kind)];
            selection.update(cx, |state, cx| {
                state.set_items(selection_items(&self.profiles, kind), window, cx)
            });
            set_selected(selection, &self.profiles, kind, window, cx);
        }
        self.error = None;
        cx.notify();
        Ok(())
    }

    fn select_provider(&mut self, kind: ProviderKind, window: &mut Window, cx: &mut Context<Self>) {
        let index = kind_index(kind);
        let row = self.selections[index]
            .read(cx)
            .selected_index(cx)
            .map(|index| index.row);
        let id = row
            .and_then(|row| match kind {
                ProviderKind::Ai => Some(row),
                ProviderKind::Cloud => row.checked_sub(1),
            })
            .and_then(|index| self.profiles.list(kind).nth(index))
            .map(|profile| profile.id);
        if self.profiles.active(kind).map(|profile| profile.id) == id {
            return;
        }
        if let Err(error) = self.save_profiles(window, cx, |profiles| profiles.select(kind, id)) {
            set_selected(&self.selections[index], &self.profiles, kind, window, cx);
            self.error = Some(format!("{error:#}"));
            cx.notify();
        }
    }

    fn edit(
        &mut self,
        kind: ProviderKind,
        previous: Option<NamedProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (endpoint_text, model_text, default_cloud_kind) =
            match previous.as_ref().map(|profile| &profile.connection) {
                Some(Connection::Ai(provider)) => {
                    (provider.endpoint(), provider.model(), CloudKind::Supabase)
                }
                Some(Connection::Cloud { kind, endpoint }) => (endpoint.as_str(), "", *kind),
                None if kind == ProviderKind::Ai => {
                    ("https://api.openai.com/v1", "", CloudKind::Supabase)
                }
                None => ("", "", CloudKind::Supabase),
            };
        let name = input(
            previous.as_ref().map_or("", |profile| &profile.name),
            window,
            cx,
        );
        let endpoint = input(endpoint_text, window, cx);
        let model = input(model_text, window, cx);
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let cloud_kind = choice(
            vec![CloudKind::Supabase.label(), CloudKind::CustomHttp.label()],
            window,
            cx,
        );
        cloud_kind.update(cx, |state, cx| {
            state.set_selected_index(
                Some(IndexPath {
                    row: usize::from(default_cloud_kind == CloudKind::CustomHttp),
                    ..IndexPath::default()
                }),
                window,
                cx,
            )
        });
        let verb = if previous.is_some() { "Edit" } else { "Add" };
        let label = match kind {
            ProviderKind::Ai => "AI provider",
            ProviderKind::Cloud => "cloud provider",
        };
        let title = format!("{verb} {label}");
        let settings = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (name, endpoint, model, key, cloud_kind, previous, settings) = (
                name.clone(),
                endpoint.clone(),
                model.clone(),
                key.clone(),
                cloud_kind.clone(),
                previous.clone(),
                settings.clone(),
            );
            let credential_label = match kind {
                ProviderKind::Ai => "API key",
                ProviderKind::Cloud => "Access token or API key",
            };
            dialog
                .title(title.clone())
                .width(px(440.))
                .child(
                    v_flex()
                        .gap_3()
                        .child(entry_field("Profile name", &name))
                        .when(kind == ProviderKind::Cloud, |body| {
                            body.child(field(
                                "Connection type",
                                select(&cloud_kind).accessibility_label("Cloud connection type"),
                            ))
                        })
                        .child(entry_field("Base URL", &endpoint))
                        .when(kind == ProviderKind::Ai, |body| {
                            body.child(entry_field("Model", &model))
                        })
                        .child(field(
                            credential_label,
                            control_input(&key)
                                .content_type(InputContentType::Password)
                                .aria_label(credential_label),
                        ))
                        .child(div().text_sm().child(
                            "Leave the key blank to keep the existing credential for this URL.",
                        )),
                )
                .footer(super::modules::confirm_footer("Save profile"))
                .on_ok(move |_, window, cx| {
                    let result = (|| -> Result<()> {
                        let endpoint = endpoint.read(cx).value();
                        let connection = match kind {
                            ProviderKind::Ai => {
                                Connection::Ai(Provider::new(&endpoint, &model.read(cx).value())?)
                            }
                            ProviderKind::Cloud => {
                                let cloud_kind = if selected_index(&cloud_kind, cx) == 0 {
                                    CloudKind::Supabase
                                } else {
                                    CloudKind::CustomHttp
                                };
                                Connection::cloud(cloud_kind, &endpoint)?
                            }
                        };
                        let name = name.read(cx).value();
                        let secret = key.read(cx).text().to_string();
                        settings
                            .update(cx, |settings, cx| {
                                settings.save_profiles(window, cx, |profiles| {
                                    profiles.save(
                                        previous.as_ref(),
                                        name.trim(),
                                        connection,
                                        &secret,
                                    )
                                })
                            })
                            .context("Settings has closed.")??;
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

    fn confirm_remove(
        &mut self,
        profile: NamedProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (profile, settings) = (profile.clone(), settings.clone());
            dialog
                .title(format!("Remove {}?", profile.name))
                .width(px(400.))
                .child("Remove this provider profile and its saved credential.")
                .footer(super::modules::confirm_footer("Remove profile"))
                .on_ok(move |_, window, cx| {
                    let result = settings
                        .update(cx, |settings, cx| {
                            settings.save_profiles(window, cx, |profiles| profiles.remove(&profile))
                        })
                        .context("Settings has closed.")
                        .and_then(|result| result);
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

    fn section(&self, kind: ProviderKind, cx: &mut Context<Self>) -> Div {
        let (heading, active_label, add_label) = match kind {
            ProviderKind::Ai => ("AI providers", "AI provider", "Add AI provider…"),
            ProviderKind::Cloud => (
                "Cloud sync providers",
                "Active cloud profile",
                "Add cloud provider…",
            ),
        };
        let cloud_controls = (kind == ProviderKind::Cloud).then(|| self.cloud_controls(cx));
        let theme = cx.theme();
        v_flex()
            .gap_2()
            .p_3()
            .rounded(CONTROL_RADIUS)
            .border_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(div().font_semibold().child(heading))
                    .child(
                        command_button(("add-provider", kind_index(kind)))
                            .icon(IconName::Plus)
                            .label(add_label)
                            .on_click(cx.listener(move |settings, _, window, cx| {
                                settings.edit(kind, None, window, cx)
                            })),
                    ),
            )
            .when(kind == ProviderKind::Ai, |section| {
                section.child(
                    Switch::new("enable-ai")
                        .label("Enable AI")
                        .checked(self.profiles.ai_enabled())
                        .disabled(self.profiles.active(kind).is_none())
                        .on_click(cx.listener(|settings, enabled: &bool, window, cx| {
                            if let Err(error) = settings.save_profiles(window, cx, |profiles| {
                                profiles.set_ai_enabled(*enabled)
                            }) {
                                settings.error = Some(format!("{error:#}"));
                                cx.notify();
                            }
                        })),
                )
            })
            .child(field(
                active_label,
                select(&self.selections[kind_index(kind)])
                    .accessibility_label(active_label)
                    .placeholder(if self.profiles.list(kind).next().is_none() {
                        "No saved providers"
                    } else {
                        "Select a provider"
                    })
                    .disabled(
                        kind == ProviderKind::Ai && self.profiles.list(kind).next().is_none(),
                    ),
            ))
            .children(cloud_controls)
            .children(self.profiles.list(kind).map(|profile| {
                let edit = profile.clone();
                let remove = profile.clone();
                let label = match &profile.connection {
                    Connection::Ai(provider) => {
                        format!("{} · {}", provider.model(), provider.endpoint())
                    }
                    Connection::Cloud { kind, endpoint } => {
                        format!("{} · {endpoint}", kind.label())
                    }
                };
                h_flex()
                    .justify_between()
                    .gap_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_semibold().child(profile.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(label),
                            ),
                    )
                    .child(
                        command_button(("edit-provider", profile.id as usize))
                            .label("Edit…")
                            .accessibility_label(format!("Edit {}", profile.name))
                            .on_click(cx.listener(move |settings, _, window, cx| {
                                settings.edit(kind, Some(edit.clone()), window, cx)
                            })),
                    )
                    .child(
                        command_button(("remove-provider", profile.id as usize))
                            .ghost()
                            .label("Remove…")
                            .accessibility_label(format!("Remove {}", profile.name))
                            .on_click(cx.listener(move |settings, _, window, cx| {
                                settings.confirm_remove(remove.clone(), window, cx)
                            })),
                    )
            }))
    }

    fn cloud_controls(&self, cx: &mut Context<Self>) -> Div {
        use super::cloud::{Phase, review_conflicts};

        let Some(desktop) = self.desktop.upgrade() else {
            return div();
        };
        let cloud = &desktop.read(cx).cloud;
        let Some(profile) = self.profiles.active(ProviderKind::Cloud).cloned() else {
            return div();
        };
        let details = cloud.details.clone();
        let tone = if matches!(cloud.phase, Phase::Failed) {
            cx.theme().danger
        } else {
            cx.theme().muted_foreground
        };
        let busy = cloud.busy();
        let bound = cloud.bound;
        let review = match &cloud.phase {
            Phase::Review(plan) => Some(plan.clone()),
            _ => None,
        };
        let mut controls = v_flex()
            .gap_2()
            .child(div().text_xs().text_color(tone).child(details));
        if let Some(endpoint) = profile.custom_sync_url().map(str::to_owned) {
            let (parent, desktop) = (self.parent, self.desktop.clone());
            let test_button = review.is_none().then(|| {
                let (profile, desktop) = (profile.clone(), desktop.clone());
                command_button("test-cloud-connection")
                    .label("Test connection")
                    .disabled(busy)
                    .on_click(move |_, window, cx| {
                        let result = desktop
                            .update(cx, |desktop, cx| desktop.test_cloud(&profile, cx))
                            .context("Worklog has closed.")
                            .and_then(|result| result);
                        if let Err(error) = result {
                            window.push_notification(format!("{error:#}"), cx);
                        }
                    })
            });
            let review_button = review.map(|plan| {
                let (profile, desktop) = (profile.clone(), desktop.clone());
                command_button("review-cloud-conflicts")
                    .primary()
                    .label("Review conflicts…")
                    .on_click(move |_, window, cx| {
                        review_conflicts(
                            plan.clone(),
                            profile.clone(),
                            desktop.clone(),
                            parent,
                            window,
                            cx,
                        );
                    })
            });
            controls = controls.child(h_flex().gap_2().flex_wrap().children(review_button).children(test_button).child(
                command_button("sync-cloud-now")
                    .label(if bound { "Sync now" } else { "Connect and sync…" })
                    .disabled(busy)
                    .on_click(move |_, window, cx| {
                        if bound {
                            if let Err(error) = start_cloud_sync(parent, &desktop, &profile, cx) {
                                window.push_notification(format!("{error:#}"), cx);
                            }
                            return;
                        }
                        let (desktop, profile, endpoint) = (desktop.clone(), profile.clone(), endpoint.clone());
                        window.open_dialog(cx, move |dialog, _, _| {
                            let (desktop, profile) = (desktop.clone(), profile.clone());
                            dialog.title(format!("Sync with {}?", profile.name))
                                .child(v_flex().gap_2()
                                    .child(endpoint.clone())
                                    .child("Share saved timesheet entries, projects, tasks, and the reporting calendar with this workspace. Worklog syncs while it is open. Select Local only to stop syncing."))
                                .footer(super::modules::confirm_footer("Connect and sync"))
                                .on_ok(move |_, window, cx| match start_cloud_sync(parent, &desktop, &profile, cx) {
                                    Ok(()) => true,
                                    Err(error) => {
                                        window.push_notification(format!("{error:#}"), cx);
                                        false
                                    }
                                })
                        });
                    }),
            ));
        }
        controls
    }
}

fn start_cloud_sync(
    parent: AnyWindowHandle,
    desktop: &WeakEntity<Desktop>,
    profile: &NamedProvider,
    cx: &mut App,
) -> Result<()> {
    parent
        .update(cx, |_, window, cx| {
            desktop.update(cx, |desktop, cx| desktop.sync_cloud(profile, window, cx))
        })
        .context("Worklog has closed.")?
        .context("Worklog has closed.")?
}

impl Render for ProviderSettings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .children(KINDS.map(|kind| self.section(kind, cx)))
            .when_some(self.error.clone(), |body, error| {
                body.child(div().text_xs().text_color(cx.theme().danger).child(error))
            })
    }
}

fn kind_index(kind: ProviderKind) -> usize {
    match kind {
        ProviderKind::Ai => 0,
        ProviderKind::Cloud => 1,
    }
}

fn selection_items(profiles: &ProviderProfiles, kind: ProviderKind) -> Vec<SharedString> {
    (kind == ProviderKind::Cloud)
        .then(|| SharedString::from(kind.inactive_label()))
        .into_iter()
        .chain(
            profiles
                .list(kind)
                .map(|profile| SharedString::from(profile.name.clone())),
        )
        .collect()
}

fn set_selected(
    selection: &Choice,
    profiles: &ProviderProfiles,
    kind: ProviderKind,
    window: &mut Window,
    cx: &mut App,
) {
    let row = profiles.active(kind).and_then(|active| {
        profiles
            .list(kind)
            .position(|profile| profile.id == active.id)
    });
    let row = match kind {
        ProviderKind::Ai => row,
        ProviderKind::Cloud => Some(row.map_or(0, |position| position + 1)),
    };
    selection.update(cx, |state, cx| {
        state.set_selected_index(
            row.map(|row| IndexPath {
                row,
                ..IndexPath::default()
            }),
            window,
            cx,
        )
    });
}
