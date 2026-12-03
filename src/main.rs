mod ai;
mod cloud_sync;
mod desktop;
mod evidence;
mod export;
mod provider_profiles;
mod store;
mod swipes;
mod timesheet;

use anyhow::{Context as _, Result};
use directories::ProjectDirs;
use gpui_kit::{component::TitleBar, *};
use std::{borrow::Cow, path::Path};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        ArrowRightLeft,
        Calendar,
        ChartNoAxesColumn,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        Clock,
        Cloud,
        Download,
        Folder,
        GitBranch,
        House,
        Link2Off,
        ListTodo,
        PanelLeftClose,
        PanelLeftOpen,
        Pencil,
        Plus,
        RotateCcw,
        Scan,
        Settings,
        Sparkles,
        TimerOff,
        TriangleAlert,
        WindowClose,
        WindowMaximize,
        WindowMinimize,
        WindowRestore,
    ]
);

struct WorklogAssets;

impl AssetSource for WorklogAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort_unstable();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::WorklogAssets;
    use anyhow::{Context as _, Result};
    use gpui_kit::{AssetSource, assets::IconName};

    #[test]
    fn task_and_project_action_icons_are_available_from_the_app_asset_source() -> Result<()> {
        for icon in [
            IconName::Pencil,
            IconName::ArrowRightLeft,
            IconName::Link2Off,
            IconName::Play,
            IconName::ChevronRight,
            IconName::Check,
            IconName::RotateCcw,
        ] {
            let path = icon.path();
            let bytes = WorklogAssets
                .load(path.as_ref())
                .with_context(|| format!("Could not load {path}"))?
                .with_context(|| format!("Missing asset {path}"))?;
            assert!(bytes.starts_with(b"<svg"), "{path} must contain an SVG");
        }
        Ok(())
    }
}

#[derive(Clone)]
struct WorklogWindow {
    handle: AnyWindowHandle,
    desktop: WeakEntity<desktop::Desktop>,
}

impl Global for WorklogWindow {}

fn load_workspace(path: &Path) -> Result<(store::Store, store::Profile)> {
    let store = store::Store::open(path)?;
    let profile = store
        .profile()
        .context("Could not load the Worklog profile.")?;
    Ok((store, profile))
}

fn open_workspace(store: store::Store, profile: store::Profile, cx: &mut App) -> Result<()> {
    let mut titlebar = TitleBar::title_bar_options();
    titlebar.title = Some("Worklog".into());
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1260.), px(810.)),
            cx,
        ))),
        window_min_size: Some(size(px(780.), px(530.))),
        titlebar: Some(titlebar),
        ..TitleBar::window_options()
    };
    let (handle, desktop) = gpui_kit::open_window(options, cx, move |window, cx| {
        cx.new(|cx| desktop::Desktop::new(store, profile, window, cx))
    })?;
    if cfg!(target_os = "macos") {
        cx.set_global(WorklogWindow {
            handle,
            desktop: desktop.downgrade(),
        });
    }
    cx.activate(true);
    Ok(())
}

fn main() -> Result<()> {
    let dirs = ProjectDirs::from("", "", "Worklog")
        .context("Worklog could not find the user data directory.")?;
    let path = dirs.data_local_dir().join("worklog.sqlite3");
    let (store, profile) = load_workspace(&path)?;
    let app = gpui_kit::application().with_assets(WorklogAssets);
    if cfg!(target_os = "macos") {
        app.on_reopen(move |cx| {
            if let Some(handle) = cx
                .try_global::<WorklogWindow>()
                .map(|workspace| workspace.handle)
                && handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
            {
                return;
            }
            if let Err(error) = load_workspace(&path)
                .and_then(|(store, profile)| open_workspace(store, profile, cx))
            {
                eprintln!("Could not reopen Worklog: {error:#}");
            }
        });
    }
    app.run(move |cx| {
        gpui_kit::init(cx);
        desktop::bind_keys(cx);
        if cfg!(target_os = "macos") {
            desktop::macos::install_menu(cx);
        }
        if let Err(error) = open_workspace(store, profile, cx) {
            eprintln!("Could not open Worklog: {error:#}");
            cx.quit();
        }
    });
    Ok(())
}
