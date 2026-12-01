//! Desktop notifications.
//!
//! Plain notices go through the Tauri notification plugin on every platform. Session
//! notices must react to a click ("open that session"), which the plugin does not
//! report on desktop, so on Windows they are sent as WinRT toasts with an activation
//! handler; on macOS a click re-activates the app and `RunEvent::Reopen` opens the
//! session that was announced last.
//!
//! Nothing from a transcript is ever put in a notification: the body is the project
//! folder name and the agent's product name.

use crate::{
    shell::{self, Shell},
    strings,
    watch::{Notice, NoticeKind},
};
use seeagents::i18n::Lang;
use std::time::Instant;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

/// A notification without a click action.
pub fn plain(app: &AppHandle, title: &str, body: &str) {
    if let Err(error) = app.notification().builder().title(title).body(body).show() {
        tracing::warn!(%error, "could not show a notification");
    }
}

pub fn title_for(kind: NoticeKind, lang: Lang) -> &'static str {
    match kind {
        NoticeKind::Needs => strings::notice_needs(lang),
        NoticeKind::Failed => strings::notice_failed(lang),
        NoticeKind::Done => strings::notice_done(lang),
    }
}

pub fn body_for(notice: &Notice) -> String {
    let agent = strings::provider_name(&notice.session.provider);
    match notice.session.project.as_deref() {
        Some(project) => format!("{project} · {agent}"),
        None => agent.to_owned(),
    }
}

/// Announce a session state change; clicking it opens that session in the main window.
pub fn session(app: &AppHandle, notice: &Notice, lang: Lang) {
    let title = title_for(notice.kind, lang);
    let body = body_for(notice);
    let key = notice.session.key();
    if let Ok(mut last) = app.state::<Shell>().last_notified.lock() {
        *last = Some((Instant::now(), key.clone()));
    }
    show_clickable(app, title, &body, key);
}

#[cfg(windows)]
fn show_clickable(app: &AppHandle, title: &str, body: &str, key: String) {
    use tauri_winrt_notification::Toast;

    let handle = app.clone();
    let shown = Toast::new(&toast_app_id(app))
        .title(title)
        .text1(body)
        .on_activated(move |_action| {
            shell::open_session(&handle, &key);
            Ok(())
        })
        .show();
    if let Err(error) = shown {
        tracing::warn!(%error, "could not show a toast; falling back to a plain notification");
        plain(app, title, body);
    }
}

/// Toasts need an AppUserModelID that Windows knows. The installers register the
/// bundle identifier on the Start-menu shortcut; an unpackaged build (run straight
/// from `target/…`) has none and borrows PowerShell's, like the Tauri plugin does.
#[cfg(windows)]
fn toast_app_id(app: &AppHandle) -> String {
    let unpackaged = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
        .and_then(|dir| {
            dir.file_name()
                .map(|name| name.to_string_lossy().to_ascii_lowercase())
        })
        .is_some_and(|dir| dir == "release" || dir == "debug");
    if unpackaged {
        tauri_winrt_notification::Toast::POWERSHELL_APP_ID.to_owned()
    } else {
        app.config().identifier.clone()
    }
}

#[cfg(not(windows))]
fn show_clickable(app: &AppHandle, title: &str, body: &str, _key: String) {
    let _ = shell::MAIN;
    plain(app, title, body);
}

#[cfg(test)]
mod tests {
    use super::*;
    use seeagents::desktop::{SessionBrief, SessionState};

    #[test]
    fn body_is_folder_and_agent_only() {
        let notice = |provider: &str, project: Option<&str>| Notice {
            kind: NoticeKind::Needs,
            session: SessionBrief {
                provider: provider.into(),
                id: "id".into(),
                state: SessionState::Needs,
                project: project.map(str::to_owned),
                title: None,
            },
        };
        assert_eq!(
            body_for(&notice("claude", Some("web"))),
            "web · Claude Code"
        );
        assert_eq!(body_for(&notice("codex", None)), "Codex");
        assert_eq!(title_for(NoticeKind::Failed, Lang::En), "Agent failed");
        assert_eq!(title_for(NoticeKind::Done, Lang::Ko), "작업 완료");
    }
}
