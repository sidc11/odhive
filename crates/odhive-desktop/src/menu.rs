//! The app menu: File, (Edit, Window on macOS), View and Help. Items that
//! show a page of OdHive open it in the window; they do nothing until the
//! service answers. "Start OdHive on Login" is here too (File on Linux, the
//! app menu on macOS): some desktops show no tray.

use tauri::menu::{CheckMenuItemBuilder, Menu, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, Runtime};

/// What a menu item does.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Show this page of the service.
    Page(&'static str),
    Reload,
    ToggleFullscreen,
    ToggleStartOnLogin,
    Quit,
}

const HELP: &str = "help";
const ABOUT: &str = "about";
const UPDATES: &str = "updates";
const RELOAD: &str = "reload";
const FULLSCREEN: &str = "fullscreen";
const QUIT: &str = "quit";
const DASHBOARD: &str = "dashboard";
/// Id of the "Start OdHive on Login" check.
pub const START_ON_LOGIN: &str = "start-on-login";

/// The action of the menu item `id`.
pub fn action(id: &str) -> Option<Action> {
    Some(match id {
        DASHBOARD => Action::Page("/"),
        HELP => Action::Page("/help"),
        ABOUT => Action::Page("/help/about"),
        RELOAD => Action::Reload,
        FULLSCREEN => Action::ToggleFullscreen,
        START_ON_LOGIN => Action::ToggleStartOnLogin,
        QUIT => Action::Quit,
        _ => return None,
    })
}

/// Builds the menu; `start_on_login` is the check's first state.
pub fn build<R: Runtime>(app: &AppHandle<R>, start_on_login: bool) -> tauri::Result<Menu<R>> {
    let item = |id: &str, text: &str, accelerator: Option<&str>| {
        let mut b = MenuItemBuilder::with_id(id, text);
        if let Some(a) = accelerator {
            b = b.accelerator(a);
        }
        b.build(app)
    };
    // Turned on by the updater (11.6).
    let updates = MenuItemBuilder::with_id(UPDATES, "Check for Updates…")
        .enabled(false)
        .build(app)?;
    let about = item(ABOUT, "About OdHive", None)?;
    let quit = item(QUIT, "Quit OdHive", Some("CmdOrCtrl+Q"))?;
    let dashboard = item(DASHBOARD, "Dashboard", Some("CmdOrCtrl+Shift+D"))?;
    let reload = item(RELOAD, "Reload", Some("CmdOrCtrl+R"))?;
    let help = item(HELP, "OdHive Help", None)?;
    let login = CheckMenuItemBuilder::with_id(START_ON_LOGIN, "Start OdHive on Login")
        .checked(start_on_login)
        .build(app)?;

    let menu = Menu::new(app)?;
    if cfg!(target_os = "macos") {
        let app_menu = SubmenuBuilder::new(app, "OdHive")
            .item(&about)
            .item(&updates)
            .separator()
            .item(&login)
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .item(&quit)
            .build()?;
        let file = SubmenuBuilder::new(app, "File").close_window().build()?;
        // Without it copy and paste shortcuts don't work in the page.
        let edit = SubmenuBuilder::new(app, "Edit")
            .undo()
            .redo()
            .separator()
            .cut()
            .copy()
            .paste()
            .select_all()
            .build()?;
        let view = SubmenuBuilder::new(app, "View")
            .item(&dashboard)
            .item(&reload)
            .separator()
            .fullscreen()
            .build()?;
        let window = SubmenuBuilder::new(app, "Window")
            .minimize()
            .maximize()
            .build()?;
        let help_menu = SubmenuBuilder::new(app, "Help").item(&help).build()?;
        for submenu in [&app_menu, &file, &edit, &view, &window, &help_menu] {
            menu.append(submenu)?;
        }
    } else {
        let file = SubmenuBuilder::new(app, "File")
            .item(&login)
            .separator()
            .item(&quit)
            .build()?;
        let fullscreen = item(FULLSCREEN, "Full Screen", Some("F11"))?;
        let view = SubmenuBuilder::new(app, "View")
            .item(&dashboard)
            .item(&reload)
            .separator()
            .item(&fullscreen)
            .build()?;
        let help_menu = SubmenuBuilder::new(app, "Help")
            .item(&help)
            .separator()
            .item(&updates)
            .item(&about)
            .build()?;
        for submenu in [&file, &view, &help_menu] {
            menu.append(submenu)?;
        }
    }
    Ok(menu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_open_pages_of_odhive_only() {
        assert_eq!(action(HELP), Some(Action::Page("/help")));
        assert_eq!(action(ABOUT), Some(Action::Page("/help/about")));
        assert_eq!(action(DASHBOARD), Some(Action::Page("/")));
        assert_eq!(action(RELOAD), Some(Action::Reload));
        assert_eq!(action(FULLSCREEN), Some(Action::ToggleFullscreen));
        assert_eq!(action(START_ON_LOGIN), Some(Action::ToggleStartOnLogin));
        assert_eq!(action(QUIT), Some(Action::Quit));
        // Not wired before the updater (11.6); predefined items are Tauri's.
        assert_eq!(action(UPDATES), None);
        assert_eq!(action("anything"), None);
    }
}
