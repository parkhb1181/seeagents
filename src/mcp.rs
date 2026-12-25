use crate::{advisor, i18n::Lang, models::*, news, providers, server, store::Store};
use chrono::{DateTime, Local, Utc};
use futures_util::{
    StreamExt,
    future::{AbortHandle, abortable},
    stream::FuturesUnordered,
};
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future, sync::Arc, time::Duration};
use tokio::io::{self, AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.0}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.0}K", n as f64 / 1_000.0)
    } else {
        format!("{n}")
    }
}

fn fmt_local_time(dt: DateTime<Utc>, lang: Lang) -> String {
    let local: DateTime<Local> = dt.with_timezone(&Local);
    let format = if lang == Lang::En {
        "%b %d, %H:%M %Z"
    } else {
        "%m-%d %H:%M %Z"
    };
    local.format(format).to_string()
}

fn append_refresh_warning(out: &mut String, acc: &PublicAccount, lang: Lang) {
    let Some(error) = &acc.last_error else { return };
    // Never echo raw provider or process output in agent responses.
    if let Some(app) = providers::asleep_app(error) {
        out.push_str(&lang.fill(
            [
                "  {0}을(를) 한 번 열거나 실행하세요 ·",
                "  Open or run {0} once ·",
                "  {0} を一度開くか実行してください ·",
                "  请打开或运行一次 {0} ·",
            ],
            &[&app],
        ));
    } else if let Some(code) = error.split_once("HTTP ").and_then(|(_, s)| s.get(..3))
        && code.bytes().all(|c| c.is_ascii_digit())
    {
        out.push_str(&format!("  HTTP {code} ·"));
    } else if providers::auth_failure(error) {
        out.push_str(lang.pick([
            "  로그인 필요 ·",
            "  Sign-in required ·",
            "  ログインが必要です ·",
            "  需要登录 ·",
        ]));
    }
    if let Some(at) = acc.last_synced_at {
        out.push_str(&lang.fill(
            [
                "  새로고침 실패 · 표시된 값은 {0}에 마지막으로 확인했습니다.\n",
                "  Refresh failed · Values last confirmed at {0}.\n",
                "  更新に失敗しました。表示中の値を最後に確認したのは {0} です。\n",
                "  刷新失败。当前显示的数值上次确认于 {0}。\n",
            ],
            &[&fmt_local_time(at, lang)],
        ));
    } else {
        out.push_str(lang.pick([
            "  새로고침 실패 · 표시된 값을 마지막으로 확인한 시각을 알 수 없습니다.\n",
            "  Refresh failed · The last confirmation time for these values is unknown.\n",
            "  更新に失敗しました。表示中の値の最終確認時刻は不明です。\n",
            "  刷新失败。当前显示的数值上次确认时间未知。\n",
        ]));
    }
}

fn fmt_countdown(dt: DateTime<Utc>, lang: Lang) -> String {
    let mins = (dt - Utc::now()).num_minutes().max(0);
    let days = mins / 1440;
    let hours = (mins % 1440) / 60;
    if days > 0 {
        lang.fill(
            [
                "{0}일 {1}시간",
                "{0}d {1}h",
                "{0}日{1}時間",
                "{0} 天 {1} 小时",
            ],
            &[&days, &hours],
        )
    } else if hours > 0 {
        lang.fill(
            [
                "{0}시간 {1}분",
                "{0}h {1}m",
                "{0}時間{1}分",
                "{0} 小时 {1} 分钟",
            ],
            &[&hours, &(mins % 60)],
        )
    } else {
        lang.fill(["{0}분", "{0}m", "{0}分", "{0} 分钟"], &[&mins])
    }
}

/// The accounts of the providers that are on in Settings.
fn shown_accounts(dash: &DashboardResponse) -> impl Iterator<Item = &PublicAccount> {
    dash.accounts.iter().filter(|a| a.provider_enabled)
}

pub fn format_cook_order_text(dash: &DashboardResponse, task: Option<&str>, lang: &str) -> String {
    let lang = Lang::parse(lang);
    let tz_label = Local::now().format("%Z").to_string();
    let task_clean = task
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let recs: Vec<&BurnRecommendation> = match &task_clean {
        Some(t) => dash
            .recommendations
            .iter()
            .filter(|r| r.task_tags.iter().any(|tag| tag.eq_ignore_ascii_case(t)))
            .collect(),
        None => dash.recommendations.iter().collect(),
    };

    let mut out = String::new();
    let stale_count = shown_accounts(dash)
        .filter(|a| a.enabled && a.last_error.is_some())
        .count();
    if stale_count > 0 {
        out.push_str(&lang.fill([
            "계정 {0}개의 한도를 갱신하지 못했습니다. 이전 값이 표시될 수 있습니다. 계정에서 새로고침하세요.\n\n",
            "Accounts with a refresh error: {0}. Quotas may show older values. Try refreshing in Accounts · limits.\n\n",
            "{0} 件のアカウントで利用枠を更新できませんでした。前回の値が表示される場合があります。アカウント画面で再度更新してください。\n\n",
            "有 {0} 个账号的额度未能刷新，显示的可能是上次获取的值。请在账号页面重试刷新。\n\n",
        ], &[&stale_count]));
    }
    if recs.is_empty() {
        let empty = if dash.accounts.is_empty() {
            lang.fill([
                "연결된 계정이 없습니다. {0}에서 로컬 로그인을 찾거나 계정을 추가하세요.",
                "No accounts connected. Find a local login or add an account at {0}.",
                "接続済みのアカウントがありません。{0} でこの端末のログインを検出するか、アカウントを追加してください。",
                "还没有已连接的账号。请打开 {0} 检测本机登录或添加账号。",
            ], &[&server::local_server_url()])
        } else if shown_accounts(dash).next().is_none() {
            lang.pick([
                "연결된 계정의 서비스가 모두 설정에서 꺼져 있습니다. 설정에서 서비스를 켜세요.",
                "Every connected account belongs to a service that is turned off in Settings. Turn the service on there.",
                "接続済みのアカウントのサービスは、すべて設定でオフになっています。設定でオンにしてください。",
                "已连接账号所属的服务均已在设置中关闭。请在设置中开启。",
            ])
            .into()
        } else if stale_count > 0
            && task_clean.as_ref().is_none_or(|task| {
                shown_accounts(dash).any(|a| {
                    a.enabled && a.task_tags.iter().any(|tag| tag.eq_ignore_ascii_case(task))
                })
            })
            && shown_accounts(dash).all(|a| !a.enabled || !a.quota_eligible)
        {
            if stale_count == 1
                && let Some(a) = shown_accounts(dash).find(|a| a.enabled)
            {
                append_refresh_warning(&mut out, a, lang);
            }
            lang.pick([
                "모든 계정의 한도 확인에 실패해 추천할 수 없습니다.",
                "All quota checks failed. No account can be recommended.",
                "すべてのアカウントで利用枠を確認できないため、おすすめはありません。",
                "所有账号的额度检查均失败，暂无推荐账号。",
            ])
            .into()
        } else if task_clean.is_some() {
            lang.pick([
                "이 작업에 맞는 추천 계정이 없습니다. 작업 필터를 지우고 다시 확인하세요.",
                "No recommendations match this task. Clear the task filter to see all recommendations.",
                "この作業に合う推奨アカウントはありません。作業フィルターを外して確認してください。",
                "没有适合此任务的推荐账号。请清除任务筛选条件后再查看。",
            ]).into()
        } else {
            lang.pick([
                "추천할 계정이 없습니다. 계정 화면에서 추적할 계정을 켜고 한도를 새로고침하세요.",
                "No recommendations yet. Enable account tracking and refresh quotas in Accounts · limits.",
                "推奨できるアカウントはありません。アカウント画面で追跡を有効にして利用枠を更新してください。",
                "暂无推荐账号。请在账号页面开启账号跟踪并刷新额度。",
            ]).into()
        };
        out.push_str(&empty);
        return out;
    }

    let header_task = task_clean
        .as_ref()
        .map(|t| {
            lang.fill(
                [
                    " (작업: {0})",
                    " (task: {0})",
                    "（作業：{0}）",
                    "（任务：{0}）",
                ],
                &[t],
            )
        })
        .unwrap_or_default();
    out.push_str(&lang.fill(
        [
            "SeeAgents 추천 순서{0} · 시간대 {1}\n",
            "SeeAgents Cook Order{0} · Local TZ: {1}\n",
            "SeeAgents 推奨順{0} · タイムゾーン {1}\n",
            "SeeAgents 推荐顺序{0} · 时区 {1}\n",
        ],
        &[&header_task, &tz_label],
    ));
    let summary = &dash.summary;
    out.push_str(&lang.fill([
        "전체 잔여 약 {0}토큰 (약 ${1}) · 리셋권(Banked Reset) {2}개 중 7일 내 만료 {3}개 · 월 ${4}\n\n",
        "Portfolio: ~{0} tok available (≈ ${1}) · Banked Resets: {2} ({3} expiring within 7 days) · ${4}/mo\n\n",
        "残り約 {0} トークン（約 ${1}）· Banked Reset {2} 個（7日以内に {3} 個失効）· 月額 ${4}\n\n",
        "总计约剩 {0} 个词元（约 ${1}）· 共 {2} 个 Banked Reset，其中 {3} 个将在 7 天内到期 · 每月 ${4}\n\n",
    ], &[&fmt_tokens(summary.total_available_tokens), &format!("{:.0}", summary.total_available_value_usd),
        &summary.total_banked_resets, &summary.expiring_banked_resets_7d, &format!("{:.0}", summary.monthly_cost_usd)]));

    for (idx, rec) in recs.iter().take(3).enumerate() {
        let rank_tag = if idx == 0 {
            lang.pick(["우선 추천", "COOK FIRST", "最初のおすすめ", "优先使用"])
        } else {
            lang.pick(["다음 추천", "NEXT", "次のおすすめ", "接下来使用"])
        };
        let tok = rec
            .total_available_tokens
            .map(|n| format!("~{} tok", fmt_tokens(n)))
            .unwrap_or_else(|| "—".into());
        let val = rec
            .total_available_value_usd
            .filter(|v| *v > 0.0)
            .map(|v| format!(" (≈ ${v:.0})"))
            .unwrap_or_default();
        let weekly = rec
            .weekly_remaining
            .map(|w| {
                lang.fill(
                    [" · 주간 {0}%", " · Wk {0}%", " · 週次 {0}%", " · 每周 {0}%"],
                    &[&format!("{w:.0}")],
                )
            })
            .unwrap_or_default();
        let banked = if rec.banked_count > 0 {
            lang.fill(
                [
                    " · 리셋권 {0}개",
                    " · Banked Resets: {0}",
                    " · Banked Reset {0} 個",
                    " · {0} 个 Banked Reset",
                ],
                &[&rec.banked_count],
            )
        } else {
            String::new()
        };
        let score = lang.pick(["점수", "Score", "スコア", "评分"]);
        let app = lang.pick(["실행 앱", "Open in", "使用するアプリ", "使用的应用"]);
        out.push_str(&format!("{rank_tag} (#{}): {} [{} · {}] — {score} {:.0}\n  {app}: {} · {tok}{val}{weekly}{banked}\n",
            idx + 1, rec.label, rec.provider_name, rec.tier_label, rec.score, rec.native_app_note));
        if idx == 0 {
            let why = lang.pick(["추천 이유", "Why", "推奨理由", "推荐原因"]);
            let tip = lang.pick(["사용 방법", "Tip", "使い方", "使用建议"]);
            out.push_str(&format!(
                "  {why}: {}\n  {tip}: {}\n",
                rec.headline, rec.action_tip
            ));
        }
        let account = dash.accounts.iter().find(|a| a.id == rec.account_id);
        if let Some(acc) = account {
            append_refresh_warning(&mut out, acc, lang);
        }
        if let Some(acc) = account
            && let Some((exp, first_br)) = acc
                .banked_resets
                .iter()
                .filter_map(|b| Some((b.expires_at?, b)))
                .min_by_key(|(exp, _)| *exp)
        {
            out.push_str(&lang.fill(
                [
                    "  가장 빠른 만료: {0} · {1} 남음 ({2})\n",
                    "  Soonest expiry: {0} in {1} ({2})\n",
                    "  最初の有効期限：{0} · あと{1}（{2}）\n",
                    "  最早到期：{0}，还剩 {1}（{2}）\n",
                ],
                &[
                    &first_br.label,
                    &fmt_countdown(exp, lang),
                    &fmt_local_time(exp, lang),
                ],
            ));
        }
        out.push('\n');
    }
    if let Some(fc) = &dash.news.codex_forecast
        && let (Some(p24), Some(p48)) = (fc.prob_24h, fc.prob_48h)
    {
        out.push_str(&lang.fill(
            [
                "Codex 초기화 확률 (codex-reset.com): 24시간 {0}% · 48시간 {1}%\n",
                "Codex Reset Radar (codex-reset.com): 24h {0}% · 48h {1}%\n",
                "Codex リセット予測（codex-reset.com）：24時間以内 {0}% · 48時間以内 {1}%\n",
                "Codex 重置预测（codex-reset.com）：24 小时内 {0}% · 48 小时内 {1}%\n",
            ],
            &[&p24, &p48],
        ));
    }
    out.trim_end().to_owned()
}

pub fn format_full_status_text(dash: &DashboardResponse, task: Option<&str>, lang: &str) -> String {
    let mut out = format_cook_order_text(dash, task, lang);
    let lang = Lang::parse(lang);
    let tz_label = Local::now().format("%Z").to_string();
    out.push_str(&lang.fill(
        [
            "\n\n--- 전체 계정 현황 (시간대 {0}) ---\n",
            "\n\n--- All Accounts (Local TZ: {0}) ---\n",
            "\n\n--- アカウント一覧（タイムゾーン {0}）---\n",
            "\n\n--- 全部账号（时区 {0}）---\n",
        ],
        &[&tz_label],
    ));

    for acc in shown_accounts(dash) {
        let tok = acc
            .token_estimate
            .total_available_tokens
            .map(|n| format!("~{} tok", fmt_tokens(n)))
            .unwrap_or_else(|| "—".into());
        let val = acc
            .token_estimate
            .total_available_value_usd
            .filter(|v| *v > 0.0)
            .map(|v| format!(" ≈ ${v:.0}"))
            .unwrap_or_default();
        let score = lang.pick(["점수", "Score", "スコア", "评分"]);
        out.push_str(&format!(
            "\n• {} ({} · {}) — {score} {:.0} · {tok}{val}\n",
            acc.label, acc.provider_name, acc.token_estimate.tier_label, acc.burn_score
        ));
        append_refresh_warning(&mut out, acc, lang);
        for w in &acc.windows {
            let pct = w
                .remaining_percent
                .map(|p| format!("{p:.0}%"))
                .unwrap_or_else(|| "—".into());
            let rst = w
                .resets_at
                .map(|dt| {
                    lang.fill(
                        [
                            " ({0} 후 초기화 · {1})",
                            " (resets in {0} · {1})",
                            "（リセットまで{0} · {1}）",
                            "（{0} 后重置 · {1}）",
                        ],
                        &[&fmt_countdown(dt, lang), &fmt_local_time(dt, lang)],
                    )
                })
                .unwrap_or_default();
            out.push_str(&format!("    - {}: {pct}{rst}\n", w.label));
        }
        for br in &acc.banked_resets {
            let exp = br
                .expires_at
                .map(|dt| {
                    lang.fill(
                        [
                            "{0} 후 만료 ({1})",
                            "expires in {0} ({1})",
                            "有効期限まで{0}（{1}）",
                            "{0} 后到期（{1}）",
                        ],
                        &[&fmt_countdown(dt, lang), &fmt_local_time(dt, lang)],
                    )
                })
                .unwrap_or_else(|| {
                    lang.pick([
                        "만료 시각 없음",
                        "no expiry listed",
                        "有効期限の記載なし",
                        "未提供到期时间",
                    ])
                    .into()
                });
            out.push_str(&format!("    - {}: {exp}\n", br.label));
        }
    }

    if !dash.timeline.is_empty() {
        out.push_str(&lang.fill(
            [
                "\n--- 향후 14일 일정 ({0}) ---\n",
                "\n--- Upcoming 14d Deadlines ({0}) ---\n",
                "\n--- 今後14日間の予定（{0}）---\n",
                "\n--- 未来 14 天的日程（{0}）---\n",
            ],
            &[&tz_label],
        ));
        for ev in dash.timeline.iter().take(8) {
            let d_str = if ev.days_from_now < 1.0 {
                "D-0".into()
            } else {
                format!("D-{:.0}", ev.days_from_now.ceil())
            };
            let when = if ev.kind == "renewal" {
                ev.at
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d")
                    .to_string()
            } else {
                fmt_local_time(ev.at, lang)
            };
            out.push_str(&format!(
                "• [{d_str}] {} — {} ({when}) · {}\n",
                ev.account_label, ev.title, ev.detail
            ));
        }
    }
    out.trim_end().to_owned()
}

pub fn print_skill_guide() {
    println!(
        r#"# seeagents CLI Guide (v{})

Use `seeagents` directly inside chat to tell the user which AI account (OpenAI Codex, Claude, Antigravity) to burn first — with all Banked Reset & quota expiry times automatically formatted in the user's local timezone.

## Commands
- `seeagents cook [--lang ko|en|ja|zh-CN]` — Instant #1–#3 Cook Order with remaining tokens, dollar value at risk, native app to open, and soonest local-TZ expiry.
- `seeagents cook --task <coding|agent|refactoring|reasoning|writing> [--lang ko|en|ja|zh-CN]` — Filter Cook Order by the user's current task.
- `seeagents status [--task T] [--lang ko|en|ja|zh-CN] [--json]` — Full quota breakdown for every connected account + 14-day local-TZ deadline agenda + codex-reset.com odds.
- `seeagents refresh [--lang ko|en|ja|zh-CN] [--json]` — Force-sync live provider quotas & feeds, then print the updated Cook Order.
- `seeagents open` — Open the verified local dashboard.
- `seeagents board [--all]` — Session counts.
- `seeagents usage [--days N] [--json]` — Daily session usage of the last N days (1 to 120, default 30).
- `seeagents update [--check]` — Check for or install updates.
- `seeagents delegate --cd <folder> [--to auto|codex|claude|agy] TASK` — Request a second opinion.
- `seeagents --mcp` — Run the stdio MCP server.
- `seeagents skill`, `seeagents version`, `seeagents --help` — Guide, version, and usage.

## Response Style
- Lead with **#1 COOK FIRST**: account name, plan tier, which native app to open, remaining tokens/value, and soonest local-TZ expiry.
- Mention #2 and #3 in one short line each.
- Never read or expose `~/Library/Application Support/seeagents/store.json`.

[seeagents:skill] end of guide"#,
        env!("CARGO_PKG_VERSION")
    );
}

// Only a failed connection can mean there is no local server. A timeout after
// sending a refresh leaves its outcome unknown, so do not retry it offline.
async fn local_response(
    request: reqwest::RequestBuilder,
    action: &str,
) -> Result<Option<reqwest::Response>, String> {
    match request.send().await {
        Ok(response) if response.status().is_success() => Ok(Some(response)),
        Ok(response) => Err(format!("{action} failed with HTTP {}", response.status())),
        Err(error) if error.is_timeout() => Err(format!("{action} timed out")),
        Err(error) if error.is_connect() => Ok(None),
        Err(error) => Err(format!("{action} failed: {}", error.without_url())),
    }
}

fn local_http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

fn offline_refresh_accounts(snapshot: PersistedStore) -> impl Iterator<Item = AccountRecord> {
    let settings = crate::settings::from_stored(&snapshot.settings);
    snapshot.accounts.into_iter().filter(move |account| {
        account.enabled
            && settings.provider_enabled(account.provider)
            && (account.credentials.is_some()
                // Read from the running app or the `agy` CLI, without a saved login.
                || (account.provider == ProviderKind::Antigravity
                    && account.source == AccountSource::LocalAuto))
    })
}

pub fn quota_json(dash: &DashboardResponse, task: Option<&str>, full: bool) -> serde_json::Value {
    let task = task
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("all"));
    if full {
        let mut result = serde_json::json!(dash);
        result["accounts"] = serde_json::json!(shown_accounts(dash).collect::<Vec<_>>());
        if let Some(task) = task {
            result["recommendations"] = serde_json::json!(
                dash.recommendations
                    .iter()
                    .filter(|r| r.task_tags.iter().any(|tag| tag.eq_ignore_ascii_case(task)))
                    .collect::<Vec<_>>()
            );
        }
        return result;
    }
    let recommendations: Vec<_> = dash
        .recommendations
        .iter()
        .filter(|r| task.is_none_or(|t| r.task_tags.iter().any(|tag| tag.eq_ignore_ascii_case(t))))
        .take(3)
        .collect();
    let accounts: Vec<_> = recommendations
        .iter()
        .filter_map(|r| dash.accounts.iter().find(|a| a.id == r.account_id))
        .collect();
    serde_json::json!({"generated_at": dash.generated_at, "summary": dash.summary, "recommendations": recommendations, "accounts": accounts})
}

async fn fetch_text_for_client(
    task: Option<&str>,
    full: bool,
    force_refresh: bool,
    lang: &str,
    json: bool,
) -> Result<String, String> {
    let local = local_http_client().map_err(|e| e.to_string())?;
    let norm_lang = Lang::parse(lang).code();

    // Prefer the local daemon and its warm cache. The token only goes to a server
    // that first proved it knows it (another account's process may hold the port).
    // The provider client below may use the user's proxy; this one never does.
    let verified = match server::local_api_token() {
        Some(token) => match server::verified_local_server(&local, &token).await {
            Ok(url) => Some((url, token)),
            Err(server::LocalServerError::Unreachable) => None,
            Err(server::LocalServerError::Unverified(why)) => return Err(why),
        },
        None => None,
    };
    if let Some((server_url, token)) = verified {
        if force_refresh {
            let request = local
                .post(format!("{server_url}/api/refresh?lang={norm_lang}"))
                .bearer_auth(&token)
                .header(crate::security::CLIENT_HEADER, "1")
                .timeout(Duration::from_secs(12));
            if local_response(request, "Quota refresh").await?.is_none() {
                return Err("The SeeAgents server went away during the quota refresh".into());
            }
        }
        let mut params = vec![("lang", norm_lang)];
        if let Some(t) = task.filter(|s| !s.trim().is_empty()) {
            params.push(("task", t.trim()));
        }
        if full {
            params.push(("full", "1"));
        }
        if json {
            params.push(("json", "1"));
        }
        let request = local
            .get(format!("{server_url}/api/cook"))
            .bearer_auth(&token)
            .query(&params)
            .timeout(Duration::from_secs(6));
        if let Some(response) = local_response(request, "Quota lookup").await? {
            if json {
                let value: Value = response
                    .json()
                    .await
                    .map_err(|e| format!("Invalid quota JSON: {}", e.without_url()))?;
                return serde_json::to_string_pretty(&value).map_err(|e| e.to_string());
            }
            let text = response
                .text()
                .await
                .map_err(|e| e.without_url().to_string())?;
            if text.trim().is_empty() {
                return Err("Quota lookup returned an empty response".into());
            }
            return Ok(text);
        }
        return Err("The SeeAgents server went away before the quota lookup".into());
    }

    // No server: work on the store directly. The data-directory lock (also held by a
    // running server) is only taken to read and to save, never across network calls,
    // so a server starting meanwhile waits at most for a file write.
    let http = providers::build_http_client();
    let data_dir = crate::store::default_data_dir();
    // Waiting briefly: another offline call may be reading or saving right now.
    let mut persisted = {
        let _lock = server::lock_data_dir_waiting(&data_dir)
            .await
            .map_err(|e| format!("Cannot open the offline quota store: {e}"))?;
        Store::load().snapshot().await
    };
    if force_refresh {
        // The user's settings (Keychain use included) apply to this refresh too.
        crate::settings::set_current(crate::settings::from_stored(&persisted.settings));
        let mut refreshed = Vec::new();
        for before in offline_refresh_accounts(persisted.clone()) {
            let mut after = before.clone();
            providers::sync_account(&http, &mut after).await;
            refreshed.push((before, after));
        }
        let lock = Arc::new(
            server::lock_data_dir_waiting(&data_dir)
                .await
                .map_err(|e| format!("Cannot save the offline quota refresh: {e}"))?,
        );
        let store = Arc::new(Store::load());
        // Kept alive by the task until the last write has finished, even if this
        // MCP request is cancelled meanwhile.
        tokio::spawn(async move {
            let _lock = lock;
            for (before, after) in refreshed {
                // Only onto the account as it was read: edits and deletions made
                // meanwhile (by a server that came and went) win.
                server::save_account_refresh(&store, &before, after).await?;
            }
            Ok::<_, String>(store.snapshot().await)
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .map(|snapshot| persisted = snapshot)?;
    }
    let news_snap = if json && !force_refresh {
        Default::default()
    } else {
        news::fetch_news(&http).await
    };
    let dash = advisor::build_dashboard(&persisted, news_snap, norm_lang);
    if json {
        return serde_json::to_string_pretty(&quota_json(&dash, task, full))
            .map_err(|e| e.to_string());
    }
    if full {
        Ok(format_full_status_text(&dash, task, norm_lang))
    } else {
        Ok(format_cook_order_text(&dash, task, norm_lang))
    }
}

pub async fn run_cli_cook(
    task: Option<String>,
    full: bool,
    force_refresh: bool,
    lang: &str,
    json: bool,
) {
    match fetch_text_for_client(task.as_deref(), full, force_refresh, lang, json).await {
        Ok(text) => println!("{text}"),
        Err(e) => {
            eprintln!("seeagents error: {e}");
            std::process::exit(1);
        }
    }
}

/// Optional built-in MCP JSON-RPC 2.0 server over stdio (`seeagents --mcp`).
pub async fn run_mcp_stdio() {
    let _ = serve_mcp(
        BufReader::new(io::stdin()),
        io::stdout(),
        handle_mcp_request,
    )
    .await;
}

async fn serve_mcp<F, Fut>(
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    handle: F,
) -> io::Result<()>
where
    F: Fn(Value, Value) -> Fut,
    Fut: Future<Output = Value>,
{
    let mut lines = input.lines();
    // Delegations share the session-resume file and may write into the same
    // checkout. Keep those calls serial while servicing other requests.
    let delegate_slot = tokio::sync::Mutex::new(());
    let mut pending = FuturesUnordered::new();
    let mut active = HashMap::<Value, AbortHandle>::new();
    loop {
        let response = tokio::select! {
            Some((id, result)) = pending.next(), if !pending.is_empty() => {
                active.remove(&id);
                let Ok(reply) = result else { continue };
                reply
            }
            line = lines.next_line() => {
                let Some(line) = line? else {
                    // Dropping pending futures releases the queue and kill-on-drop children.
                    break;
                };
                let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                if method == "notifications/cancelled"
                    && let Some(cancel) = req.pointer("/params/requestId").and_then(|id| active.get(id))
                {
                    cancel.abort();
                }
                let Some(id) = req.get("id").cloned() else { continue };
                if method.starts_with("notifications/") {
                    continue;
                }
                if active.contains_key(&id) {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "Duplicate active request ID"}})
                } else if method == "tools/call" {
                    if pending.len() < 32 {
                        let delegate = req.pointer("/params/name").and_then(Value::as_str) == Some("seeagents_delegate");
                        let response = handle(req, id.clone());
                        let slot = &delegate_slot;
                        let (call, cancel) = abortable(async move {
                            let _guard = if delegate { Some(slot.lock().await) } else { None };
                            response.await
                        });
                        active.insert(id.clone(), cancel);
                        pending.push(async move { (id, call.await) });
                        continue;
                    }
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": "Too many pending tool calls"}})
                } else {
                    handle(req, id).await
                }
            }
        };
        let mut serialized = serde_json::to_vec(&response)?;
        serialized.push(b'\n');
        output.write_all(&serialized).await?;
        output.flush().await?;
    }
    Ok(())
}

async fn handle_mcp_request(req: Value, id: Value) -> Value {
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    if method == "initialize"
        && let Some(client) = req
            .pointer("/params/clientInfo/name")
            .and_then(Value::as_str)
    {
        crate::delegate::set_mcp_client(client);
    }
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "seeagents",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }),
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [
                    {
                        "name": "seeagents_cook_order",
                        "description": "Tell the user which AI subscription account (OpenAI Codex, Claude, Antigravity) to burn first based on expiring Banked Resets, weekly reset timing, real remaining tokens, and dollar value at risk. All expiry dates are shown in the user's local timezone.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "lang": { "type": "string", "enum": ["en", "ko", "ja", "zh-CN"], "default": "en" },
                                "task": {
                                    "type": "string",
                                    "enum": ["all", "coding", "agent", "refactoring", "reasoning", "writing"],
                                    "description": "Optional task type to filter the cook order."
                                },
                                "refresh": {
                                    "type": "boolean",
                                    "description": "Force-refresh live provider quotas before ranking."
                                }
                            }
                        }
                    },
                    {
                        "name": "seeagents_status",
                        "description": "Get the full multi-account quota snapshot, Banked Reset local-timezone expiry dates, 14-day deadlines, and codex-reset.com global reset probability.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "lang": { "type": "string", "enum": ["en", "ko", "ja", "zh-CN"], "default": "en" },
                                "refresh": {
                                    "type": "boolean",
                                    "description": "Force-refresh all connected accounts first."
                                }
                            }
                        }
                    },
                    {
                        "name": "seeagents_refresh",
                        "description": "Force-sync live quotas & reset radar across all connected Codex, Claude, and Antigravity accounts, then return the updated Cook Order.",
                        "inputSchema": {
                            "type": "object",
                            "properties": { "lang": { "type": "string", "enum": ["en", "ko", "ja", "zh-CN"], "default": "en" } }
                        }
                    },
                    {
                        "name": "seeagents_delegate",
                        "description": "Hand one self-contained task (review, second opinion, independent subtask) to another company's coding agent (Codex or Claude Code; Antigravity as `agy` with write:true only) with the user's own login, and get back only its short final answer. Auto picks Codex or Claude by the most quota left. Pass file paths, not file contents.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "task": { "type": "string", "description": "What to do, with the relevant file paths." },
                                "to": { "type": "string", "enum": ["auto", "codex", "claude", "agy"] },
                                "cwd": { "type": "string", "description": "Project folder (absolute)." },
                                "write": { "type": "boolean", "description": "Allow the sub-agent to edit files (default false: read-only)." },
                                "fresh": { "type": "boolean", "description": "Start a new sub-session instead of resuming the last one for this folder." }
                            },
                            "required": ["task", "cwd"]
                        }
                    }
                ]
            }
        }),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            let tool_name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);

            let call_result = match tool_name {
                "seeagents_cook_order" => {
                    let task = args.get("task").and_then(|t| t.as_str());
                    let refresh = args
                        .get("refresh")
                        .and_then(|r| r.as_bool())
                        .unwrap_or(false);
                    let lang = args.get("lang").and_then(|l| l.as_str()).unwrap_or("en");
                    fetch_text_for_client(task, false, refresh, lang, false).await
                }
                "seeagents_status" => {
                    let refresh = args
                        .get("refresh")
                        .and_then(|r| r.as_bool())
                        .unwrap_or(false);
                    let lang = args.get("lang").and_then(|l| l.as_str()).unwrap_or("en");
                    fetch_text_for_client(None, true, refresh, lang, false).await
                }
                "seeagents_refresh" => {
                    let lang = args.get("lang").and_then(|l| l.as_str()).unwrap_or("en");
                    fetch_text_for_client(None, false, true, lang, false).await
                }
                "seeagents_delegate" => {
                    let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
                    let target = args
                        .get("to")
                        .filter(|v| !v.is_null())
                        .map(|v| v.as_str().unwrap_or(""));
                    let to = target.and_then(crate::delegate::Target::parse);
                    let cwd = std::path::PathBuf::from(str_arg("cwd"));
                    if target.is_some_and(|v| !v.eq_ignore_ascii_case("auto")) && to.is_none() {
                        Err("Unknown delegate target (auto, codex, claude, agy)".into())
                    } else if !cwd.is_absolute() {
                        Err("cwd must be an absolute path".into())
                    } else {
                        let req = crate::delegate::DelegateReq {
                            to,
                            task: str_arg("task").to_owned(),
                            cwd,
                            write: args.get("write").and_then(Value::as_bool).unwrap_or(false),
                            fresh: args.get("fresh").and_then(Value::as_bool).unwrap_or(false),
                            max_chars: 6000,
                            timeout: std::time::Duration::from_secs(1200),
                        };
                        crate::delegate::run(req)
                            .await
                            .map(|r| crate::delegate::format_result(&r))
                    }
                }
                other => Err(format!("Unknown tool: {other}")),
            };

            match call_result {
                Ok(text) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": false
                    }
                }),
                Err(err) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": err }],
                        "isError": true
                    }
                }),
            }
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cook_and_status_localize_empty_results_and_stale_readings() {
        let mut store = PersistedStore::default();
        for (lang, empty, warning, no_match, heading) in [
            (
                "ja",
                "接続済みのアカウントがありません",
                "前回の値",
                "作業フィルター",
                "アカウント一覧",
            ),
            (
                "zh-CN",
                "还没有已连接的账号",
                "上次获取的值",
                "任务筛选条件",
                "全部账号",
            ),
        ] {
            let dashboard = advisor::build_dashboard(&store, NewsSnapshot::default(), lang);
            assert!(format_full_status_text(&dashboard, None, lang).contains(empty));
            store.accounts.push(
                serde_json::from_value(json!({
                    "id": "test", "label": "Test", "provider": "claude", "source": "manual",
                    "enabled": true, "last_error": "test error"
                }))
                .unwrap(),
            );
            let dashboard = advisor::build_dashboard(&store, NewsSnapshot::default(), lang);
            let filtered = format_cook_order_text(&dashboard, Some("unknown task"), lang);
            assert!(filtered.contains(no_match) && filtered.contains(warning));
            let full = format_full_status_text(&dashboard, None, lang);
            assert!(full.contains(heading) && full.contains(warning));
            assert!(!full.contains("{0}"));
            store.accounts.clear();
        }
    }

    #[test]
    fn failed_refresh_dates_in_cook_and_status_are_localized() {
        let mut store = PersistedStore::default();
        store.accounts.push(serde_json::from_value(json!({
            "id": "test", "label": "Test", "provider": "codex", "source": "manual",
            "enabled": true, "last_error": "private error",
            "windows": [{"id": "w", "label": "Weekly", "window_seconds": 604800, "remaining_percent": 95}]
        })).unwrap());
        let at = Utc::now() - chrono::Duration::days(3);
        for (lang, failed, unknown) in [
            ("ko", "새로고침 실패", "알 수 없습니다"),
            ("en", "Refresh failed", "unknown"),
            ("ja", "更新に失敗しました", "不明"),
            ("zh-CN", "刷新失败", "未知"),
        ] {
            let mut dash = advisor::build_dashboard(&store, NewsSnapshot::default(), lang);
            let local = fmt_local_time(at, Lang::parse(lang));
            for (time, expected) in [(Some(at), local.as_str()), (None, unknown)] {
                dash.accounts[0].last_synced_at = time;
                let cook = format_cook_order_text(&dash, None, lang);
                let full = format_full_status_text(&dash, None, lang);
                for text in [&cook, full.split_once("• Test").unwrap().1] {
                    assert!(
                        text.lines()
                            .any(|line| line.contains(failed) && line.contains(expected))
                    );
                    assert!(!text.contains("private error"));
                }
            }
            dash.accounts[0].last_error = Some(providers::asleep_error(ProviderKind::Codex));
            let asleep = format_full_status_text(&dash, None, lang);
            assert!(
                asleep
                    .lines()
                    .any(|l| l.starts_with("  ") && l.contains("Codex") && l.contains(failed))
            );
            dash.accounts[0].last_error = None;
            assert!(!format_full_status_text(&dash, None, lang).contains(failed));
        }
    }

    #[test]
    fn quota_json_has_distinct_cook_and_status_contracts() {
        let dash =
            advisor::build_dashboard(&PersistedStore::default(), NewsSnapshot::default(), "en");
        let cook = quota_json(&dash, Some("coding"), false);
        assert_eq!(cook["recommendations"], json!([]));
        assert_eq!(cook["accounts"], json!([]));
        assert!(cook.get("summary").is_some() && cook.get("timeline").is_none());
        let status = quota_json(&dash, None, true);
        assert_eq!(status["accounts"], json!([]));
        assert_eq!(status["timeline"], json!([]));
        assert!(status.get("news").is_some());
    }

    #[test]
    fn offline_refresh_respects_stored_provider_and_account_switches() {
        let account = |id: &str, provider: &str, enabled: bool, credentials: Value| {
            serde_json::from_value(json!({
                "id": id, "provider": provider, "source": "manual", "label": id,
                "enabled": enabled, "credentials": credentials
            }))
            .unwrap()
        };
        let store = PersistedStore {
            settings: json!({"providers": {"codex": false}}),
            accounts: vec![
                account("disabled-provider", "codex", true, json!({})),
                account("disabled-account", "claude", false, json!({})),
                account("no-credentials", "claude", true, Value::Null),
                account("enabled", "claude", true, json!({})),
            ],
            ..Default::default()
        };
        let ids: Vec<_> = offline_refresh_accounts(store).map(|a| a.id).collect();
        assert_eq!(ids, ["enabled"]);
    }

    #[tokio::test]
    async fn local_api_rejects_redirect_errors_and_timeouts() {
        use axum::{Router, http::StatusCode, response::Redirect, routing::get};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/ok", get(|| async { "ok" }))
            .route("/redirect", get(|| async { Redirect::temporary("/ok") }))
            .route("/failed", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
            .route("/waiting", get(std::future::pending::<StatusCode>));
        let server = tokio::spawn(axum::serve(listener, app).into_future());
        let client = local_http_client().unwrap();
        let get = |path| client.get(format!("{url}/{path}"));
        let success = local_response(get("ok"), "lookup").await.unwrap().unwrap();
        assert_eq!(success.text().await.unwrap(), "ok");
        for (path, code) in [("redirect", "307"), ("failed", "503")] {
            let error = local_response(get(path), "refresh").await.unwrap_err();
            assert!(error.contains(code));
        }
        let waiting = get("waiting").timeout(Duration::from_millis(100));
        assert_eq!(
            local_response(waiting, "refresh").await.unwrap_err(),
            "refresh timed out"
        );
        server.abort();
    }

    #[tokio::test]
    async fn schema_languages_and_invalid_delegate_arguments() {
        let listed = handle_mcp_request(json!({"method":"tools/list"}), json!(1)).await;
        for name in [
            "seeagents_cook_order",
            "seeagents_status",
            "seeagents_refresh",
        ] {
            let tool = listed["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap();
            assert_eq!(tool["inputSchema"]["properties"]["lang"]["default"], "en");
        }
        // Both invalid requests must be rejected before any actual agent lookup.
        let absolute = std::env::temp_dir();
        for (target, cwd, message) in [
            (
                "unknown",
                absolute.to_str().unwrap(),
                "Unknown delegate target",
            ),
            ("auto", "relative", "absolute path"),
        ] {
            let reply = handle_mcp_request(json!({"method":"tools/call","params":{"name":"seeagents_delegate","arguments":{"task":"fixture","to":target,"cwd":cwd}}}), json!(2)).await;
            assert_eq!(reply["result"]["isError"], true);
            assert!(
                reply["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains(message)
            );
        }
    }

    #[tokio::test]
    async fn eof_releases_running_and_queued_delegations() {
        let (client, server) = io::duplex(4096);
        let (input, output) = io::split(server);
        let (started, mut events) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(serve_mcp(BufReader::new(input), output, move |_, id| {
            let started = started.clone();
            async move {
                started.send(id).unwrap();
                std::future::pending().await
            }
        }));
        let (_, mut write) = io::split(client);
        for id in [1, 2] {
            let request =
                json!({"method":"tools/call","id":id,"params":{"name":"seeagents_delegate"}});
            write
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
        }
        assert_eq!(events.recv().await, Some(json!(1)));
        write.shutdown().await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(events.recv().await, None);
    }

    #[tokio::test]
    async fn pending_call_allows_ping_and_cancellation_by_id() {
        let (client, server) = io::duplex(4096);
        let (input, output) = io::split(server);
        let task = tokio::spawn(serve_mcp(
            BufReader::new(input),
            output,
            |req, id| async move {
                if id == "long" {
                    std::future::pending::<()>().await;
                }
                if id == "next" {
                    return json!({"id":id});
                }
                handle_mcp_request(req, id).await
            },
        ));
        let (read, mut write) = io::split(client);
        let mut replies = BufReader::new(read).lines();
        write
            .write_all(
                concat!(
                    "{\"method\":\"tools/call\",\"id\":\"long\",\"params\":{\"name\":\"seeagents_delegate\"}}\n",
                    "{\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\n",
                    "{\"method\":\"ping\",\"id\":1}\n",
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(3), replies.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ping: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ping, json!({"jsonrpc":"2.0","id":1,"result":{}}));
        write
            .write_all(
                b"{\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":\"long\"}}\n",
            )
            .await
            .unwrap();
        // The next serial delegation must run before the client disconnects.
        let next =
            json!({"method":"tools/call","id":"next","params":{"name":"seeagents_delegate"}});
        write
            .write_all(format!("{next}\n").as_bytes())
            .await
            .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(3), replies.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&reply).unwrap(),
            json!({"id":"next"})
        );
        write.shutdown().await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(replies.next_line().await.unwrap().is_none());
    }
}
