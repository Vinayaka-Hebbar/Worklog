use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::{
    WindowExt as _,
    list::ListItem,
    tree::{Tree, TreeItem},
};

use super::ai_request_preview::AiRequestPreview;
use super::*;
use crate::{
    ai::{ActivityRequest, Provider},
    evidence::Draft,
};

struct ActivityReview {
    desktop: WeakEntity<Desktop>,
    draft: Draft,
    project: String,
    activity: Entity<TextareaState>,
    busy: bool,
    error: Option<String>,
}

impl Desktop {
    pub(super) fn changed_files(&self, saved: &SavedDraft, cx: &mut Context<Self>) -> Div {
        let id = saved.id;
        let tree = self.draft_file_trees.get(&id);
        let files = saved.draft.files.clone();
        v_flex()
            .gap_2()
            .items_start()
            .child(
                command_button(("draft-files", id as usize))
                    .ghost()
                    .icon(if tree.is_some() {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .label(format!("Changed files ({})", files.len()))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.draft_file_trees.remove(&id).is_none() {
                            let mut root = FileNode::default();
                            for path in &files {
                                let mut node = &mut root;
                                for component in path.split('/') {
                                    node = node.children.entry(component.to_owned()).or_default();
                                }
                            }
                            let items = root
                                .children
                                .into_iter()
                                .map(|(name, node)| node.item("", name))
                                .collect::<Vec<_>>();
                            let tree = cx.new(|cx| TreeState::new(cx).items(items));
                            view.draft_file_trees.insert(id, tree);
                        }
                        cx.notify();
                    })),
            )
            .when_some(tree, |body, tree| {
                body.child(
                    Tree::new(tree, |index, entry, _, _, cx| {
                        let item = entry.item();
                        let icon = if !entry.is_folder() {
                            IconName::File
                        } else if entry.is_expanded() {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        };
                        ListItem::new(index).child(
                            h_flex()
                                .gap_2()
                                .min_w_0()
                                .pl(px(16.) * entry.depth() as f32)
                                .child(
                                    Icon::new(icon)
                                        .small()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(div().text_sm().truncate().child(item.label.clone())),
                        )
                    })
                    .h(px(200.))
                    .w_full(),
                )
            })
    }

    pub(super) fn applied_draft_history(&self, cx: &mut Context<Self>) -> Div {
        v_flex().gap_2().rounded_md().border_1().border_color(cx.theme().border).p_3().items_start()
            .child(command_button("show-applied-drafts").ghost()
                .icon(if self.show_applied_drafts { IconName::ChevronDown } else { IconName::ChevronRight })
                .label(format!("Applied drafts ({})", self.applied_drafts.len()))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.show_applied_drafts = !view.show_applied_drafts;
                    cx.notify();
                })))
            .when(self.show_applied_drafts, |history| history.children(self.applied_drafts.iter().map(|applied| {
                let draft = &applied.saved.draft;
                let id = applied.saved.id;
                let date = draft.work_date;
                let short_commit: String = draft.commit.chars().take(8).collect();
                h_flex().w_full().justify_between().flex_wrap().gap_2()
                    .border_t_1().border_color(cx.theme().border).pt_2()
                    .child(v_flex().gap_1().min_w_0()
                        .child(div().font_semibold().child(format!(
                            "{} · {}", date.format("%-d %B %Y"), self.project_name(draft.project)
                        )))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(format!("Commit {short_commit}")))
                        .when(!applied.can_undo, |row| row.child(div().text_xs().text_color(cx.theme().muted_foreground)
                            .child("Edit the description in Timesheet to remove this older application."))))
                    .child(h_flex().gap_2().flex_wrap()
                        .child(command_button(("open-applied-draft", id as usize)).label("Open timesheet")
                            .on_click(cx.listener(move |view, _, window, cx| {
                                if view.open_date(date, window, cx) {
                                    view.select_view(View::Timesheet, cx);
                                }
                            })))
                        .when(applied.can_undo, |actions| actions.child(
                            command_button(("undo-applied-draft", id as usize)).label("Undo application")
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    if !view.can_switch_day(cx) {
                                        return;
                                    }
                                    let result = view.store.undo_draft(id).and_then(|()| view.reload(cx));
                                    match result {
                                        Ok(()) => {
                                            view.load_editor(window, cx);
                                            view.report(Ok(()), "Draft returned to review.", cx);
                                        }
                                        Err(error) => {
                                            window.push_notification(format!("{error:#}"), cx);
                                        }
                                    }
                                })),
                        )))
            })))
    }

    pub(super) fn review_draft(
        &mut self,
        saved: &SavedDraft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_switch_day(cx) {
            return;
        }
        let activity = textarea(
            saved.draft.reviewed_activity.as_deref().unwrap_or_default(),
            window,
            cx,
        );
        let id = saved.id;
        let date = saved.draft.work_date;
        let project = self.project_name(saved.draft.project).to_owned();
        let desktop = cx.entity().downgrade();
        let review = cx.new(|_| ActivityReview {
            desktop: desktop.clone(),
            draft: saved.draft.clone(),
            project,
            activity: activity.clone(),
            busy: false,
            error: None,
        });
        window.open_dialog(cx, move |dialog, _, _| {
            let (activity, desktop) = (activity.clone(), desktop.clone());
            dialog
                .title("Review activity")
                .width(px(520.))
                .child(review.clone())
                .footer(super::modules::confirm_footer("Apply activity"))
                .on_ok(move |_, window, cx| {
                    let activity = activity.read(cx).value();
                    desktop
                        .update(cx, |view, cx| {
                            let result = view
                                .store
                                .apply_draft(id, &activity)
                                .and_then(|()| view.reload(cx));
                            if let Err(error) = result {
                                window.push_notification(format!("{error:#}"), cx);
                                return false;
                            }
                            if view.open_date(date, window, cx) {
                                view.load_editor(window, cx);
                                view.select_view(View::Timesheet, cx);
                            }
                            view.report(Ok(()), "Activity applied.", cx)
                        })
                        .unwrap_or(false)
                })
        });
    }
}

#[derive(Default)]
struct FileNode {
    children: BTreeMap<String, FileNode>,
}

impl FileNode {
    fn item(self, parent: &str, name: String) -> TreeItem {
        let path = if parent.is_empty() {
            name.clone()
        } else {
            format!("{parent}/{name}")
        };
        TreeItem::new(path.clone(), name).children(
            self.children
                .into_iter()
                .map(|(name, child)| child.item(&path, name)),
        )
    }
}

impl ActivityReview {
    fn provider(&self, cx: &mut Context<Self>) -> Result<Provider> {
        self.desktop
            .update(cx, |view, _| view.store.ai_provider())
            .context("Worklog has closed.")??
            .context("Select a provider and enable AI in Settings → Integrations.")
    }

    fn preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self
            .provider(cx)
            .and_then(|provider| ActivityRequest::new(provider, &self.draft));
        let request = match result {
            Ok(request) => Arc::new(request),
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        };
        self.error = None;
        cx.notify();
        let preview = cx.new(|_| {
            AiRequestPreview::new(
                request.provider(),
                request.payload(),
                format!("Git subject to send · {}", request.subject()),
            )
        });
        let review = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (request, review) = (request.clone(), review.clone());
            dialog
                .title("Preview AI activity request")
                .width(px(520.))
                .child(preview.clone())
                .footer(super::modules::confirm_footer("Send request"))
                .on_ok(move |_, window, cx| {
                    review
                        .update(cx, |review, cx| review.send(request.clone(), window, cx))
                        .unwrap_or(false)
                })
        });
    }

    fn send(
        &mut self,
        request: Arc<ActivityRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.busy {
            return false;
        }
        let result = self.provider(cx).and_then(|provider| {
            ensure!(
                &provider == request.provider(),
                "The active provider changed. Preview the request again."
            );
            Ok(())
        });
        if let Err(error) = result {
            window.push_notification(format!("{error:#}"), cx);
            return false;
        }
        let original = self.activity.read(cx).value();
        self.busy = true;
        self.error = None;
        cx.notify();
        let work = cx.background_spawn(async move { request.send() });
        cx.spawn_in(window, async move |review, cx| {
            let response = work.await;
            let _ = review.update_in(cx, |review, window, cx| {
                review.busy = false;
                match response {
                    Ok(description) if review.activity.read(cx).value() == original => {
                        review.activity.update(cx, |activity, cx| activity.set_value(description, window, cx));
                    }
                    Ok(_) => {
                        review.error = Some("The description was edited while AI was writing. Your edits were kept.".into());
                    }
                    Err(error) => {
                        review.error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        }).detach();
        true
    }
}

impl Render for ActivityReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(format!(
                        "{} · {}",
                        self.project,
                        self.draft.work_date.format("%d %B %Y")
                    ))
                    .child(
                        command_button("generate-activity")
                            .icon(IconName::Sparkles)
                            .label(if self.busy {
                                "Writing description"
                            } else {
                                "Write with AI…"
                            })
                            .loading(self.busy)
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|review, _, window, cx| review.preview(window, cx)),
                            ),
                    ),
            )
            .when(!self.draft.subject().is_empty(), |body| {
                body.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Git subject"),
                        )
                        .child(div().text_sm().child(self.draft.subject().to_owned())),
                )
            })
            .child(field("Activity description", Textarea::new(&self.activity)))
            .when_some(self.error.clone(), |body, error| {
                body.child(div().text_xs().text_color(cx.theme().danger).child(error))
            })
    }
}
