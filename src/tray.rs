use std::collections::HashMap;
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::capture::MonitorInfo;
use crate::config::MAX_BRIGHTNESS;

pub const MENU_ID_OPEN_PANEL: &str = "open_panel";
pub const MENU_ID_REFRESH_MONITORS: &str = "refresh_monitors";
pub const MENU_ID_STARTUP: &str = "startup_toggle";
pub const MENU_ID_UPDATE: &str = "check_or_install_update";
pub const MENU_ID_PAUSE: &str = "pause_toggle";
pub const MENU_ID_QUIT: &str = "quit";
pub const MENU_PREFIX_MONITOR: &str = "monitor:";
pub const MENU_PREFIX_BRIGHTNESS: &str = "brightness:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIconKind {
    Connected,
    Blocked,
    Paused,
    Disconnected,
}

/// Generate a crisp 16x16 procedural RGBA icon (rounded ring badge).
pub fn build_tray_icon(kind: TrayIconKind) -> Icon {
    let size = 16usize;
    let mut rgba = vec![0u8; size * size * 4];
    let (r, g, b) = match kind {
        TrayIconKind::Connected => (214, 158, 76),   // warm amber glow
        TrayIconKind::Blocked => (204, 88, 66),      // muted rust warning
        TrayIconKind::Paused => (130, 126, 120),     // calm slate gray
        TrayIconKind::Disconnected => (86, 84, 82),  // dim charcoal
    };

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * size + x) * 4;
            if dist <= 6.8 && dist >= 4.2 {
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            } else if dist < 3.0 && kind == TrayIconKind::Connected {
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            } else if dist < 4.2 {
                rgba[idx] = 26;
                rgba[idx + 1] = 25;
                rgba[idx + 2] = 23;
                rgba[idx + 3] = 220;
            }
        }
    }

    Icon::from_rgba(rgba, size as u32, size as u32).expect("valid 16x16 tray icon")
}

pub struct TrayState {
    tray_icon: Option<TrayIcon>,
    menu: Menu,
    status_item: MenuItem,
    monitor_submenu: Submenu,
    monitor_items: HashMap<String, CheckMenuItem>,
    brightness_items: Vec<CheckMenuItem>,
    startup_item: CheckMenuItem,
    update_item: MenuItem,
    pause_item: MenuItem,
    icon_kind: TrayIconKind,
}

impl TrayState {
    pub fn new(
        monitors: &[MonitorInfo],
        active_monitor_id: &str,
        brightness: u8,
        paused: bool,
        run_on_startup: bool,
    ) -> Result<Self, String> {
        let menu = Menu::new();
        let status_item = MenuItem::new("Status: Starting...", false, None);
        menu.append(&status_item).map_err(|e| e.to_string())?;
        let open_item = MenuItem::with_id(MENU_ID_OPEN_PANEL, "Open Controls", true, None);
        menu.append(&open_item).map_err(|e| e.to_string())?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| e.to_string())?;

        let monitor_submenu = Submenu::new("Monitor", true);
        let mut monitor_items = HashMap::new();
        populate_monitors(&monitor_submenu, &mut monitor_items, monitors, active_monitor_id)?;
        menu.append(&monitor_submenu).map_err(|e| e.to_string())?;

        let brightness_submenu = Submenu::new("Brightness", true);
        let mut brightness_items = Vec::with_capacity((MAX_BRIGHTNESS + 1) as usize);
        for level in 0..=MAX_BRIGHTNESS {
            let item = CheckMenuItem::with_id(
                format!("{MENU_PREFIX_BRIGHTNESS}{level}"),
                format!("Level {level} / {MAX_BRIGHTNESS}"),
                true,
                level == brightness,
                None,
            );
            brightness_submenu
                .append(&item)
                .map_err(|e| e.to_string())?;
            brightness_items.push(item);
        }
        menu.append(&brightness_submenu).map_err(|e| e.to_string())?;

        let pause_label = if paused { "Resume" } else { "Pause" };
        let pause_item = MenuItem::with_id(MENU_ID_PAUSE, pause_label, true, None);
        menu.append(&pause_item).map_err(|e| e.to_string())?;

        let startup_item = CheckMenuItem::with_id(
            MENU_ID_STARTUP,
            "Run on Startup",
            true,
            run_on_startup,
            None,
        );
        menu.append(&startup_item).map_err(|e| e.to_string())?;

        let update_item = MenuItem::with_id(MENU_ID_UPDATE, "Check for Updates", true, None);
        menu.append(&update_item).map_err(|e| e.to_string())?;

        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| e.to_string())?;

        let quit_item = MenuItem::with_id(MENU_ID_QUIT, "Quit", true, None);
        menu.append(&quit_item).map_err(|e| e.to_string())?;

        let icon_kind = TrayIconKind::Disconnected;
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip("VIAmbience")
            .with_icon(build_tray_icon(icon_kind))
            .build()
            .map_err(|e| format!("TrayIconBuilder failed: {e}"))?;

        Ok(Self {
            tray_icon: Some(tray_icon),
            menu,
            status_item,
            monitor_submenu,
            monitor_items,
            brightness_items,
            startup_item,
            update_item,
            pause_item,
            icon_kind,
        })
    }

    pub fn set_status(&mut self, text: &str, kind: TrayIconKind) {
        self.status_item.set_text(text);
        if self.icon_kind != kind {
            self.icon_kind = kind;
            if let Some(icon) = &self.tray_icon {
                let _ = icon.set_icon(Some(build_tray_icon(kind)));
            }
        }
        if let Some(icon) = &self.tray_icon {
            let _ = icon.set_tooltip(Some(format!("VIAmbience - {text}")));
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause_item
            .set_text(if paused { "Resume" } else { "Pause" });
    }

    pub fn set_startup_checked(&self, enabled: bool) {
        self.startup_item.set_checked(enabled);
    }

    pub fn set_update_label(&self, label: &str, enabled: bool) {
        self.update_item.set_text(label);
        self.update_item.set_enabled(enabled);
    }

    pub fn set_brightness_checked(&self, level: u8) {
        for (idx, item) in self.brightness_items.iter().enumerate() {
            item.set_checked(idx as u8 == level);
        }
    }

    pub fn rebuild_monitors(&mut self, monitors: &[MonitorInfo], active_monitor_id: &str) {
        while let Some(item) = self.monitor_submenu.remove_at(0) {
            drop(item);
        }
        self.monitor_items.clear();
        let _ = populate_monitors(
            &self.monitor_submenu,
            &mut self.monitor_items,
            monitors,
            active_monitor_id,
        );
    }

    pub fn set_monitor_checked(&self, monitor_id: &str) {
        for (id, item) in &self.monitor_items {
            item.set_checked(id == monitor_id);
        }
    }

    /// Re-register the tray icon after Explorer restarts (`TaskbarCreated`).
    pub fn recreate_icon(&mut self) {
        self.tray_icon = None;
        if let Ok(rebuilt) = TrayIconBuilder::new()
            .with_menu(Box::new(self.menu.clone()))
            .with_tooltip("VIAmbience")
            .with_icon(build_tray_icon(self.icon_kind))
            .build()
        {
            self.tray_icon = Some(rebuilt);
        }
    }
}

fn populate_monitors(
    submenu: &Submenu,
    items: &mut HashMap<String, CheckMenuItem>,
    monitors: &[MonitorInfo],
    active_monitor_id: &str,
) -> Result<(), String> {
    if monitors.is_empty() {
        let empty = MenuItem::new("No monitors detected", false, None);
        submenu.append(&empty).map_err(|e| e.to_string())?;
    } else {
        for (idx, m) in monitors.iter().enumerate() {
            let checked = if active_monitor_id.is_empty() {
                m.is_primary || idx == 0
            } else {
                m.id == active_monitor_id
            };
            let item = CheckMenuItem::with_id(
                format!("{MENU_PREFIX_MONITOR}{}", m.id),
                m.menu_label(),
                true,
                checked,
                None,
            );
            submenu.append(&item).map_err(|e| e.to_string())?;
            items.insert(m.id.clone(), item);
        }
    }
    submenu
        .append(&PredefinedMenuItem::separator())
        .map_err(|e| e.to_string())?;
    let refresh = MenuItem::with_id(MENU_ID_REFRESH_MONITORS, "Refresh monitors", true, None);
    submenu.append(&refresh).map_err(|e| e.to_string())?;
    Ok(())
}
