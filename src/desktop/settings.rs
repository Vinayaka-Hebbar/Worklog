use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::{
    button::ButtonGroup,
    checkbox::Checkbox,
    input::InputEvent,
    tab::{Tab, TabBar},
};

use super::*;
use crate::timesheet::WorkCalendar;

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

struct ProjectField {
    id: Option<usize>,
    key: usize,
    original: String,
    name: Entity<InputState>,
    _changes: Subscription,
}

impl ProjectField {
    fn new(project: Option<&Project>, key: usize, window: &mut Window, cx: &mut Context<SettingsWindow>) -> Self {
        let original = project.map_or_else(String::new, |project| project.name.clone());
        let name = input(&original, window, cx);
        let changes = cx.subscribe(&name, SettingsWindow::input_changed);
        Self { id: project.map(|project| project.id), key, original, name, _changes: changes }
    }

    fn changed_name(&self, cx: &App) -> Option<String> {
        let name = self.name.read(cx).value();
        let name = name.trim();
        (self.id.is_none() || name != self.original).then(|| name.to_owned())
    }
}

struct SettingsWindow {
    parent: AnyWindowHandle,
    desktop: WeakEntity<Desktop>,
    tab: SettingsTab,
    focus: FocusHandle,
    saved: Profile,
    theme: ThemePreference,
    timezone: Entity<InputState>,
    calendar: WorkCalendar,
    calendar_target: Entity<InputState>,
    calendar_break: Entity<InputState>,
    calendar_holidays: Entity<InputState>,
    projects: Vec<ProjectField>,
    next_project_key: usize,
    feedback: Option<(bool, String)>,
    _input_changes: Vec<Subscription>,
}

impl Desktop {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings_window) = self.settings_window
            && settings_window.update(cx, |_, window, _| window.activate_window()).is_ok()
        {
            return;
        }

        let parent = window.window_handle();
        let parent_bounds = window.bounds();
        let size = size(px(560.), px(375.));
        let origin = point(
            parent_bounds.origin.x + (parent_bounds.size.width - size.width) / 2.,
            parent_bounds.origin.y + (parent_bounds.size.height - size.height) / 2.,
        );
        let options = WindowOptions {
            kind: WindowKind::Dialog,
            titlebar: Some(TitlebarOptions { title: Some("Worklog Settings".into()), ..Default::default() }),
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin, size })),
            window_min_size: Some(gpui_kit::size(px(470.), px(320.))),
            is_minimizable: false,
            ..Default::default()
        };
        let desktop = cx.entity().downgrade();
        let profile = self.profile.clone();
        let projects = self.projects.clone();
        match gpui_kit::open_window(options, cx, move |window, cx| {
            appearance::refresh_caption(window, cx);
            cx.new(|cx| SettingsWindow::new(parent, desktop, profile, &projects, window, cx))
        }) {
            Ok((settings_window, _)) => self.settings_window = Some(settings_window),
            Err(error) => {
                self.settings_window = None;
                self.report(Err(error.context("Could not open Settings.")), "", cx);
            }
        }
    }
}

impl SettingsWindow {
    fn new(
        parent: AnyWindowHandle,
        desktop: WeakEntity<Desktop>,
        saved: Profile,
        projects: &[Project],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let timezone = input(saved.timezone.name(), window, cx);
        let calendar = saved.calendar.clone();
        let calendar_target = input(&calendar.daily_target.to_string(), window, cx);
        let calendar_break = input(&calendar.swipe_break.to_string(), window, cx);
        let calendar_holidays = input(&holiday_text(&calendar), window, cx);
        let input_changes = [&timezone, &calendar_target, &calendar_break, &calendar_holidays]
            .into_iter().map(|input| cx.subscribe(input, Self::input_changed)).collect();
        let projects: Vec<_> = projects.iter().enumerate()
            .map(|(key, project)| ProjectField::new(Some(project), key, window, cx))
            .collect();
        Self {
            parent, desktop, tab: SettingsTab::General, focus,
            theme: saved.theme, saved, timezone, calendar, calendar_target, calendar_break,
            calendar_holidays, next_project_key: projects.len(), projects,
            feedback: None, _input_changes: input_changes,
        }
    }

    fn input_changed(&mut self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change) {
            self.feedback = None;
            cx.notify();
        }
    }

    fn dirty(&self, cx: &App) -> bool {
        self.theme != self.saved.theme
            || self.timezone.read(cx).value().trim() != self.saved.timezone.name()
            || self.calendar != self.saved.calendar
            || self.calendar_target.read(cx).value().trim() != self.saved.calendar.daily_target.to_string()
            || self.calendar_break.read(cx).value().trim() != self.saved.calendar.swipe_break.to_string()
            || self.calendar_holidays.read(cx).value().trim() != holiday_text(&self.saved.calendar)
            || self.projects.iter().any(|project| project.changed_name(cx).is_some())
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<()> {
        let timezone_input = self.timezone.read(cx).value();
        let timezone = match timezone_input.trim().parse::<chrono_tz::Tz>() {
            Ok(timezone) => timezone,
            Err(_) => {
                self.tab = SettingsTab::General;
                anyhow::bail!("Enter an IANA timezone such as Asia/Kolkata.");
            }
        };
        let theme = self.theme;
        let calendar = match self.read_calendar(cx) {
            Ok(calendar) => calendar,
            Err(error) => {
                self.tab = SettingsTab::Calendar;
                return Err(error);
            }
        };
        let projects: Vec<_> = self.projects.iter()
            .filter_map(|project| project.changed_name(cx).map(|name| (project.id, name))).collect();
        let desktop = self.desktop.upgrade().context("The Worklog workspace has closed.")?;
        let (saved, committed_projects) = self.parent.update(cx, |_, parent, cx| {
            desktop.update(cx, |desktop, cx| {
                ensure!(projects.is_empty() || !desktop.editor.dirty(cx),
                    "Save or revert the open timesheet entry before changing projects.");
                let profile = Profile { timezone, theme, calendar, ..desktop.profile.clone() };
                let saved_projects = desktop.store.save_settings(&profile, &projects)?;
                let theme_changed = desktop.profile.theme != profile.theme;
                desktop.profile = profile.clone();
                if !projects.is_empty() {
                    desktop.refresh_projects(saved_projects.clone(), parent, cx);
                }
                if theme_changed {
                    appearance::apply(theme, parent, cx);
                }
                cx.notify();
                Ok((profile, saved_projects))
            })
        }).context("The Worklog workspace has closed.")??;
        self.saved = saved;
        self.calendar = self.saved.calendar.clone();
        for (field, text) in [
            (&self.calendar_target, self.calendar.daily_target.to_string()),
            (&self.calendar_break, self.calendar.swipe_break.to_string()),
            (&self.calendar_holidays, holiday_text(&self.calendar)),
        ] {
            if field.read(cx).value().as_ref() != text {
                field.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        if !projects.is_empty() {
            self.projects = committed_projects.iter().enumerate()
                .map(|(key, project)| ProjectField::new(Some(project), key, window, cx))
                .collect();
            self.next_project_key = self.projects.len();
        }
        if timezone_input.as_ref() != timezone.name() {
            self.timezone.update(cx, |state, cx| state.set_value(timezone.name(), window, cx));
        }
        appearance::refresh_caption(window, cx);
        Ok(())
    }

    fn apply(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.dirty(cx) {
            match self.commit(window, cx) {
                Ok(()) => self.feedback = Some((false, "Settings applied.".into())),
                Err(error) => {
                    self.feedback = Some((true, format!("{error:#}")));
                    cx.notify();
                    return;
                }
            }
        }
        if close {
            window.remove_window();
        } else {
            cx.notify();
        }
    }

    fn general(&self, cx: &mut Context<Self>) -> Div {
        let themes = [ThemePreference::System, ThemePreference::Light, ThemePreference::Dark];
        let theme_control = ButtonGroup::new("theme-preference")
            .children(themes.map(|theme| Button::new(theme.label()).small().h(CONTROL_HEIGHT).w(px(72.))
                .label(theme.label()).selected(self.theme == theme)))
            .on_click(cx.listener(move |settings, selected: &Vec<usize>, _, cx| {
                if let Some(theme) = selected.first().and_then(|index| themes.get(*index)) {
                    settings.theme = *theme;
                    settings.feedback = None;
                    cx.notify();
                }
            }));
        settings_panel(cx).child(settings_row("Theme", theme_control))
            .child(settings_row("Reporting timezone", control_input(&self.timezone)
                .w(px(216.)).aria_label("Reporting timezone"))
                .border_t_1().border_color(cx.theme().border))
    }

    fn read_calendar(&self, cx: &App) -> Result<WorkCalendar> {
        let mut calendar = self.calendar.clone();
        calendar.daily_target = self.calendar_target.read(cx).value().trim().parse()
            .context("Enter the daily target in whole minutes.")?;
        ensure!((0..=1440).contains(&calendar.daily_target), "Use a daily target from 0 to 1440 minutes.");
        calendar.swipe_break = self.calendar_break.read(cx).value().trim().parse()
            .context("Enter the default break in whole minutes.")?;
        ensure!((0..=180).contains(&calendar.swipe_break), "Use a default break from 0 to 180 minutes.");
        calendar.holidays = self.calendar_holidays.read(cx).value()
            .split([',', ' ', '\n']).map(str::trim).filter(|date| !date.is_empty())
            .map(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .with_context(|| format!("Holiday date {date} must use YYYY-MM-DD.")))
            .collect::<Result<_>>()?;
        Ok(calendar)
    }

    fn calendar(&self, cx: &mut Context<Self>) -> Div {
        let day_choices = |values: [bool; 7], office: bool, cx: &mut Context<Self>| {
            h_flex().gap_2().flex_wrap().children(DAYS.into_iter().enumerate().map(|(index, day)| {
                Checkbox::new((if office { "office-day" } else { "workday" }, index))
                    .label(day).checked(values[index])
                    .on_click(cx.listener(move |settings, checked: &bool, _, cx| {
                        let days = if office { &mut settings.calendar.office_days } else { &mut settings.calendar.working_days };
                        days[index] = *checked;
                        settings.feedback = None;
                        cx.notify();
                    }))
            }))
        };
        settings_panel(cx).child(v_flex().gap_3().p_3()
            .child(field("Working days", day_choices(self.calendar.working_days, false, cx)))
            .child(field("Office days", day_choices(self.calendar.office_days, true, cx)))
            .child(h_flex().gap_3()
                .child(div().flex_1().min_w_0().child(entry_field("Daily target (min)", &self.calendar_target)))
                .child(div().flex_1().min_w_0().child(entry_field("Default swipe break (min)", &self.calendar_break))))
            .child(entry_field("Public holidays (YYYY-MM-DD, comma separated)", &self.calendar_holidays))
            .child(Checkbox::new("default-swipe-rounding").label("Floor swipe times to ten minutes by default")
                .checked(self.calendar.round_swipes)
                .on_click(cx.listener(|settings, checked: &bool, _, cx| {
                    settings.calendar.round_swipes = *checked;
                    settings.feedback = None;
                    cx.notify();
                }))))
    }

    fn projects(&self, cx: &mut Context<Self>) -> Div {
        settings_panel(cx)
            .child(settings_row("Project name", command_button("add-project").icon(IconName::Plus).label("Add project")
                .on_click(cx.listener(|settings, _, window, cx| {
                    let key = settings.next_project_key;
                    let project = ProjectField::new(None, key, window, cx);
                    settings.next_project_key += 1;
                    settings.projects.insert(0, project);
                    settings.feedback = None;
                    cx.notify();
                }))))
            .children(self.projects.iter().map(|project| {
                let key = project.key;
                h_flex().gap_2().px_3().py_2().border_t_1().border_color(cx.theme().border)
                    .child(div().flex_1().min_w_0().child(control_input(&project.name).aria_label(
                        if project.original.is_empty() { "New project name".to_owned() }
                        else { format!("Name for {}", project.original) }
                    )))
                    .when(project.id.is_none(), |row| row.child(command_button(("discard-project", key)).label("Remove")
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            settings.projects.retain(|project| project.key != key);
                            settings.feedback = None;
                            cx.notify();
                        }))))
            }))
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tab {
            SettingsTab::General => self.general(cx),
            SettingsTab::Calendar => self.calendar(cx),
            SettingsTab::Projects => self.projects(cx),
            SettingsTab::Integrations => {
                let desktop = self.desktop.clone();
                settings_panel(cx)
                    .child(settings_row("AI month-fill provider",
                        command_button("configure-ai-month").label("Configure…")
                            .on_click(move |_, window, cx| super::month_fill::configure_provider(desktop.clone(), window, cx))))
                    .child(settings_row("Cloud sync", status_badge("Local only", cx))
                        .border_t_1().border_color(cx.theme().border))
            }
        };
        let tabs = TabBar::new("settings-tabs").underline().small()
            .children(SettingsTab::ALL.map(|tab| Tab::new().label(tab.label())))
            .selected_index(self.tab as usize)
            .on_click(cx.listener(|settings, index: &usize, _, cx| {
                if let Some(tab) = SettingsTab::ALL.get(*index) {
                    settings.tab = *tab;
                    cx.notify();
                }
            }));
        v_flex().id("settings-window").key_context("WorklogSettings").track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &DismissSettings, window, _| window.remove_window()))
            .size_full().bg(cx.theme().background).text_color(cx.theme().foreground)
            .font_family(cx.theme().font_family.clone()).text_sm()
            .child(div().px_4().pt_2().flex_shrink_0().border_b_1().border_color(cx.theme().border).child(tabs))
            .child(div().id("settings-content").flex_1().min_h_0().p_4().overflow_y_scrollbar().child(body))
            .child(v_flex().flex_shrink_0().gap_2().px_4().py_3().border_t_1().border_color(cx.theme().border)
                .when_some(self.feedback.as_ref(), |footer, (error, message)| {
                    footer.child(div().text_xs().text_color(if *error { cx.theme().danger } else { cx.theme().muted_foreground })
                        .child(message.clone()))
                })
                .child(h_flex().gap_2().justify_end()
                    .child(command_button("settings-cancel").label("Cancel")
                        .on_click(|_, window, _| window.remove_window()))
                    .child(command_button("settings-apply").label("Apply").disabled(!self.dirty(cx))
                        .on_click(cx.listener(|settings, _, window, cx| settings.apply(false, window, cx))))
                    .child(command_button("settings-ok").primary().label("OK")
                        .on_click(cx.listener(|settings, _, window, cx| settings.apply(true, window, cx))))))
    }
}

fn holiday_text(calendar: &WorkCalendar) -> String {
    calendar.holidays.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

fn settings_panel(cx: &App) -> Div {
    v_flex().rounded(px(6.)).border_1().border_color(cx.theme().sidebar_border)
}

fn settings_row(label: &'static str, action: impl IntoElement) -> Div {
    h_flex().w_full().min_h(px(47.)).px_3().py_2().gap_3()
        .child(div().min_w_0().flex_1().truncate().child(label))
        .child(div().flex_shrink_0().child(action))
}
