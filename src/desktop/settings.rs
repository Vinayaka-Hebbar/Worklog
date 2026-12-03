use anyhow::{Context as _, Result, ensure};
use gpui_kit::component::{
    WindowExt as _,
    button::ButtonGroup,
    checkbox::Checkbox,
    input::InputEvent,
    tab::{Tab, TabBar},
};
use std::collections::BTreeSet;

use super::*;
use crate::{provider_profiles::ProviderProfiles, timesheet::WorkCalendar};

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];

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
    holiday_year: i32,
    providers: Entity<super::providers::ProviderSettings>,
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
        let providers = self.store.provider_profiles();
        match gpui_kit::open_window(options, cx, move |window, cx| {
            appearance::refresh_caption(window, cx);
            cx.new(|cx| SettingsWindow::new(parent, desktop, profile, providers, window, cx))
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
        provider_profiles: Result<ProviderProfiles>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let timezone = input(saved.timezone.name(), window, cx);
        let calendar = saved.calendar.clone();
        let calendar_target = input(&calendar.daily_target.to_string(), window, cx);
        let calendar_break = input(&calendar.swipe_break.to_string(), window, cx);
        let holiday_year = Utc::now().with_timezone(&saved.timezone).year();
        let input_changes = [&timezone, &calendar_target, &calendar_break]
            .into_iter().map(|input| cx.subscribe(input, Self::input_changed)).collect();
        let providers = cx.new(|cx| super::providers::ProviderSettings::new(parent, desktop.clone(), provider_profiles, window, cx));
        Self {
            parent, desktop, tab: SettingsTab::General, focus,
            theme: saved.theme, saved, timezone, calendar, calendar_target, calendar_break,
            holiday_year, providers,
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
        let desktop = self.desktop.upgrade().context("The Worklog workspace has closed.")?;
        let saved = self.parent.update(cx, |_, parent, cx| {
            desktop.update(cx, |desktop, cx| -> Result<Profile> {
                let reporting_changed = desktop.profile.timezone != self.saved.timezone
                    || desktop.profile.calendar != self.saved.calendar;
                let reporting_edited = timezone != self.saved.timezone || calendar != self.saved.calendar;
                ensure!(!reporting_changed || !reporting_edited,
                    "Cloud sync updated the reporting settings. Reopen Settings before editing them.");
                let (timezone, calendar) = if reporting_changed {
                    (desktop.profile.timezone, desktop.profile.calendar.clone())
                } else {
                    (timezone, calendar)
                };
                let profile = Profile { timezone, theme, calendar, ..desktop.profile.clone() };
                desktop.store.save_profile(&profile)?;
                let theme_changed = desktop.profile.theme != profile.theme;
                desktop.profile = profile.clone();
                if theme_changed {
                    appearance::apply(theme, parent, cx);
                }
                cx.notify();
                Ok(profile)
            })
        }).context("The Worklog workspace has closed.")??;
        self.saved = saved;
        self.calendar = self.saved.calendar.clone();
        for (field, text) in [
            (&self.calendar_target, self.calendar.daily_target.to_string()),
            (&self.calendar_break, self.calendar.swipe_break.to_string()),
        ] {
            if field.read(cx).value().as_ref() != text {
                field.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        if timezone_input.as_ref() != self.saved.timezone.name() {
            self.timezone.update(cx, |state, cx| state.set_value(self.saved.timezone.name(), window, cx));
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
            .child(Checkbox::new("default-swipe-rounding").label("Floor swipe times to ten minutes by default")
                .checked(self.calendar.round_swipes)
                .on_click(cx.listener(|settings, checked: &bool, _, cx| {
                    settings.calendar.round_swipes = *checked;
                    settings.feedback = None;
                    cx.notify();
                })))
            .child(self.holidays(cx)))
    }

    fn holidays(&self, cx: &mut Context<Self>) -> Div {
        let year = self.holiday_year;
        let dates: Vec<_> = self.calendar.holidays.iter().copied().filter(|date| date.year() == year).collect();
        v_flex().gap_2().border_t_1().border_color(cx.theme().border).pt_3()
            .child(h_flex().justify_between().gap_2().flex_wrap()
                .child(div().font_semibold().child("Public holidays"))
                .child(h_flex().gap_1()
                    .child(toolbar_icon_button("previous-holiday-year", IconName::ChevronLeft, "Previous holiday year")
                        .ghost().disabled(year <= 1)
                        .on_click(cx.listener(|settings, _, _, cx| { settings.holiday_year -= 1; cx.notify(); })))
                    .child(div().child(year.to_string()))
                    .child(toolbar_icon_button("next-holiday-year", IconName::ChevronRight, "Next holiday year")
                        .ghost().disabled(year >= 9999)
                        .on_click(cx.listener(|settings, _, _, cx| { settings.holiday_year += 1; cx.notify(); })))
                ))
            .child(h_flex().gap_2().flex_wrap()
                .child(command_button("edit-holidays").icon(IconName::Calendar).label("Select holidays…")
                    .on_click(cx.listener(|settings, _, window, cx| settings.edit_holidays(window, cx))))
                .child(command_button("import-holidays").label("Import CSV…")
                    .on_click(cx.listener(|settings, _, window, cx| settings.import_holidays(window, cx)))))
            .when(dates.is_empty(), |section| section.child(
                div().text_sm().text_color(cx.theme().muted_foreground).child("No public holidays for this year."),
            ))
            .children(dates.into_iter().map(|date| {
                h_flex().justify_between().gap_2().py_1()
                    .child(div().child(date.format("%a, %d %B %Y").to_string()))
                    .child(command_button(SharedString::from(format!("remove-holiday-{date}"))).ghost().label("Remove")
                        .accessibility_label(format!("Remove holiday on {date}"))
                        .on_click(cx.listener(move |settings, _, _, cx| {
                            settings.calendar.holidays.remove(&date);
                            settings.feedback = None;
                            cx.notify();
                        })))
            }))
    }

    fn edit_holidays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let year = self.holiday_year;
        let today = Utc::now().with_timezone(&self.saved.timezone);
        let month_index = if year == today.year() { today.month0() as usize } else { 0 };
        let month = choice(MONTHS.to_vec(), window, cx);
        month.update(cx, |state, cx| {
            state.set_selected_index(
                Some(IndexPath { row: month_index, ..IndexPath::default() }),
                window,
                cx,
            );
        });
        let original: BTreeSet<_> = self.calendar.holidays.iter()
            .copied().filter(|date| date.year() == year).collect();
        let picker = cx.new(|cx: &mut Context<HolidayPicker>| {
            let month_changes = cx.subscribe(
                &month,
                |_, _, _: &SelectEvent<Vec<SharedString>>, cx| cx.notify(),
            );
            HolidayPicker { year, month, dates: original.clone(), _month_changes: month_changes }
        });
        let settings = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (picker, original, settings) = (picker.clone(), original.clone(), settings.clone());
            dialog.title(format!("Public holidays for {year}")).width(px(380.))
                .child(picker.clone())
                .footer(super::modules::confirm_footer("Done"))
                .on_ok(move |_, _, cx| {
                    let current = &picker.read(cx).dates;
                    let added: Vec<_> = current.difference(&original).copied().collect();
                    let removed: Vec<_> = original.difference(current).copied().collect();
                    let changed = !added.is_empty() || !removed.is_empty();
                    settings.update(cx, |settings, cx| {
                        settings.calendar.holidays.extend(added);
                        for date in removed {
                            settings.calendar.holidays.remove(&date);
                        }
                        settings.holiday_year = year;
                        if changed {
                            settings.feedback = Some((false, "Choose Apply to save holiday changes.".into()));
                        }
                        cx.notify();
                        true
                    }).unwrap_or(false)
                })
        });
    }
}

struct HolidayPicker {
    year: i32,
    month: Choice,
    dates: BTreeSet<NaiveDate>,
    _month_changes: Subscription,
}

impl HolidayPicker {
    fn grid(&self, cx: &mut Context<Self>) -> Div {
        let year = self.year;
        let month = selected_index(&self.month, cx) as u32 + 1;
        let Some(first) = NaiveDate::from_ymd_opt(year, month, 1) else {
            return div();
        };
        let offset = first.weekday().num_days_from_monday() as usize;
        let dates: Vec<_> = first.iter_days().take_while(|date| date.month() == month).collect();
        let cell = px(38.);
        v_flex().gap_1().self_start().rounded(CONTROL_RADIUS)
            .border_1().border_color(cx.theme().border).p_2()
            .child(h_flex().gap_1().children(DAYS.map(|day| {
                div().w(cell).text_center().text_xs().text_color(cx.theme().muted_foreground).child(day)
            })))
            .children((0..(offset + dates.len()).div_ceil(7)).map(|week| {
                h_flex().gap_1().children((week * 7..week * 7 + 7).map(|slot| {
                    let date = slot.checked_sub(offset).and_then(|index| dates.get(index)).copied();
                    div().w(cell).h(CONTROL_HEIGHT).when_some(date, |cell, date| {
                        let selected = self.dates.contains(&date);
                        let action = if selected { "Remove public holiday" } else { "Mark as public holiday" };
                        let label: SharedString = format!("{action}, {}", date.format("%A, %-d %B %Y")).into();
                        cell.child(command_button(SharedString::from(format!("holiday-{date}")))
                            .w_full().px_0().ghost().selected(selected)
                            .when(selected, |button| button.primary())
                            .label(date.day().to_string())
                            .accessibility_label(label.clone()).tooltip(label)
                            .on_click(cx.listener(move |picker, _, _, cx| {
                                if !picker.dates.remove(&date) {
                                    picker.dates.insert(date);
                                }
                                cx.notify();
                            })))
                    })
                }))
            }))
    }
}

impl Render for HolidayPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().gap_2()
            .child(h_flex().justify_between().gap_2()
                .child(fixed_width_select(&self.month, px(144.), "Holiday month"))
                .child(div().text_xs().text_color(cx.theme().muted_foreground)
                    .child(format!("{} selected", self.dates.len()))))
            .child(self.grid(cx))
    }
}

impl SettingsWindow {
    fn import_holidays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let year = self.holiday_year;
        let path = cx.prompt_for_paths(PathPromptOptions {
            files: true, directories: false, multiple: false,
            prompt: Some("Choose a holiday CSV with a Date column".into()),
        });
        cx.spawn_in(window, async move |settings, cx| {
            let path = path.await.context("The file picker closed unexpectedly.").and_then(|result| result);
            let result = match path {
                Ok(Some(paths)) => {
                    let Some(path) = paths.into_iter().next() else { return; };
                    cx.background_spawn(async move {
                        let file = std::fs::File::open(path).context("Could not open the holiday CSV.")?;
                        crate::timesheet::read_holiday_dates(file, year)
                    }).await
                }
                Ok(None) => return,
                Err(error) => Err(error),
            };
            let _ = settings.update_in(cx, |settings, _, cx| {
                settings.feedback = Some(match result {
                    Ok(dates) => {
                        let before = settings.calendar.holidays.len();
                        settings.calendar.holidays.extend(dates);
                        let added = settings.calendar.holidays.len() - before;
                        (false, if added == 0 {
                            format!("The {year} holidays in this file are already listed.")
                        } else {
                            settings.holiday_year = year;
                            format!("Added {added} holidays for {year}. Choose Apply to save.")
                        })
                    }
                    Err(error) => (true, format!("{error:#}")),
                });
                cx.notify();
            });
        }).detach();
    }

}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tab {
            SettingsTab::General => self.general(cx),
            SettingsTab::Calendar => self.calendar(cx),
            SettingsTab::Integrations => div().child(self.providers.clone()),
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

fn settings_panel(cx: &App) -> Div {
    v_flex().rounded(px(6.)).border_1().border_color(cx.theme().sidebar_border)
}

fn settings_row(label: &'static str, action: impl IntoElement) -> Div {
    h_flex().w_full().min_h(px(47.)).px_3().py_2().gap_3()
        .child(div().min_w_0().flex_1().truncate().child(label))
        .child(div().flex_shrink_0().child(action))
}
