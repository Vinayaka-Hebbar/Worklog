use gpui_kit::{
    App, KeyBinding, Menu, MenuItem, OsAction, actions,
    component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
};

use crate::WorklogWindow;

actions!(worklog, [OpenSettings, HideWorklog, QuitWorklog]);

pub(crate) fn install_menu(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-h", HideWorklog, None),
        KeyBinding::new("cmd-q", QuitWorklog, None),
    ]);
    cx.on_action(|_: &OpenSettings, cx| {
        if let Some(workspace) = cx.try_global::<WorklogWindow>().cloned() {
            let _ = workspace.handle.update(cx, |_, window, cx| {
                let _ = workspace
                    .desktop
                    .update(cx, |desktop, cx| desktop.open_settings(window, cx));
            });
        }
    });
    cx.on_action(|_: &HideWorklog, cx| cx.hide());
    cx.on_action(|_: &QuitWorklog, cx| cx.quit());
    cx.set_menus([
        Menu::new("Worklog").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Hide Worklog", HideWorklog),
            MenuItem::action("Quit Worklog", QuitWorklog),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
    ]);
}
