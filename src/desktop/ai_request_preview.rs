use super::*;
use crate::ai::Provider;

pub(super) struct AiRequestPreview {
    provider: Provider,
    payload: String,
    summary: SharedString,
    expanded: bool,
}

impl AiRequestPreview {
    pub(super) fn new(
        provider: &Provider,
        payload: &str,
        summary: impl Into<SharedString>,
    ) -> Self {
        Self {
            provider: provider.clone(),
            payload: payload.to_owned(),
            summary: summary.into(),
            expanded: false,
        }
    }
}

impl Render for AiRequestPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let recipient = reqwest::Url::parse(self.provider.endpoint())
            .ok()
            .and_then(|endpoint| endpoint.host_str().map(str::to_owned));
        v_flex()
            .gap_2()
            .min_w_0()
            .child(
                div()
                    .font_semibold()
                    .child(self.provider.model().to_owned()),
            )
            .when_some(recipient, |body, host| {
                body.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("Provider · {host}")),
                )
            })
            .child(div().text_sm().child(self.summary.clone()))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_2()
                    .child(
                        command_button("toggle-ai-request-details")
                            .ghost()
                            .icon(if self.expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label("Request details")
                            .accessibility_label(if self.expanded {
                                "Hide request details"
                            } else {
                                "Show request details"
                            })
                            .on_click(cx.listener(|preview, _, _, cx| {
                                preview.expanded = !preview.expanded;
                                cx.notify();
                            })),
                    )
                    .when(self.expanded, |row| {
                        let payload = self.payload.clone();
                        row.child(
                            command_button("copy-ai-request")
                                .ghost()
                                .label("Copy JSON")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        payload.clone(),
                                    ))
                                }),
                        )
                    }),
            )
            .when(self.expanded, |body| {
                body.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(self.provider.endpoint().to_owned()),
                )
                .child(
                    div()
                        .id("ai-request-json")
                        .w_full()
                        .min_w_0()
                        .max_h(window.viewport_size().height * 0.45)
                        .overflow_scroll()
                        .p_2()
                        .rounded(CONTROL_RADIUS)
                        .bg(theme.secondary)
                        .text_xs()
                        .font_family("monospace")
                        .children(self.payload.lines().map(|line| {
                            div()
                                .whitespace_nowrap()
                                .child(line.replace(' ', "\u{00a0}"))
                        })),
                )
            })
    }
}
