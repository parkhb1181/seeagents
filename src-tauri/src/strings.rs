//! The few texts the shell shows itself (tray tooltip and menu, notifications).
//! Order everywhere: ko, en, ja, zh-CN. The web UI has its own catalogues.

use seeagents::i18n::Lang;

pub fn tooltip(lang: Lang, running: usize, needs: usize, failed: usize) -> String {
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(lang.fill(
            ["작업 중 {0}", "{0} running", "実行中 {0}", "运行中 {0}"],
            &[&running],
        ));
    }
    if needs > 0 {
        let en = if needs == 1 {
            "{0} needs input"
        } else {
            "{0} need input"
        };
        parts.push(lang.fill(
            ["응답 필요 {0}", en, "入力待ち {0}", "待输入 {0}"],
            &[&needs],
        ));
    }
    if failed > 0 {
        parts.push(lang.fill(
            ["실패 {0}", "{0} failed", "失敗 {0}", "失败 {0}"],
            &[&failed],
        ));
    }
    if parts.is_empty() {
        parts.push(
            lang.pick([
                "실행 중인 에이전트 없음",
                "no agents running",
                "実行中のエージェントなし",
                "没有运行中的代理",
            ])
            .to_owned(),
        );
    }
    format!("SeeAgents — {}", parts.join(" · "))
}

pub fn menu_open(lang: Lang) -> &'static str {
    lang.pick([
        "SeeAgents 열기",
        "Open SeeAgents",
        "SeeAgents を開く",
        "打开 SeeAgents",
    ])
}

pub fn menu_settings(lang: Lang) -> &'static str {
    lang.pick(["설정", "Settings", "設定", "设置"])
}

pub fn menu_quit(lang: Lang) -> &'static str {
    lang.pick(["종료", "Quit", "終了", "退出"])
}

pub fn menu_update(lang: Lang, version: &str) -> String {
    lang.fill(
        [
            "재시작 후 {0} 업데이트",
            "Restart to update ({0})",
            "再起動して更新 ({0})",
            "重启并更新 ({0})",
        ],
        &[&version],
    )
}

pub fn notice_needs(lang: Lang) -> &'static str {
    lang.pick(["응답 필요", "Needs input", "入力待ち", "待输入"])
}

pub fn notice_failed(lang: Lang) -> &'static str {
    lang.pick([
        "에이전트 실패",
        "Agent failed",
        "エージェント失敗",
        "代理失败",
    ])
}

pub fn notice_done(lang: Lang) -> &'static str {
    lang.pick(["작업 완료", "Agent done", "作業完了", "任务完成"])
}

pub fn provider_name(provider: &str) -> &'static str {
    match provider {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity",
        _ => "Agent",
    }
}

pub fn close_hint(lang: Lang) -> &'static str {
    lang.pick([
        "트레이에서 계속 실행 중 · 완전 종료: 트레이 아이콘 오른쪽 클릭 → 종료",
        "Still running in the tray · to quit: right-click the tray icon → Quit",
        "トレイで動作中 · 終了: トレイアイコンを右クリック → 終了",
        "仍在托盘中运行 · 退出：右键单击托盘图标 → 退出",
    ])
}

pub fn update_ready(lang: Lang, version: &str) -> String {
    lang.fill(
        [
            "{0} 업데이트 준비 완료 · 앱에서 다시 시작하면 설치",
            "Update {0} ready · restart from the app to install",
            "{0} の更新準備完了 · アプリから再起動でインストール",
            "{0} 更新已就绪 · 在应用中重启即可安装",
        ],
        &[&version],
    )
}

pub fn already_running(lang: Lang, url: &str) -> String {
    lang.fill(
        [
            "SeeAgents 서버가 이미 {0} 에서 실행 중입니다 · 그 서버를 끈 뒤 앱을 다시 여세요",
            "A SeeAgents server is already running at {0} · stop it, then open the app again",
            "SeeAgents サーバーは {0} で既に実行中です · 停止してからアプリを開き直してください",
            "SeeAgents 服务器已在 {0} 运行 · 请先停止它再重新打开应用",
        ],
        &[&url],
    )
}

pub fn could_not_start(lang: Lang, reason: &str) -> String {
    lang.fill(
        [
            "SeeAgents를 시작하지 못했습니다 · {0}",
            "SeeAgents could not start · {0}",
            "SeeAgents を起動できませんでした · {0}",
            "SeeAgents 无法启动 · {0}",
        ],
        &[&reason],
    )
}

pub fn autostart_failed(lang: Lang) -> &'static str {
    lang.pick([
        "로그인 시 시작 설정을 적용하지 못했습니다. 1분 후 다시 시도합니다.",
        "Could not apply the launch-at-login setting. Retrying in one minute.",
        "ログイン時の起動設定を適用できませんでした。1分後に再試行します。",
        "无法应用登录时启动设置。将在一分钟后重试。",
    ])
}

pub fn update_not_downloaded(lang: Lang) -> &'static str {
    lang.pick([
        "새 버전을 내려받지 못했습니다. 설정에서 다시 확인해 주세요.",
        "The new version could not be downloaded. Check again in Settings.",
        "新しいバージョンをダウンロードできませんでした。設定からもう一度確認してください。",
        "无法下载新版本。请在设置中重新检查。",
    ])
}

pub fn update_retry(lang: Lang) -> &'static str {
    lang.pick(["업데이트 설치에 실패했습니다. 현재 버전은 계속 실행 중이며 앱에서 다시 시도할 수 있습니다.", "Update installation failed. This version is still running. Retry from the app.", "更新に失敗しました。現在のバージョンは動作中です。アプリから再試行できます。", "更新安装失败。当前版本仍在运行，可在应用中重试。"])
}

pub fn update_failed(lang: Lang) -> &'static str {
    lang.pick([
        "업데이트를 설치하지 못했습니다 · 앱을 다시 시작합니다",
        "The update could not be installed · restarting the app",
        "更新をインストールできませんでした · アプリを再起動します",
        "无法安装更新 · 正在重新启动应用",
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Lang; 4] = [Lang::Ko, Lang::En, Lang::Ja, Lang::ZhCn];

    #[test]
    fn tooltip_lists_only_what_is_there() {
        assert_eq!(
            tooltip(Lang::En, 2, 1, 0),
            "SeeAgents — 2 running · 1 needs input"
        );
        assert_eq!(
            tooltip(Lang::En, 0, 2, 1),
            "SeeAgents — 2 need input · 1 failed"
        );
        assert_eq!(tooltip(Lang::En, 0, 0, 0), "SeeAgents — no agents running");
        assert_eq!(
            tooltip(Lang::Ko, 2, 1, 0),
            "SeeAgents — 작업 중 2 · 응답 필요 1"
        );
        assert_eq!(tooltip(Lang::Ja, 1, 0, 3), "SeeAgents — 実行中 1 · 失敗 3");
        assert_eq!(tooltip(Lang::ZhCn, 0, 4, 0), "SeeAgents — 待输入 4");
    }

    #[test]
    fn tooltip_fits_the_windows_limit() {
        for lang in ALL {
            assert!(tooltip(lang, 999, 999, 999).encode_utf16().count() < 128);
        }
    }

    #[test]
    fn every_language_has_every_text() {
        for lang in ALL {
            for text in [
                menu_open(lang),
                menu_settings(lang),
                menu_quit(lang),
                notice_needs(lang),
                notice_failed(lang),
                notice_done(lang),
                close_hint(lang),
                update_failed(lang),
                update_retry(lang),
                autostart_failed(lang),
            ] {
                assert!(!text.trim().is_empty());
            }
            assert!(menu_update(lang, "1.2.3").contains("1.2.3"));
            assert!(update_ready(lang, "1.2.3").contains("1.2.3"));
            assert!(already_running(lang, "http://127.0.0.1:4747").contains("127.0.0.1:4747"));
            assert!(could_not_start(lang, "web/ missing").contains("web/ missing"));
        }
    }
}
