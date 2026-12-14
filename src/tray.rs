//! System tray icon with "Launch UI" and "Exit", like SysTray.java.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use eframe::egui;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::app::Msg;
use crate::{APP_NAME, TRAY_ICON_PNG, decode_png};

pub struct Tray {
    _icon: TrayIcon,
    undo: MenuItem,
}

impl Tray {
    pub fn new(ctx: &egui::Context, tx: Sender<Msg>) -> Result<Self, String> {
        let launch = MenuItem::new("Launch UI", true, None);
        let undo = MenuItem::new("Undo last run", false, None);
        let exit = MenuItem::new("Exit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&launch, &undo, &PredefinedMenuItem::separator(), &exit])
            .map_err(|e| e.to_string())?;

        let (rgba, w, h) = decode_png(TRAY_ICON_PNG);
        let icon = tray_icon::Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_tooltip(APP_NAME)
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;

        // Tray events arrive on the UI thread; forward them and wake the app
        // (its `logic` runs even while the window is hidden).
        let (launch_id, undo_id, exit_id) =
            (launch.id().clone(), undo.id().clone(), exit.id().clone());
        let (menu_tx, menu_ctx) = (tx.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let msg = if e.id == launch_id {
                Msg::ShowWindow
            } else if e.id == undo_id {
                Msg::UndoLast
            } else if e.id == exit_id {
                Msg::Exit
            } else {
                return;
            };
            let _ = menu_tx.send(msg);
            menu_ctx.request_repaint();
        })));
        let icon_ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let show = matches!(
                e,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if show {
                let _ = tx.send(Msg::ShowWindow);
                icon_ctx.request_repaint();
            }
        }));

        Ok(Self { _icon: tray, undo })
    }

    /// Shows what "Undo last run" would undo, or greys it out.
    pub fn set_undo(&self, last: Option<String>) {
        self.undo.set_enabled(last.is_some());
        self.undo.set_text(match last {
            Some(name) => format!("Undo last run ({name})"),
            None => "Undo last run".to_string(),
        });
    }
}
