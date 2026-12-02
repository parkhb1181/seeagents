//! The tray icon: face, tooltip, right-click menu, left-click popover.

use crate::{
    face::{self, Face},
    shell, strings, updates,
};
use seeagents::i18n::Lang;
use tauri::{
    AppHandle,
    image::Image,
    menu::{Menu, MenuBuilder},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

pub const TRAY_ID: &str = "seeagents";

const MENU_OPEN: &str = "open";
const MENU_SETTINGS: &str = "settings";
const MENU_UPDATE: &str = "update";
const MENU_QUIT: &str = "quit";

/// Width of a notification-area icon in logical px (Windows small icon).
#[cfg(not(target_os = "macos"))]
const TRAY_LOGICAL_PX: f64 = 16.0;
/// Menu-bar icons are 22 pt high.
#[cfg(target_os = "macos")]
const TRAY_LOGICAL_PX: f64 = 22.0;

/// Scale factor the tray is drawn at (the primary monitor's; that is where the
/// notification area lives).
pub fn scale_factor(app: &AppHandle) -> f64 {
    app.primary_monitor()
        .ok()
        .flatten()
        .map(|monitor| monitor.scale_factor())
        .unwrap_or(1.0)
}

fn face_image(face: Face, scale: f64) -> Option<Image<'static>> {
    #[cfg(target_os = "macos")]
    {
        // The menu bar gets the monochrome template; the system tints it.
        let px = face::pixel_size(TRAY_LOGICAL_PX, scale.max(2.0));
        face::rasterize(&face::template_svg(face), px).map(|rgba| Image::new_owned(rgba, px, px))
    }
    #[cfg(not(target_os = "macos"))]
    {
        face::render(face, TRAY_LOGICAL_PX, scale).map(|(rgba, px)| Image::new_owned(rgba, px, px))
    }
}

fn menu(app: &AppHandle, lang: Lang) -> tauri::Result<Menu<tauri::Wry>> {
    let mut builder = MenuBuilder::new(app)
        .text(MENU_OPEN, strings::menu_open(lang))
        .text(MENU_SETTINGS, strings::menu_settings(lang));
    if let Some(version) = updates::pending_version(app) {
        builder = builder
            .separator()
            .text(MENU_UPDATE, strings::menu_update(lang, &version));
    }
    builder
        .separator()
        .text(MENU_QUIT, strings::menu_quit(lang))
        .build()
}

pub fn create(app: &AppHandle, lang: Lang) -> tauri::Result<TrayIcon> {
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(strings::tooltip(lang, 0, 0, 0))
        .menu(&menu(app, lang)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_OPEN => shell::show_main(app, None),
            MENU_SETTINGS => shell::show_main(app, Some("#/settings")),
            MENU_UPDATE => updates::install_pending(app),
            MENU_QUIT => shell::quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                let app = tray.app_handle().clone();
                let scale = scale_factor(&app);
                let position = rect.position.to_physical::<f64>(scale);
                let size = rect.size.to_physical::<f64>(scale);
                let icon = (position.x, position.y, size.width, size.height);
                // Off the main thread: the popover window may have to be created.
                tauri::async_runtime::spawn(async move {
                    shell::toggle_popover(&app, icon);
                });
            }
        });
    if let Some(image) = face_image(Face::Idle, scale_factor(app)) {
        // macOS draws the menu-bar icon as a template (the system tints it).
        #[cfg(target_os = "macos")]
        {
            builder = builder.icon_templated(image);
        }
        #[cfg(not(target_os = "macos"))]
        {
            builder = builder.icon(image);
        }
    }
    builder.build(app)
}

/// Toggle the popover anchored to the tray icon, as a left click would (used by
/// `SeeAgents --popover`). Falls back to the main window when the icon's position is unknown.
pub fn toggle_popover_from_icon(app: &AppHandle) {
    let rect = tray(app).and_then(|t| t.rect().ok().flatten());
    let Some(rect) = rect else {
        tracing::info!(
            "tray icon position unknown; opening the main window instead of the popover"
        );
        shell::show_main(app, None);
        return;
    };
    let scale = scale_factor(app);
    let position = rect.position.to_physical::<f64>(scale);
    let size = rect.size.to_physical::<f64>(scale);
    let icon = (position.x, position.y, size.width, size.height);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        shell::toggle_popover(&app, icon);
    });
}

fn tray(app: &AppHandle) -> Option<TrayIcon> {
    app.tray_by_id(TRAY_ID)
}

/// Remaining percentage and time until reset (compact, language-neutral units).
pub fn quota_text(quota: Option<&seeagents::desktop::TrayQuota>) -> String {
    let Some(q) = quota else {
        return "—".into();
    };
    let window = if q.weekly { "7d" } else { "5h" };
    let mut text = format!("{window} {}%", q.remaining);
    if let Some(reset) = q.resets_at {
        let minutes = (reset - chrono::Utc::now()).num_minutes().max(0);
        let remaining = if minutes >= 1440 {
            format!("{}d{}h", minutes / 1440, minutes % 1440 / 60)
        } else if minutes >= 60 {
            format!("{}h{}m", minutes / 60, minutes % 60)
        } else {
            format!("{minutes}m")
        };
        text.push_str(&format!(" · {remaining}"));
    }
    text
}

pub fn set_display(
    app: &AppHandle,
    face: Face,
    scale: f64,
    mode: &str,
    quota: Option<&seeagents::desktop::TrayQuota>,
    text: &str,
) {
    let Some(tray) = tray(app) else {
        return;
    };
    #[cfg(target_os = "macos")]
    {
        let _ = quota;
        let image = (mode != "percent")
            .then(|| face_image(face, scale))
            .flatten();
        let _ = tray.set_icon_templated(image);
        let _ = tray.set_title((mode != "face").then_some(text));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let image = if mode == "face" {
            face_image(face, scale)
        } else {
            face::render_percent(
                face,
                mode == "faceAndPercent",
                quota.map(|q| q.remaining),
                TRAY_LOGICAL_PX,
                scale,
            )
            .map(|(rgba, px)| Image::new_owned(rgba, px, px))
        };
        if let Some(image) = image {
            let _ = tray.set_icon(Some(image));
        }
        // Windows has no tray title; the icon contains the percentage and the
        // tooltip contains reset time. Linux panels may also show the title.
        let _ = tray.set_title((mode != "face").then_some(text));
    }
}

pub fn set_tooltip(app: &AppHandle, text: &str) {
    if let Some(tray) = tray(app) {
        let _ = tray.set_tooltip(Some(text));
    }
}

/// Rebuild the menu (language changed, or an update became ready).
pub fn refresh_menu(app: &AppHandle, lang: Lang) {
    let Some(tray) = tray(app) else { return };
    match menu(app, lang) {
        Ok(menu) => {
            let _ = tray.set_menu(Some(menu));
        }
        Err(error) => tracing::warn!(%error, "could not rebuild the tray menu"),
    }
}
