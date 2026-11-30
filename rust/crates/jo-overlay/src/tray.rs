//! The notification-area icon: count badge, tooltip and menu. Lives on the
//! UI thread, whose event loop also pumps its messages.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::app::{UiEvent, Waker};
use crate::state::{TrayState, tray_tooltip};
use crate::tray_image;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    ShowHide,
    TeamReport,
    LearnerReport,
    CheckUpdates,
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    /// The icon's pixel size (the taskbar's small-icon size), the taskbar's
    /// mode, and what it shows.
    size: u32,
    light: bool,
    shown: (u64, bool),
    menu: Menu,
    learner: MenuItem,
    learner_shown: bool,
    ids: Vec<(MenuId, Item)>,
}

/// The count rendered at exactly `size` pixels, so Windows never rescales it.
fn image(count: u64, alert: bool, size: u32, light: bool) -> Option<Icon> {
    Icon::from_rgba(tray_image::render_at(count, alert, size, light), size, size).ok()
}

/// The taskbar's mode; an unreadable registry means dark (Windows' default).
fn taskbar_light() -> bool {
    crate::theme::taskbar_is_light().unwrap_or(false)
}

impl Tray {
    pub fn new(root: &Path, tx: Sender<UiEvent>, waker: Waker) -> Option<Self> {
        let show = MenuItem::new("Show / Hide", true, None);
        let team = MenuItem::new("Team report", true, None);
        let learner = MenuItem::new("Learner report", true, None);
        let check = MenuItem::new("Check for updates", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        let learner_shown = root.join("TRIAGE_REPORT.md").is_file();
        menu.append(&show).ok()?;
        menu.append(&team).ok()?;
        if learner_shown {
            menu.append(&learner).ok()?;
        }
        menu.append(&check).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&quit).ok()?;
        let size = crate::platform::tray_icon_size();
        let light = taskbar_light();
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("Jira Overlay")
            .with_icon(image(0, false, size, light)?)
            .build()
            .ok()?;
        let ids = vec![
            (show.id().clone(), Item::ShowHide),
            (team.id().clone(), Item::TeamReport),
            (learner.id().clone(), Item::LearnerReport),
            (check.id().clone(), Item::CheckUpdates),
            (quit.id().clone(), Item::Quit),
        ];
        let (menu_tx, menu_waker) = (tx.clone(), waker.clone());
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let _ = menu_tx.send(UiEvent::Menu(event.id));
            menu_waker();
        })));
        // Hover refreshes whether "Learner report" is listed (pystray asked
        // on every menu open); throttled, as moves arrive constantly.
        let last_hover = AtomicU64::new(0);
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let message = match event {
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
                    Some(UiEvent::TrayClick)
                }
                TrayIconEvent::Enter { .. } | TrayIconEvent::Move { .. } => {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
                    (now.saturating_sub(last_hover.swap(now, Ordering::SeqCst)) > 1000).then_some(UiEvent::TrayHover)
                }
                _ => None,
            };
            if let Some(message) = message {
                let _ = tx.send(message);
                waker();
            }
        }));
        Some(Self { icon, size, light, shown: (0, false), menu, learner, learner_shown, ids })
    }

    pub fn item(&self, id: &MenuId) -> Option<Item> {
        self.ids.iter().find(|(i, _)| i == id).map(|(_, item)| *item)
    }

    /// "Learner report" appears only when the learner has written its report.
    pub fn refresh_learner_item(&mut self, root: &Path) {
        let exists = root.join("TRIAGE_REPORT.md").is_file();
        if exists == self.learner_shown {
            return;
        }
        let changed =
            if exists { self.menu.insert(&self.learner, 2).is_ok() } else { self.menu.remove(&self.learner).is_ok() };
        if changed {
            self.learner_shown = exists;
        }
    }

    pub fn show_state(&mut self, state: &TrayState) {
        let (count, alert, _) = state;
        self.shown = (*count, *alert);
        self.size = crate::platform::tray_icon_size();
        self.light = taskbar_light();
        let _ = self.icon.set_icon(image(*count, *alert, self.size, self.light));
        let _ = self.icon.set_tooltip(Some(tray_tooltip(state)));
    }

    /// Re-render if the taskbar's icon size (DPI) or light/dark mode changed.
    pub fn follow_dpi(&mut self) {
        let (size, light) = (crate::platform::tray_icon_size(), taskbar_light());
        if (size, light) != (self.size, self.light) {
            (self.size, self.light) = (size, light);
            let _ = self.icon.set_icon(image(self.shown.0, self.shown.1, size, light));
        }
    }
}
