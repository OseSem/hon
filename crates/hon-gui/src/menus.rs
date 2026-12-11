//! The Mac's menu bar: hon's menu with Hide and Quit, and an Edit menu whose Cut, Copy,
//! Paste and Select All act on the text field with the focus. gpui puts up no menu of its
//! own, and without a menu item ⌘Q and ⌘H do nothing. Other platforms have no menu bar.

use gpui::{App, KeyBinding, Menu, MenuItem, OsAction, SystemMenuType};

use crate::ui::input::{Copy, Cut, Paste, SelectAll};

gpui::actions!(hon, [Quit, Hide, HideOthers, ShowAll]);

pub fn install(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    if !cfg!(target_os = "macos") {
        return;
    }
    // A menu item shows the keys bound to its action.
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-x", Cut, None),
        KeyBinding::new("cmd-c", Copy, None),
        KeyBinding::new("cmd-v", Paste, None),
        KeyBinding::new("cmd-a", SelectAll, None),
    ]);
    cx.set_menus([
        Menu::new("hon").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide hon", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit hon", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
    ]);
}
