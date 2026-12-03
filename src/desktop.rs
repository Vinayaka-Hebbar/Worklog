mod appearance;
mod cloud;
mod ai_request_preview;
mod draft_review;
mod editor;
mod export_dialog;
pub(crate) mod macos;
mod month_fill;
mod providers;
mod modules;
mod settings;

use std::{collections::BTreeMap, time::Duration};

use chrono::{DateTime, Datelike, Months, NaiveDate, Utc};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Icon, IndexPath, Selectable, Sizable, StyledExt, TitleBar,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        h_flex,
        input::{Input, InputState, Textarea, TextareaState},
        scroll::ScrollableElement as _,
        select::{Select, SelectEvent, SelectState},
        tree::TreeState,
        v_flex,
    },
    assets::IconName,
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    evidence::Repository,
    store::{AppliedDraft, Profile, Punch, SavedDraft, Store, ThemePreference, Todo},
    timesheet::{Entry, Project},
};
use editor::Editor;

type Choice = Entity<SelectState<Vec<SharedString>>>;

const CONTROL_HEIGHT: Pixels = px(30.);
const CONTROL_LINE_HEIGHT: Pixels = px(20.);
const CONTROL_RADIUS: Pixels = px(4.);
const APP_TOOLBAR_HEIGHT: Pixels = px(44.);
const WINDOWS_TITLE_BAR_HEIGHT: Pixels = px(32.);
const WINDOWS_CAPTION_BUTTON_WIDTH: Pixels = px(46.);
const TITLE_BAR_ICON_BUTTON_SIZE: Pixels = px(24.);
const SIDEBAR_RAIL_BUTTON_SIZE: Pixels = px(36.);
const SIDEBAR_RAIL_ICON_SIZE: Pixels = px(18.);
const STATUS_BAR_HEIGHT: Pixels = px(28.);
const SIDEBAR_DIVIDER_WIDTH: Pixels = px(1.);

actions!(worklog, [PreviousDay, NextDay, SaveEntry, ToggleSidebar, DismissSettings, DismissMonthFill]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PreviousDay, Some("WorklogGrid")),
        KeyBinding::new("down", NextDay, Some("WorklogGrid")),
        KeyBinding::new("escape", DismissSettings, Some("WorklogSettings")),
        KeyBinding::new("escape", DismissMonthFill, Some("WorklogMonthFill")),
        KeyBinding::new(
            if cfg!(target_os = "macos") { "cmd-b" } else { "ctrl-b" },
            ToggleSidebar, Some("Worklog"),
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" },
            SaveEntry, Some("WorklogTimesheet"),
        ),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View { Today, Timesheet, Projects, Drafts, Punches, History, Todos }

impl View {
    fn name(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Timesheet => "Timesheet",
            Self::Projects => "Projects",
            Self::Drafts => "AI drafts",
            Self::Punches => "Punch clock",
            Self::History => "History",
            Self::Todos => "Todos",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Today => IconName::House,
            Self::Timesheet => IconName::Calendar,
            Self::Projects => IconName::Folder,
            Self::Drafts => IconName::Sparkles,
            Self::Punches => IconName::Clock,
            Self::History => IconName::ChartNoAxesColumn,
            Self::Todos => IconName::ListTodo,
        }
    }

}

#[derive(Clone, Copy)]
enum SettingsTab {
    General,
    Calendar,
    Integrations,
}

impl SettingsTab {
    const ALL: [Self; 3] = [Self::General, Self::Calendar, Self::Integrations];

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Calendar => "Calendar",
            Self::Integrations => "Integrations",
        }
    }
}

pub struct Desktop {
    store: Store,
    view: View,
    settings_window: Option<AnyWindowHandle>,
    month_fill_window: Option<AnyWindowHandle>,
    cloud: cloud::CloudSync,
    profile: Profile,
    projects: Vec<Project>,
    month: NaiveDate,
    days: Vec<(NaiveDate, Entry)>,
    selected: NaiveDate,
    editor: Editor,
    grid_focus: FocusHandle,
    grid_scroll: ScrollHandle,
    inspector_scroll: ScrollHandle,
    status_filter: Choice,
    project_filter: Choice,
    show_inspector: bool,
    detail_columns: bool,
    repositories: Vec<Repository>,
    drafts: Vec<SavedDraft>,
    applied_drafts: Vec<AppliedDraft>,
    show_applied_drafts: bool,
    draft_file_trees: BTreeMap<i64, Entity<TreeState>>,
    todos: Vec<Todo>,
    punches: Vec<Punch>,
    punch_project: Choice,
    status: String,
    failed: bool,
    scanning: bool,
    scan_feedback: Option<(bool, String)>,
    clock: Option<(bool, Task<()>)>,
    caption_font: Option<&'static str>,
    _filters: Vec<Subscription>,
    _appearance: [Subscription; 2],
}

impl Desktop {
    pub fn new(store: Store, profile: Profile, window: &mut Window, cx: &mut Context<Self>) -> Self {
        appearance::apply(profile.theme, window, cx);
        let projects = store.projects().unwrap_or_default();
        let selected = Utc::now().with_timezone(&profile.timezone).date_naive();
        let month = selected.with_day(1).unwrap_or(selected);
        let status_filter = choice(vec!["All days", "Workdays", "Leave", "Needs review"], window, cx);
        let project_filter = choice(project_choices(&projects, Some("All projects")), window, cx);
        let punch_project = choice(project_choices(&projects, None), window, cx);
        let this = cx.entity().downgrade();
        let system = window.observe_window_appearance(move |window, cx| {
            let _ = this.update(cx, |view, cx| {
                appearance::system_changed(view.profile.theme, window, cx);
            });
        });
        let activation = cx.observe_window_activation(window, |_, window, cx| {
            appearance::refresh_caption(window, cx);
            cx.notify();
        });
        let filters = [&status_filter, &project_filter].into_iter().map(|filter| {
            cx.subscribe(filter, |_, _, _: &SelectEvent<Vec<SharedString>>, cx| cx.notify())
        }).collect();
        let mut view = Self {
            store, view: View::Today, settings_window: None, month_fill_window: None, profile, month, days: vec![], selected,
            cloud: cloud::CloudSync::default(),
            editor: Editor::new(&projects, window, cx),
            projects,
            grid_focus: cx.focus_handle(), grid_scroll: ScrollHandle::new(), inspector_scroll: ScrollHandle::new(),
            status_filter,
            project_filter,
            show_inspector: true, detail_columns: false,
            repositories: vec![], drafts: vec![], applied_drafts: vec![], show_applied_drafts: false,
            draft_file_trees: BTreeMap::new(), todos: vec![], punches: vec![],
            punch_project,
            status: String::new(), failed: false, scanning: false, scan_feedback: None, clock: None, _filters: filters,
            caption_font: windows_caption_font(cx),
            _appearance: [system, activation],
        };
        let result = view.reload(cx);
        view.report(result, "", cx);
        view.refresh_cloud_profile(cx);
        view.start_cloud_poll(window, cx);
        view.load_editor(window, cx);
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) -> anyhow::Result<()> {
        self.days = self.store.month(self.month)?;
        self.repositories = self.store.repositories()?;
        self.drafts = self.store.pending()?;
        self.applied_drafts = self.store.applied_drafts()?;
        self.draft_file_trees.retain(|id, _| self.drafts.iter().any(|draft| draft.id == *id));
        self.todos = self.store.todos()?;
        self.punches = self.store.punches()?;
        self.sync_clock(cx);
        Ok(())
    }

    fn sync_clock(&mut self, cx: &mut Context<Self>) {
        let active = self.active_punch().is_some();
        if self.clock.as_ref().is_some_and(|(was_active, _)| *was_active == active) {
            return;
        }
        let interval = Duration::from_secs(if active { 1 } else { 15 });
        let task = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                if view.update(cx, |view, cx| {
                    if active || view.view == View::Today { cx.notify(); }
                }).is_err() {
                    break;
                }
            }
        });
        self.clock = Some((active, task));
    }

    fn report(&mut self, result: anyhow::Result<()>, message: impl Into<String>, cx: &mut Context<Self>) -> bool {
        self.failed = result.is_err();
        self.status = match result {
            Ok(()) => message.into(),
            Err(error) => format!("{error:#}"),
        };
        cx.notify();
        !self.failed
    }

    fn select_view(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let profile = Profile { sidebar_collapsed: !self.profile.sidebar_collapsed, ..self.profile.clone() };
        match self.store.save_profile(&profile) {
            Ok(()) => {
                self.profile = profile;
                cx.notify();
            }
            Err(error) => {
                self.report(Err(error), "", cx);
            }
        }
    }

    fn active_punch(&self) -> Option<&Punch> {
        self.punches.iter().find(|punch| punch.end.is_none())
    }

    fn toggle_punch(&mut self, cx: &mut Context<Self>) {
        let active = self.active_punch().is_some();
        let result = if active {
            self.store.punch_out()
        } else {
            self.projects.get(selected_index(&self.punch_project, cx))
                .ok_or_else(|| anyhow::anyhow!("Add a project in Settings before starting a session."))
                .and_then(|project| self.store.punch_in(project.id, None))
        }.and_then(|()| self.reload(cx));
        self.report(result, if active {
            "Session recorded. Use tracked time in Timesheet to report it."
        } else {
            "Session started."
        }, cx);
    }

    fn change_month(&mut self, amount: i32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_switch_day(cx) { return; }
        let next = if amount < 0 {
            self.month.checked_sub_months(Months::new(amount.unsigned_abs()))
        } else {
            self.month.checked_add_months(Months::new(amount as u32))
        };
        let Some(month) = next else { return; };
        self.open_date(month, window, cx);
    }

    fn open_date(&mut self, date: NaiveDate, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if date != self.selected && !self.can_switch_day(cx) { return false; }
        let month = date.with_day(1).unwrap_or(date);
        if self.month != month {
            match self.store.month(month) {
                Ok(days) => self.days = days,
                Err(error) => return self.report(Err(error), "", cx),
            }
            self.month = month;
            self.grid_scroll = ScrollHandle::new();
        }
        if self.selected != date {
            self.selected = date;
            self.load_editor(window, cx);
        }
        cx.notify();
        true
    }

    fn can_switch_day(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editor.dirty(cx) {
            return self.report(Err(anyhow::anyhow!("Save or revert the open day before selecting a different date.")), "", cx);
        }
        true
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.view {
            View::Today => self.today(cx).into_any_element(),
            View::Timesheet => self.timesheet(window, cx).into_any_element(),
            View::Projects => self.projects(cx).into_any_element(),
            View::Drafts => self.drafts(cx).into_any_element(),
            View::Punches => self.punch_log(cx).into_any_element(),
            View::History => self.history(cx).into_any_element(),
            View::Todos => self.todos(cx).into_any_element(),
        };
        let theme = cx.theme();
        let sidebar_border = theme.sidebar_border;
        let now = Utc::now();
        let date = now.with_timezone(&self.profile.timezone);
        let elapsed = self.active_punch().map(|punch| elapsed_text(punch.start, now));
        let (punch_icon, punch_label) = if elapsed.is_some() {
            (IconName::TimerOff, "Punch out")
        } else {
            (IconName::Clock, "Punch in")
        };
        let sidebar_width = self.sidebar_width();
        let (sidebar_action, sidebar_icon) = if self.profile.sidebar_collapsed {
            ("Expand sidebar", IconName::PanelLeftOpen)
        } else {
            ("Collapse sidebar", IconName::PanelLeftClose)
        };
        let shortcut = if cfg!(target_os = "macos") { "Cmd+B" } else { "Ctrl+B" };
        let toolbar_title = h_flex().min_w_0().h_full().gap_3()
            .child(h_flex().h_full().gap_1().px_2().flex_shrink_0()
                .when(cfg!(target_os = "windows"), |header| header.w(sidebar_width))
                .when(self.profile.sidebar_collapsed, |header| header.justify_center())
                .child(h_flex().w(px(32.)).pt_1().justify_center().flex_shrink_0().occlude().child(
                    command_button("toggle-sidebar").ghost().px_0()
                        .w(TITLE_BAR_ICON_BUTTON_SIZE).h(TITLE_BAR_ICON_BUTTON_SIZE)
                        .child(Icon::new(sidebar_icon).small())
                        .accessibility_label(sidebar_action)
                        .tooltip(format!("{sidebar_action} ({shortcut})"))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
                ))
                .when(!self.profile.sidebar_collapsed, |head| {
                    head.child(div().font_semibold().child("Worklog"))
                }))
            .child(div().text_sm().font_semibold().truncate().child(self.view.name()))
            .when(self.view == View::Today && window.viewport_size().width >= px(1000.), |header| header
                .child(div().text_xs().text_color(theme.muted_foreground)
                    .child(date.format("%A, %d %B").to_string())));
        let toolbar_actions = h_flex().flex_shrink_0().gap_1().px_3().occlude()
            .when(cfg!(target_os = "windows"), |actions| actions.pr_2())
            .children(elapsed.map(|text| div().pr_1().text_xs().child(text)))
            .child(h_flex().w(CONTROL_HEIGHT).justify_center()
                .child(toolbar_icon_button("punch", punch_icon, punch_label).ghost()
                    .w(TITLE_BAR_ICON_BUTTON_SIZE).h(TITLE_BAR_ICON_BUTTON_SIZE)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_punch(cx)))));
        let toolbar = if cfg!(target_os = "windows") {
            h_flex().h(WINDOWS_TITLE_BAR_HEIGHT).flex_shrink_0().justify_between()
                .bg(theme.secondary)
                .child(toolbar_title)
                .child(div().id("caption-drag-space").flex_1().h_full().window_control_area(WindowControlArea::Drag))
                .child(toolbar_actions)
                .when(!window.is_fullscreen(), |bar| {
                    bar.child(windows_caption_controls(self.caption_font, window, cx))
                })
                .into_any_element()
        } else {
            TitleBar::new().h(APP_TOOLBAR_HEIGHT).bg(theme.secondary).border_b_0()
                .child(toolbar_title).child(toolbar_actions).into_any_element()
        };
        v_flex().id("worklog").key_context("Worklog").relative().size_full().bg(theme.background).text_color(theme.foreground)
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .font_family(theme.font_family.clone()).text_size(px(14.))
            .child(toolbar)
            .child(h_flex().flex_1().min_h_0()
                .child(self.sidebar(sidebar_width, cx))
                .child(v_flex().flex_1().min_w_0().h_full().child(content)))
            .child(h_flex().h(STATUS_BAR_HEIGHT).flex_shrink_0().gap_2().px_3().border_t_1().border_color(cx.theme().border)
                .bg(cx.theme().table_head).text_xs().text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Cloud).xsmall()).child(self.cloud.label())
                .child(div().flex_1().min_w_0().truncate()
                    .when(self.failed, |label| label.text_color(cx.theme().danger))
                    .child(self.status.clone()))
                .child(div().id("worklog-timezone").tooltip({
                    let name = self.profile.timezone.name();
                    move |window, cx| gpui_kit::component::tooltip::Tooltip::new(name).build(window, cx)
                }).child(date.format("%Z").to_string())))
            .when(cfg!(target_os = "windows"), |window| window.child(
                // Join the toolbar and footer rules with one sidebar stroke.
                div().absolute().top_0().bottom(STATUS_BAR_HEIGHT)
                    .left(sidebar_width - SIDEBAR_DIVIDER_WIDTH).w(SIDEBAR_DIVIDER_WIDTH)
                    .bg(sidebar_border)
            ))
    }
}

impl Desktop {
    fn refresh_projects(&mut self, projects: Vec<Project>, window: &mut Window, cx: &mut Context<Self>) {
        let current_filter = selected_index(&self.project_filter, cx).checked_sub(1)
            .and_then(|index| self.projects.get(index));
        let current_punch = self.projects.get(selected_index(&self.punch_project, cx));
        let position = |current: Option<&Project>| {
            current.and_then(|selected| projects.iter().position(|project| project.id == selected.id))
        };
        let filter = position(current_filter).map_or(0, |position| position + 1);
        let punch = position(current_punch).unwrap_or(0);
        self.project_filter.update(cx, |state, cx| {
            state.set_items(project_choices(&projects, Some("All projects")), window, cx);
            state.set_selected_index(Some(IndexPath { row: filter, ..IndexPath::default() }), window, cx);
        });
        self.punch_project.update(cx, |state, cx| {
            state.set_items(project_choices(&projects, None), window, cx);
            state.set_selected_index(Some(IndexPath { row: punch, ..IndexPath::default() }), window, cx);
        });
        self.projects = projects;
        self.load_editor(window, cx);
        cx.notify();
    }

    fn sidebar_width(&self) -> Pixels {
        if self.profile.sidebar_collapsed {
            px(53.)
        } else {
            px(180.)
        }
    }

    fn workspace_width(&self, window: &Window) -> Pixels {
        window.viewport_size().width - self.sidebar_width()
    }

    fn project_name(&self, id: usize) -> &str {
        self.projects.iter().find(|project| project.id == id)
            .map_or("Unavailable project", |project| project.name.as_str())
    }

    fn sidebar(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let rule = theme.border;
        v_flex().w(width).h_full().flex_shrink_0().min_h_0()
            .bg(theme.sidebar).text_color(theme.sidebar_foreground)
            .when(!cfg!(target_os = "windows"), |sidebar| sidebar.border_r_1().border_color(theme.sidebar_border))
            .child(v_flex().id("workspace-navigation").flex_1().min_h_0().gap_2().px_2().py_2().overflow_y_scrollbar()
                .child(self.sidebar_group(&[View::Today, View::Timesheet, View::Punches, View::Todos], cx))
                .child(div().mx_1().h(px(1.)).bg(rule))
                .child(self.sidebar_group(&[View::Projects, View::Drafts, View::History], cx)))
            .child(v_flex().px_2().py_2().flex_shrink_0().border_t_1().border_color(rule)
                .child(self.settings_trigger(cx)))
    }

    fn sidebar_group(&self, views: &[View], cx: &mut Context<Self>) -> Div {
        v_flex().gap(px(2.)).children(views.iter().copied().map(|view| self.navigation_item(view, cx)))
    }

    fn navigation_item(&self, view: View, cx: &mut Context<Self>) -> Button {
        let selected = view == self.view;
        let theme = cx.theme();
        let foreground = if selected { theme.sidebar_accent_foreground } else { theme.sidebar_foreground };
        let hover = if selected { theme.sidebar_accent } else { theme.foreground.opacity(0.06) };
        let style = ButtonCustomVariant::new(cx).foreground(foreground).hover(hover).active(hover);
        Button::new(view.name()).accessibility_label(view.name()).custom(style).small()
            .w_full().h(CONTROL_HEIGHT).px_2().selected(selected)
            .when(selected, |button| button.bg(theme.sidebar_accent).text_color(foreground))
            .when(self.profile.sidebar_collapsed, |button| button
                .size(SIDEBAR_RAIL_BUTTON_SIZE).self_center().px_0()
                .child(Icon::new(view.icon()).with_size(SIDEBAR_RAIL_ICON_SIZE))
                .tooltip(view.name()))
            .when(!self.profile.sidebar_collapsed, |button| button.child(
                h_flex().w_full().justify_start().gap_2().child(Icon::new(view.icon()).small())
                    .child(div().when(selected, |label| label.font_semibold()).child(view.name()))
            ))
            .on_click(cx.listener(move |this, _, _, cx| this.select_view(view, cx)))
    }

    fn settings_trigger(&self, cx: &mut Context<Self>) -> Button {
        command_button("open-settings").w_full().ghost().accessibility_label("Settings")
            .when(self.profile.sidebar_collapsed, |button| button
                .size(SIDEBAR_RAIL_BUTTON_SIZE).self_center().px_0()
                .child(Icon::new(IconName::Settings).with_size(SIDEBAR_RAIL_ICON_SIZE))
                .tooltip("Settings"))
            .when(!self.profile.sidebar_collapsed, |button| button.child(
                h_flex().w_full().justify_start().gap_2().child(Icon::new(IconName::Settings).small()).child("Settings")
            ))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)))
    }
}

fn windows_caption_font(cx: &App) -> Option<&'static str> {
    if !cfg!(target_os = "windows") {
        return None;
    }
    let installed = cx.text_system().all_font_names();
    ["Segoe Fluent Icons", "Segoe MDL2 Assets"]
        .into_iter()
        .find(|family| installed.iter().any(|name| name.eq_ignore_ascii_case(family)))
}

fn windows_caption_controls(font: Option<&'static str>, window: &Window, cx: &App) -> Div {
    let supported = window.window_controls();
    let (maximize_glyph, maximize_icon) = if window.is_maximized() {
        ("\u{e923}", IconName::WindowRestore)
    } else {
        ("\u{e922}", IconName::WindowMaximize)
    };
    let theme = cx.theme();
    let foreground = if window.is_window_active() { theme.foreground } else { theme.muted_foreground };
    h_flex().h_full().flex_shrink_0().text_color(foreground)
        .when(supported.minimize, |controls| controls.child(
            windows_caption_button("minimize", "\u{e921}", IconName::WindowMinimize, WindowControlArea::Min, font, cx),
        ))
        .when(supported.maximize, |controls| controls.child(
            windows_caption_button("maximize", maximize_glyph, maximize_icon, WindowControlArea::Max, font, cx),
        ))
        .child(windows_caption_button("close", "\u{e8bb}", IconName::WindowClose, WindowControlArea::Close, font, cx))
}

fn windows_caption_button(
    id: &'static str,
    glyph: &'static str,
    fallback: IconName,
    area: WindowControlArea,
    font: Option<&'static str>,
    cx: &App,
) -> impl IntoElement {
    let foreground = cx.theme().foreground;
    let close = area == WindowControlArea::Close;
    let hover = if close { rgb(0xe81123).into() } else { foreground.opacity(0.09) };
    let pressed = if close { rgb(0xc50f1f).into() } else { foreground.opacity(0.15) };
    let hovered_foreground = if close { white().into() } else { foreground };
    h_flex().id(id).w(WINDOWS_CAPTION_BUTTON_WIDTH).h_full().justify_center().flex_shrink_0()
        .window_control_area(area)
        .hover(|style| style.bg(hover).text_color(hovered_foreground))
        .active(|style| style.bg(pressed).text_color(hovered_foreground))
        .map(|button| match font {
            Some(family) => button.child(
                div().font_family(family).text_size(px(10.)).line_height(px(14.)).child(glyph),
            ),
            None => button.child(Icon::new(fallback).with_size(px(12.))),
        })
}

fn elapsed_text(start: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (now - start).num_seconds().max(0);
    format!("{:02}:{:02}:{:02}", seconds / 3_600, seconds / 60 % 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::elapsed_text;
    use chrono::{DateTime, TimeDelta, Utc};

    #[test]
    fn punch_timer_counts_seconds_during_the_first_minute_and_rolls_over() {
        let start = DateTime::<Utc>::UNIX_EPOCH;
        assert_eq!(elapsed_text(start, start + TimeDelta::seconds(7)), "00:00:07");
        assert_eq!(elapsed_text(start, start + TimeDelta::seconds(3_605)), "01:00:05");
        assert_eq!(elapsed_text(start, start - TimeDelta::seconds(1)), "00:00:00");
    }
}

fn input(value: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).default_value(value.to_owned()))
}

fn choice<T: Into<SharedString>>(items: Vec<T>, window: &mut Window, cx: &mut App) -> Choice {
    let items: Vec<_> = items.into_iter().map(Into::into).collect();
    cx.new(|cx| SelectState::new(items, Some(IndexPath::default()), window, cx))
}

fn project_choices(projects: &[Project], first: Option<&str>) -> Vec<SharedString> {
    first.map(|name| SharedString::from(name.to_owned())).into_iter()
        .chain(projects.iter().map(|project| SharedString::from(project.name.clone())))
        .collect()
}

fn selected_index(choice: &Choice, cx: &App) -> usize {
    choice.read(cx).selected_index(cx).map_or(0, |index| index.row)
}

fn select(choice: &Choice) -> Select<Vec<SharedString>> {
    Select::new(choice).small().h(CONTROL_HEIGHT).line_height(CONTROL_LINE_HEIGHT)
        .rounded(CONTROL_RADIUS).icon(Icon::new(IconName::ChevronDown).small())
}

fn fixed_width_select(choice: &Choice, width: Pixels, label: &'static str) -> Div {
    // GPUI Kit measures the Select wrapper when sizing its menu. Size the
    // wrapper so the trigger and popup use the same available width.
    div().w(width).flex_shrink_0().child(select(choice).accessibility_label(label))
}

fn command_button(id: impl Into<ElementId>) -> Button {
    Button::new(id).small().h(CONTROL_HEIGHT).line_height(CONTROL_LINE_HEIGHT)
        .rounded(CONTROL_RADIUS)
}

fn toolbar_icon_button(id: impl Into<ElementId>, icon: IconName, label: impl Into<SharedString>) -> Button {
    let label = label.into();
    command_button(id).w(CONTROL_HEIGHT).px_0().icon(icon)
        .accessibility_label(label.clone()).tooltip(label)
}

fn control_input(state: &Entity<InputState>) -> Input {
    // Input's inherent h() is for multiline editors. The Styled height
    // overrides the single-line frame the same way it does for Select.
    Styled::h(Input::new(state).small(), CONTROL_HEIGHT)
        .line_height(CONTROL_LINE_HEIGHT).rounded(CONTROL_RADIUS)
}

fn field(label: impl Into<SharedString>, element: impl IntoElement) -> impl IntoElement {
    gpui_kit::component::form::Field::new().label(label.into()).child(element)
}

fn entry_field(label: impl Into<SharedString>, input: &Entity<InputState>) -> impl IntoElement {
    let label = label.into();
    field(label.clone(), control_input(input).aria_label(label))
}

fn textarea(value: &str, window: &mut Window, cx: &mut App) -> Entity<TextareaState> {
    cx.new(|cx| TextareaState::new(window, cx).rows(2).default_value(value.to_owned()))
}

fn status_badge(label: impl Into<SharedString>, cx: &App) -> Div {
    let label = label.into();
    let theme = cx.theme();
    let (background, foreground) = match label.as_ref() {
        "Draft ready" | "Git evidence" | "Clocked in" => (theme.success.opacity(0.16), theme.foreground),
        "Unallocated" | "Overallocated" | "Estimated" => (theme.warning.opacity(0.2), theme.foreground),
        _ => (theme.table_head, theme.muted_foreground),
    };
    h_flex().w_auto().flex_shrink_0().px_1().py(px(2.)).rounded(px(4.))
        .bg(background).text_color(foreground).text_size(px(11.)).font_semibold().child(label)
}
