use crate::i18n::Lang;
use crate::models::{AccountRecord, DashboardResponse, NotificationSettings, QuotaWindow};
use crate::settings::Settings;
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use tokio::process::Command;
use tokio::sync::Mutex;

#[derive(Default)]
struct Recovery {
    previous: Option<f64>,
    /// The reset clock's key for "that window is back" (`countdown_key`), if it has a reset.
    back: Option<String>,
    pending: Option<f64>,
}

impl Recovery {
    /// `announced`: whether the notice of that key was sent; the recovery is no news then.
    fn observe(
        &mut self,
        current: Option<f64>,
        back: Option<String>,
        announced: impl Fn(&str) -> bool,
    ) {
        let Some(current) = current else { return };
        let previous = self.previous.replace(current);
        let before = std::mem::replace(&mut self.back, back);
        if previous.is_some_and(|old| old <= 15.0)
            && current >= 95.0
            && !before.is_some_and(|key| announced(&key))
        {
            self.pending = Some(current);
        }
    }
}

pub struct Notifier {
    /// Next attempt for each alert (short for in-flight/failed delivery, full cooldown on success).
    retry_at: Mutex<HashMap<String, DateTime<Utc>>>,
    /// Track previous session % per account to detect 5h recovery
    prev_session: Mutex<HashMap<String, Recovery>>,
    /// Where sent alerts are kept, so a restart does not send them again.
    sent_file: Option<std::path::PathBuf>,
}

/// The notices `evaluate` may send: the older `/api/notifications` values and the
/// switches in Settings must both be on. The Codex forecast also needs Codex itself.
pub fn switched_on(mut saved: NotificationSettings, settings: &Settings) -> NotificationSettings {
    let n = &settings.notifications;
    saved.banked_expiry_24h &= n.banked_expiry;
    saved.renewal_d3 &= n.renewal;
    saved.codex_reset_signal &= n.codex_forecast && settings.providers.codex;
    saved.session_recovery &= n.reset_countdown;
    saved
}

/// A failed delivery (no notification service, PowerShell refused) waits this long
/// before the same alert is tried again, instead of every clock tick.
const FAILED_RETRY_SECONDS: i64 = 5 * 60;

impl Notifier {
    #[cfg(test)]
    pub fn new() -> Self {
        Self {
            retry_at: Mutex::new(HashMap::new()),
            prev_session: Mutex::new(HashMap::new()),
            sent_file: None,
        }
    }

    /// A notifier that remembers sent alerts in `file` across restarts.
    pub fn persistent(file: std::path::PathBuf) -> Self {
        let now = Utc::now();
        let mut sent: HashMap<String, DateTime<Utc>> = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        sent.retain(|_, until| *until > now);
        Self {
            retry_at: Mutex::new(sent),
            prev_session: Mutex::new(HashMap::new()),
            sent_file: Some(file),
        }
    }

    pub async fn send_test(&self, lang: Lang) -> Result<(), String> {
        send_desktop_notification(
            lang.pick([
                "SeeAgents 알림 테스트",
                "SeeAgents notification test",
                "SeeAgents 通知テスト",
                "SeeAgents 通知测试",
            ]),
            lang.pick([
                "한도와 리셋권, 재결제 소식을 이렇게 알려 드립니다.",
                "Limits, Banked Resets and renewals are announced like this.",
                "利用枠、Banked Reset、更新日はこのようにお知らせします。",
                "额度、Banked Reset 和续费会这样提醒你。",
            ]),
        )
        .await
    }

    pub async fn evaluate(
        &self,
        dashboard: &DashboardResponse,
        settings: &NotificationSettings,
        lang: Lang,
    ) {
        // A limit that came back while this was off is not news once it is on again.
        if !(settings.enabled && settings.session_recovery) {
            self.prev_session.lock().await.clear();
        }
        if !settings.enabled {
            return;
        }
        let now = Utc::now();
        self.retry_at.lock().await.retain(|_, until| *until > now);

        for acc in &dashboard.accounts {
            if !(acc.enabled && acc.provider_enabled) {
                // As above: what comes back meanwhile is no news later.
                self.prev_session.lock().await.remove(&acc.id);
                continue;
            }

            // 1. Banked Reset expiring within 24h
            if settings.banked_expiry_24h
                && let Some(hrs) = acc.earliest_banked_expiry_hours
                && hrs > 0.0
                && hrs <= 24.0
            {
                let key = format!("banked-24h-{}", acc.id);
                let title = lang.fill(
                    [
                        "리셋권 만료 임박 · {0}",
                        "Banked Reset expiring · {0}",
                        "Banked Reset がまもなく失効 · {0}",
                        "Banked Reset 即将到期 · {0}",
                    ],
                    &[&acc.label],
                );
                let body = lang.fill(
                    [
                        "{0} 리셋권이 약 {1}시간 뒤 만료됩니다. 남은 한도를 먼저 쓰고 만료 전에 리셋권을 사용하세요.",
                        "{0}: a Banked Reset expires in about {1}h. Use up your current quota, then trigger it in time.",
                        "{0} の Banked Reset が約{1}時間後に失効します。現在の枠を使い切り、その前に発動してください。",
                        "{0} 的 Banked Reset 将在约 {1} 小时后到期。请先用完当前额度，再及时触发。",
                    ],
                    &[
                        &acc.token_estimate.tier_label,
                        &format!("{:.0}", hrs.max(1.0)),
                    ],
                );
                self.send_if_due(&key, now, 12, send_desktop_notification(&title, &body))
                    .await;
            }

            // 2. Billing renewal D-3
            if settings.renewal_d3
                && let Some(days) = acc.renewal_days_left
                && (0..=3).contains(&days)
            {
                let key = format!(
                    "renewal-{}-{}",
                    acc.id,
                    acc.next_renewal_iso.as_deref().unwrap_or("")
                );
                let title = lang.fill(
                    [
                        "재결제 D-{0} · {1}",
                        "Renewal D-{0} · {1}",
                        "更新 D-{0} · {1}",
                        "续费 D-{0} · {1}",
                    ],
                    &[&days, &acc.label],
                );
                let body = lang.fill(
                    if days == 0 {
                        [
                            "{0} ({1}) 재결제일이 오늘입니다. 남은 한도를 확인하세요.",
                            "{0} ({1}) renews today. Check your remaining quota.",
                            "{0}（{1}）は今日更新されます。残りの枠を確認してください。",
                            "{0}（{1}）今天续费。请查看剩余额度。",
                        ]
                    } else {
                        [
                            "{0} ({1}) 재결제까지 {2}일 남았습니다. 결제 전에 남은 한도를 확인하세요.",
                            "{0} ({1}) renews in {2}d. Check your remaining quota before billing.",
                            "{0}（{1}）は{2}日後に更新されます。請求前に残りの枠を確認してください。",
                            "{0}（{1}）将在 {2} 天后续费。请在扣款前查看剩余额度。",
                        ]
                    },
                    &[&acc.provider_name, &acc.token_estimate.tier_label, &days],
                );
                self.send_if_due(&key, now, 24, send_desktop_notification(&title, &body))
                    .await;
            }

            // 3. 5h session recovery (from <=15% to >=95%)
            if settings.session_recovery && acc.quota_eligible {
                let session = acc.windows.iter().find(|w| is_session(w));
                let session_rem = session.and_then(|w| w.remaining_percent);
                let back = session.and_then(|w| Some(countdown_key(&acc.id, w, w.resets_at?, 0)));
                let pending = {
                    // A notice being sent, or one that failed, is tried again within minutes.
                    let sent = self.retry_at.lock().await;
                    let long_after = now + chrono::Duration::hours(1);
                    let announced = |key: &str| sent.get(key).is_some_and(|t| *t > long_after);
                    let mut sessions = self.prev_session.lock().await;
                    let recovery = sessions.entry(acc.id.clone()).or_default();
                    recovery.observe(session_rem, back, announced);
                    recovery.pending
                };
                if let Some(curr) = pending {
                    let key = format!("recovery-{}", acc.id);
                    let title = lang.fill(
                        [
                            "5시간 한도 회복 · {0}",
                            "5h limit recovered · {0}",
                            "5時間枠が回復 · {0}",
                            "5 小时额度已恢复 · {0}",
                        ],
                        &[&acc.label],
                    );
                    let body = lang.fill(
                        [
                            "{0}의 5시간 한도가 다시 {1}% 남았습니다.",
                            "{0}: the 5h limit is back to {1}% left.",
                            "{0} の5時間枠は残り {1}% に戻りました。",
                            "{0} 的 5 小时额度现在剩余 {1}%。",
                        ],
                        &[&acc.provider_name, &format!("{curr:.0}")],
                    );
                    if self
                        .send_if_due(&key, now, 3, send_desktop_notification(&title, &body))
                        .await
                        && let Some(recovery) = self.prev_session.lock().await.get_mut(&acc.id)
                        && recovery.pending == pending
                    {
                        recovery.pending = None;
                    }
                }
            }
        }

        // 4. codex-reset.com high reset probability (>= 50%)
        if settings.codex_reset_signal
            && let Some(prob) = dashboard
                .news
                .codex_forecast
                .as_ref()
                .and_then(|f| f.prob_24h)
            && prob >= 50
        {
            let key = "codex-prob-50".to_owned();
            let title = lang.fill(
                [
                    "Codex 전체 초기화 확률 {0}%",
                    "Codex global reset odds {0}%",
                    "Codex 全体リセットの確率 {0}%",
                    "Codex 全局重置概率 {0}%",
                ],
                &[&prob],
            );
            let body = lang.pick([
                "codex-reset.com의 24시간 예측이 높습니다. 남은 Codex 한도를 먼저 쓰세요.",
                "The 24h forecast of codex-reset.com is high. Use your remaining Codex quota first.",
                "codex-reset.com の24時間予測が高くなっています。残りの Codex 枠を先に使ってください。",
                "codex-reset.com 的 24 小时预测偏高。请先使用剩余的 Codex 额度。",
            ]);
            self.send_if_due(&key, now, 12, send_desktop_notification(&title, body))
                .await;
        }
    }

    /// Reset clock: run every few seconds from stored reset times (no network). Sends
    /// what [`clock_alerts`] finds, each alert key once.
    pub async fn quota_clock(
        &self,
        accounts: &[AccountRecord],
        now: DateTime<Utc>,
        countdown: bool,
        evaporation: bool,
        low_levels: &[u8],
        lang: Lang,
    ) {
        self.retry_at.lock().await.retain(|_, until| *until > now);
        let mut alerts = clock_alerts(accounts, now, countdown, evaporation, lang);
        alerts.extend(low_alerts(accounts, now, low_levels, lang));
        for alert in alerts {
            self.send_if_due(
                &alert.key,
                now,
                24 * 8,
                send_desktop_notification(&alert.title, &alert.body),
            )
            .await;
        }
    }

    async fn send_if_due(
        &self,
        key: &str,
        now: DateTime<Utc>,
        cooldown_hours: i64,
        send: impl Future<Output = Result<(), String>>,
    ) -> bool {
        {
            let mut retry_at = self.retry_at.lock().await;
            if retry_at.get(key).is_some_and(|until| *until > now) {
                return false;
            }
            // Delivery has a 10-second timeout. Reserve this attempt so concurrent
            // evaluations cannot both send it; a failed/cancelled attempt can retry.
            retry_at.insert(key.to_owned(), now + chrono::Duration::seconds(20));
        }
        let ok = send.await.is_ok();
        let saved = {
            let mut retry_at = self.retry_at.lock().await;
            let until = if ok {
                now + chrono::Duration::hours(cooldown_hours)
            } else {
                now + chrono::Duration::seconds(FAILED_RETRY_SECONDS)
            };
            retry_at.insert(key.to_owned(), until);
            ok.then(|| serde_json::to_vec(&*retry_at).ok()).flatten()
        };
        if let (Some(file), Some(bytes)) = (self.sent_file.clone(), saved) {
            let written =
                tokio::task::spawn_blocking(move || crate::store::write_private(&file, &bytes))
                    .await;
            if !matches!(written, Ok(Ok(()))) {
                tracing::debug!("could not save sent alerts");
            }
        }
        ok
    }
}

/// Reset times move by seconds between readings: alert keys use the 10-minute slot.
fn reset_slot(reset: DateTime<Utc>) -> i64 {
    (reset.timestamp() + 300).div_euclid(600)
}

/// The key of a countdown notice, `step` minutes before `reset` (0: it is back).
fn countdown_key(account: &str, w: &QuotaWindow, reset: DateTime<Utc>, step: i64) -> String {
    format!("countdown:{account}:{}:{}:{step}", w.id, reset_slot(reset))
}

/// One alert of the reset clock. `key` names the window, its reset and the step, so
/// each step is sent once per window.
#[derive(Debug, Clone, PartialEq)]
pub struct ClockAlert {
    pub key: String,
    pub title: String,
    pub body: String,
}

fn is_weekly(w: &QuotaWindow) -> bool {
    w.window_seconds.is_some_and(|s| s >= 6 * 24 * 3600)
        || w.label.to_lowercase().contains("weekly")
}

fn is_session(w: &QuotaWindow) -> bool {
    w.window_seconds == Some(5 * 3600) || w.label.to_lowercase().contains("5h")
}

/// The account to switch to while `except` is low: enabled, readable, and the most
/// left in its tightest overall (5-hour / weekly) window, at least 20%.
fn alternative<'a>(
    accounts: &'a [AccountRecord],
    except: &AccountRecord,
    now: DateTime<Utc>,
) -> Option<(&'a AccountRecord, f64)> {
    accounts
        .iter()
        .filter(|a| {
            crate::advisor::quota_eligible(a, now)
                && a.id != except.id
                && crate::models::listed_login(a, accounts)
        })
        .filter_map(|a| {
            let left = a
                .windows
                .iter()
                .filter(|w| is_weekly(w) || is_session(w))
                .filter(|w| w.resets_at.is_none_or(|r| r > now))
                .filter_map(|w| w.remaining_percent.filter(|l| l.is_finite()))
                .reduce(f64::min)?;
            (left >= 20.0).then_some((a, left))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// " Use … instead" (or "no other account has room"), appended to a running-low alert.
fn switch_hint(
    accounts: &[AccountRecord],
    low: &AccountRecord,
    now: DateTime<Utc>,
    lang: Lang,
) -> String {
    match alternative(accounts, low, now) {
        Some((alt, left)) => lang.fill(
            [
                "대신 {0} · {1} 계정을 쓰세요({2}% 남음).",
                "Switch to {0} · {1} ({2}% left).",
                "代わりに {0} · {1} を使ってください（残り {2}%）。",
                "请改用 {0} · {1}（剩余 {2}%）。",
            ],
            &[
                &alt.provider.display_name(),
                &alt.label,
                &format!("{left:.0}"),
            ],
        ),
        None => lang.fill(
            [
                "다른 계정도 여유가 없습니다.",
                "No other account has room left.",
                "他のアカウントにも余裕がありません。",
                "其他账号也没有余量。",
            ],
            &[],
        ),
    }
}

/// Countdown steps before a used-up window comes back, in minutes (0 = it is back).
const COUNTDOWN: [i64; 4] = [15, 5, 1, 0];

pub fn clock_alerts(
    accounts: &[AccountRecord],
    now: DateTime<Utc>,
    countdown: bool,
    evaporation: bool,
    lang: Lang,
) -> Vec<ClockAlert> {
    let mut out = Vec::new();
    for acc in accounts
        .iter()
        .filter(|a| a.enabled && crate::models::listed_login(a, accounts))
    {
        for w in acc.windows.iter().filter(|w| is_weekly(w) || is_session(w)) {
            let (Some(reset), Some(left)) = (w.resets_at, w.remaining_percent) else {
                continue;
            };
            let mins = (reset - now).num_seconds() as f64 / 60.0;
            let window = if is_weekly(w) {
                lang.fill(["주간 한도", "Weekly limit", "週次枠", "每周额度"], &[])
            } else {
                lang.fill(["5시간 한도", "5h limit", "5時間枠", "5 小时额度"], &[])
            };
            let base = format!("{}:{}:{}", acc.id, w.id, reset_slot(reset));
            // Used up: count down to the moment it is back. The stored reading predates
            // the reset, so "back" is announced from the clock, within 10 minutes after.
            if countdown && left <= 5.0 {
                let step = COUNTDOWN.iter().copied().find(|&m| {
                    if m == 0 {
                        (-10.0..=0.0).contains(&mins)
                    } else {
                        mins > 0.0 && mins <= m as f64 && mins > next_step(m) as f64
                    }
                });
                if let Some(m) = step {
                    let body = if m == 0 {
                        lang.fill(
                            [
                                "{0}의 {1}가 다시 찼습니다. 지금 쓸 수 있습니다.",
                                "{0}: {1} is back. You can use it now.",
                                "{0} の{1}が戻りました。今すぐ使えます。",
                                "{0} 的{1}已恢复，现在可以使用。",
                            ],
                            &[&acc.label, &window],
                        )
                    } else {
                        lang.fill(
                            [
                                "{0} · {1} 초기화까지 {2}분 이내입니다.",
                                "{0}: {1} resets within {2} min.",
                                "{0} の{1}は{2}分以内にリセットされます。",
                                "{0} 的{1}将在 {2} 分钟内重置。",
                            ],
                            &[&acc.label, &window, &m],
                        ) + " "
                            + &switch_hint(accounts, acc, now, lang)
                    };
                    out.push(ClockAlert {
                        key: countdown_key(&acc.id, w, reset, m),
                        title: lang.fill(
                            ["한도 리셋", "Limit reset", "枠のリセット", "额度重置"],
                            &[],
                        ),
                        body,
                    });
                }
            }
            // Left unused shortly before it resets.
            if evaporation && acc.last_error.is_none() && mins > 0.0 {
                let step = if is_weekly(w) {
                    if left >= 30.0 && mins <= 3.0 * 60.0 {
                        Some("3h")
                    } else if left >= 30.0 && mins <= 24.0 * 60.0 {
                        Some("24h")
                    } else {
                        None
                    }
                } else if left >= 50.0 && mins <= 30.0 {
                    Some("30m")
                } else {
                    None
                };
                if let Some(step) = step {
                    let when = if mins >= 90.0 {
                        lang.fill(
                            ["{0}시간", "{0}h", "{0}時間", "{0} 小时"],
                            &[&format!("{:.0}", mins / 60.0)],
                        )
                    } else {
                        lang.fill(
                            ["{0}분", "{0} min", "{0}分", "{0} 分钟"],
                            &[&format!("{:.0}", mins.max(1.0))],
                        )
                    };
                    out.push(ClockAlert {
                        key: format!("evaporate:{base}:{step}"),
                        title: lang.fill(
                            [
                                "남은 한도 초기화 임박",
                                "Unused quota about to reset",
                                "利用枠がまもなくリセットされます",
                                "剩余额度即将重置",
                            ],
                            &[],
                        ),
                        body: lang.fill(
                            [
                                "{0}의 {1} {2}%가 {3} 뒤 초기화됩니다. 먼저 쓰세요.",
                                "{0}: {2}% of the {1} resets in {3}. Use it first.",
                                "{0} の{1}の {2}% が{3}後にリセットされます。先に使ってください。",
                                "{0} 的{1}还剩 {2}%，将在 {3}后重置，请先使用。",
                            ],
                            &[&acc.label, &window, &format!("{left:.0}"), &when],
                        ),
                    });
                }
            }
        }
    }
    out
}

/// A 5-hour, weekly or per-model weekly limit fell to one of `levels` (% left): one
/// alert per window and level, the lowest level reached only, with the time it runs
/// out at the current pace when that is before its reset.
pub fn low_alerts(
    accounts: &[AccountRecord],
    now: DateTime<Utc>,
    levels: &[u8],
    lang: Lang,
) -> Vec<ClockAlert> {
    let mut out = Vec::new();
    if levels.is_empty() {
        return out;
    }
    for acc in accounts
        .iter()
        .filter(|a| a.enabled && a.last_error.is_none() && crate::models::listed_login(a, accounts))
    {
        let paces = crate::pace::paces(acc, now);
        for w in &acc.windows {
            let (Some(reset), Some(left)) = (w.resets_at, w.remaining_percent) else {
                continue;
            };
            // A reading from before the reset is stale; even a sudden drop to zero must warn.
            if !left.is_finite() || reset <= now {
                continue;
            }
            let Some(level) = levels
                .iter()
                .copied()
                .filter(|l| left <= f64::from(*l))
                .min()
            else {
                continue;
            };
            let window = if !matches!(
                w.label.to_ascii_lowercase().as_str(),
                "weekly" | "weekly (7d)" | "5h" | "session (5h)" | "session"
            ) {
                // Model-scoped windows keep their own names.
                w.label.clone()
            } else if is_weekly(w) {
                lang.fill(["주간 한도", "Weekly limit", "週次枠", "每周额度"], &[])
            } else {
                lang.fill(["5시간 한도", "5h limit", "5時間枠", "5 小时额度"], &[])
            };
            let empty = paces
                .iter()
                .find(|p| p.window_id == w.id)
                .and_then(|p| p.empty_at)
                .filter(|at| *at > now);
            let mut body = lang.fill(
                [
                    "{0}의 {1}가 {2}% 남았습니다.",
                    "{0}: {2}% of the {1} left.",
                    "{0} の{1}は残り {2}% です。",
                    "{0} 的{1}还剩 {2}%。",
                ],
                &[&acc.label, &window, &format!("{left:.0}")],
            );
            if let Some(at) = empty {
                let mins = ((at - now).num_seconds() as f64 / 60.0).max(1.0);
                let when = if mins >= 90.0 {
                    lang.fill(
                        ["{0}시간", "{0}h", "{0}時間", "{0} 小时"],
                        &[&format!("{:.0}", mins / 60.0)],
                    )
                } else {
                    lang.fill(
                        ["{0}분", "{0} min", "{0}分", "{0} 分钟"],
                        &[&format!("{mins:.0}")],
                    )
                };
                body.push(' ');
                body.push_str(&lang.fill(
                    [
                        "지금 속도면 약 {0} 뒤 바닥납니다.",
                        "At this pace it runs out in about {0}.",
                        "このペースだと約{0}で尽きます。",
                        "按当前速度约 {0}后用完。",
                    ],
                    &[&when],
                ));
            }
            body.push(' ');
            body.push_str(&switch_hint(accounts, acc, now, lang));
            out.push(ClockAlert {
                key: format!("low:{}:{}:{}:{level}", acc.id, w.id, reset_slot(reset)),
                title: lang.fill(
                    ["한도 부족", "Limit running low", "残り枠わずか", "额度不足"],
                    &[],
                ),
                body,
            });
        }
    }
    out
}

fn next_step(m: i64) -> i64 {
    COUNTDOWN.iter().copied().find(|&s| s < m).unwrap_or(0)
}

#[cfg(target_os = "macos")]
fn notification_command(title: &str, message: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        "--",
        title,
        message,
    ]);
    cmd
}

#[cfg(target_os = "linux")]
fn notification_command(title: &str, message: &str) -> Command {
    let mut cmd = Command::new("notify-send");
    cmd.args(["--app-name=SeeAgents", "--", title, message]);
    cmd
}

#[cfg(windows)]
fn notification_command(title: &str, message: &str) -> Command {
    // The script is fixed. Account labels are passed as data, including quotes and XML.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime]
$xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02)
$text = $xml.GetElementsByTagName('text')
$null = $text.Item(0).AppendChild($xml.CreateTextNode($env:SEEAGENTS_NOTICE_TITLE))
$null = $text.Item(1).AppendChild($xml.CreateTextNode($env:SEEAGENTS_NOTICE_BODY))
$toast = [Windows.UI.Notifications.ToastNotification, Windows.UI.Notifications, ContentType=WindowsRuntime]::new($xml)
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($env:SEEAGENTS_NOTICE_APP_ID)
$notifier.Show($toast)
"#;
    let mut cmd = Command::new("powershell.exe");
    cmd.creation_flags(0x08000000)
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env(
            "SEEAGENTS_NOTICE_APP_ID",
            if crate::desktop::shell_attached()
                && std::env::current_exe().ok().is_some_and(|p| {
                    p.parent()
                        .and_then(|d| d.file_name())
                        .is_some_and(|name| name != "debug" && name != "release")
                })
            {
                "app.seeagents.desktop"
            } else {
                r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe"
            },
        )
        .env("SEEAGENTS_NOTICE_TITLE", title)
        .env("SEEAGENTS_NOTICE_BODY", message);
    cmd
}

pub async fn send_desktop_notification(title: &str, message: &str) -> Result<(), String> {
    #[cfg(not(test))]
    let mask = crate::settings::current().privacy.mask;
    #[cfg(test)]
    let mask = tests::MASK.get();
    // Account names are often emails: this is the one way out for all of these notices.
    let [title, message] = [title, message].map(|text| crate::desktop::notice_text(text, mask));
    let (title, message) = (title.as_str(), message.as_str());
    // Tests see the alert's key and text, not a notice on the developer's screen.
    #[cfg(test)]
    tests::SENT.with_borrow_mut(|sent| sent.push(format!("{title}\n{message}")));
    if cfg!(test) {
        return Ok(());
    }
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    {
        use std::process::Stdio;
        let mut cmd = notification_command(title, message);
        let status = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .status(),
        )
        .await
        .map_err(|_| "Desktop notification timed out".to_owned())?
        .map_err(|e| format!("Desktop notification unavailable: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Desktop notification command exited with {status}"))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (title, message);
        Err("Desktop notifications are unavailable on this platform".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AccountSource, BillingInfo, ProviderKind};
    use chrono::Duration;

    fn acc(windows: Vec<QuotaWindow>) -> AccountRecord {
        AccountRecord {
            id: "a1".into(),
            provider: ProviderKind::Claude,
            source: AccountSource::OAuth,
            label: "Max".into(),
            email: None,
            plan: None,
            native_app_note: None,
            task_tags: vec![],
            billing: BillingInfo::default(),
            manual_banked_resets: vec![],
            api_banked_resets: vec![],
            windows,
            extra_credits_balance: None,
            profile_stats: None,
            last_synced_at: None,
            last_error: None,
            failed_sync_started_at: None,
            needs_reconnect: false,
            enabled: true,
            credentials: None,
        }
    }

    fn win(id: &str, secs: u64, left: f64, reset: DateTime<Utc>) -> QuotaWindow {
        QuotaWindow {
            id: id.into(),
            label: if secs == 18000 {
                "5h".into()
            } else {
                "Weekly".into()
            },
            remaining_percent: Some(left),
            used_percent: Some(100.0 - left),
            window_seconds: Some(secs),
            resets_at: Some(reset),
            extra_note: None,
        }
    }

    thread_local! {
        /// What would have been shown, and `privacy.mask`, for the test on this thread.
        pub(super) static SENT: std::cell::RefCell<Vec<String>> =
            const { std::cell::RefCell::new(Vec::new()) };
        pub(super) static MASK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Runs `evaluate` with every notice due: the 5-hour limit has just come back.
    async fn send_all(notifier: &Notifier, lang: Lang, on: &NotificationSettings) -> Vec<String> {
        let now = Utc::now();
        let mut account = acc(vec![win("five_hour", 18000, 0.0, now + Duration::hours(4))]);
        account.label = "alice@example.com".into();
        account.last_synced_at = Some(now);
        account.api_banked_resets = vec![crate::models::BankedResetCredit {
            id: "b".into(),
            label: "Banked Reset".into(),
            expires_at: Some(now + Duration::hours(5)),
            source: "claude_api".into(),
        }];
        account.billing.next_renewal_date = Some(
            (chrono::Local::now().date_naive() + Duration::days(2))
                .format("%Y-%m-%d")
                .to_string(),
        );
        let mut store = crate::models::PersistedStore {
            accounts: vec![account],
            ..Default::default()
        };
        SENT.take();
        for left in [0.0, 100.0] {
            store.accounts[0].windows[0].remaining_percent = Some(left);
            let mut dash = crate::advisor::build_dashboard(&store, Default::default(), lang.code());
            dash.news.codex_forecast =
                serde_json::from_value(serde_json::json!({ "prob_24h": 70 })).unwrap();
            notifier.evaluate(&dash, on, lang).await;
        }
        SENT.take()
    }

    #[tokio::test]
    async fn every_notice_is_written_in_the_language_of_the_app() {
        for (lang, words, test_word) in [
            (Lang::Ko, ["만료", "확률", "회복", "재결제"], "알림"),
            (Lang::En, ["expires", "odds", "recovered", "renews"], "test"),
            (Lang::Ja, ["失効", "確率", "回復", "更新"], "通知"),
            (Lang::ZhCn, ["到期", "概率", "恢复", "续费"], "通知"),
        ] {
            let notifier = Notifier::new();
            let sent = send_all(&notifier, lang, &NotificationSettings::default()).await;
            assert_eq!(sent.len(), 4, "{sent:?}");
            for word in words {
                assert_eq!(
                    sent.iter().filter(|text| text.contains(word)).count(),
                    1,
                    "{lang:?} {word}: {sent:?}"
                );
            }
            notifier.send_test(lang).await.unwrap();
            let test = SENT.take();
            assert!(test[0].contains(test_word), "{lang:?}: {test:?}");
        }
    }

    #[tokio::test]
    async fn settings_and_the_older_values_must_both_allow_a_notice() {
        async fn kinds(change: serde_json::Value, saved: NotificationSettings) -> String {
            let settings = crate::settings::apply_patch(
                &crate::Settings::default(),
                &serde_json::json!({ "notifications": change }),
            )
            .unwrap();
            let notifier = Notifier::new();
            let mut without_codex = settings.clone();
            without_codex.providers.codex = false;
            assert!(!switched_on(saved.clone(), &without_codex).codex_reset_signal);
            let on = switched_on(saved, &settings);
            send_all(&notifier, Lang::En, &on).await;
            let sent = notifier.retry_at.lock().await;
            let mut kinds: Vec<&str> = sent.keys().filter_map(|k| k.split('-').next()).collect();
            kinds.sort();
            kinds.join(" ")
        }
        use serde_json::json;
        let saved = NotificationSettings::default;
        // The recovery follows the reset switch, which is off until asked for.
        assert_eq!(kinds(json!({}), saved()).await, "banked codex renewal");
        assert_eq!(
            kinds(json!({ "resetCountdown": true }), saved()).await,
            "banked codex recovery renewal"
        );
        assert_eq!(
            kinds(json!({ "renewal": false }), saved()).await,
            "banked codex"
        );
        assert_eq!(
            kinds(json!({ "codexForecast": false }), saved()).await,
            "banked renewal"
        );
        let old = NotificationSettings {
            renewal_d3: false,
            codex_reset_signal: false,
            session_recovery: false,
            ..saved()
        };
        assert_eq!(
            kinds(json!({ "resetCountdown": true }), old).await,
            "banked"
        );
    }

    #[tokio::test]
    async fn a_recovery_while_the_switch_was_off_is_not_announced_later() {
        let now = Utc::now();
        let notifier = Notifier::new();
        let on = NotificationSettings::default();
        let off = NotificationSettings {
            session_recovery: false,
            ..on.clone()
        };
        let mut account = acc(vec![win("five_hour", 18000, 0.0, now + Duration::hours(4))]);
        account.last_synced_at = Some(now);
        let mut store = crate::models::PersistedStore {
            accounts: vec![account],
            ..Default::default()
        };
        for (left, switches) in [(0.0, &on), (100.0, &off), (100.0, &on)] {
            store.accounts[0].windows[0].remaining_percent = Some(left);
            let dash = crate::advisor::build_dashboard(&store, Default::default(), "en");
            notifier.evaluate(&dash, switches, Lang::En).await;
        }
        assert!(notifier.retry_at.lock().await.is_empty());
    }

    #[tokio::test]
    async fn accounts_of_a_provider_that_is_off_send_no_notice() {
        let now = Utc::now();
        let notifier = Notifier::new();
        let mut account = acc(vec![win("five_hour", 18000, 0.0, now + Duration::hours(4))]);
        account.last_synced_at = Some(now);
        let provider = account.provider;
        let mut store = crate::models::PersistedStore {
            accounts: vec![account],
            ..Default::default()
        };
        SENT.take();
        let mut off = serde_json::json!({ "providers": {} });
        off["providers"][serde_json::json!(provider).as_str().unwrap()] = false.into();
        // The limit comes back while the provider is off: no news once it is on again.
        for (left, settings) in [
            (0.0, serde_json::json!({})),
            (100.0, off),
            (100.0, serde_json::json!({})),
        ] {
            store.accounts[0].windows[0].remaining_percent = Some(left);
            store.settings = settings;
            store.accounts[0].api_banked_resets = if store.settings["providers"].is_object() {
                vec![crate::models::BankedResetCredit {
                    id: "b".into(),
                    label: "Banked Reset".into(),
                    expires_at: Some(now + Duration::hours(5)),
                    source: "claude_api".into(),
                }]
            } else {
                vec![]
            };
            let dash = crate::advisor::build_dashboard(&store, Default::default(), "en");
            notifier
                .evaluate(&dash, &NotificationSettings::default(), Lang::En)
                .await;
        }
        assert_eq!(SENT.take(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_reset_that_was_announced_is_not_announced_again_as_a_recovery() {
        let now = Utc::now();
        let on = NotificationSettings::default();
        // Left before the reset, minutes the clock runs past it, recoveries announced.
        for (left, past, expected) in [(0.0, 2, 0), (12.0, 2, 1), (0.0, -30, 1)] {
            let notifier = Notifier::new();
            let reset = now + Duration::minutes(30);
            let mut account = acc(vec![win("five_hour", 18000, left, reset)]);
            account.last_synced_at = Some(now);
            let mut store = crate::models::PersistedStore {
                accounts: vec![account],
                ..Default::default()
            };
            SENT.take();
            let check = async |store: &crate::models::PersistedStore| {
                let dash = crate::advisor::build_dashboard(store, Default::default(), "en");
                notifier.evaluate(&dash, &on, Lang::En).await;
            };
            check(&store).await;
            let clock = reset + Duration::minutes(past);
            notifier
                .quota_clock(&store.accounts, clock, true, false, &[], Lang::En)
                .await;
            store.accounts[0].windows[0] =
                win("five_hour", 18000, 100.0, reset + Duration::hours(5));
            check(&store).await;
            check(&store).await;
            let sent = SENT.take();
            let recovered = sent.iter().filter(|s| s.contains("recovered")).count();
            assert_eq!(recovered, expected, "{left}% {past} min: {sent:?}");
            let waiting = notifier.prev_session.lock().await["a1"].pending;
            assert_eq!(waiting, None, "nothing is left to send later");
        }
    }

    #[tokio::test]
    async fn screen_safe_mode_keeps_emails_out_of_every_notice() {
        let now = Utc::now();
        let mut low = acc(vec![win("five_hour", 18000, 8.0, now + Duration::hours(3))]);
        low.label = "alice@example.com".into();
        let mut other = acc(vec![win(
            "five_hour",
            18000,
            90.0,
            now + Duration::hours(3),
        )]);
        other.id = "a2".into();
        other.label = "bob@example.com".into();
        let accounts = [low, other];
        for mask in [false, true] {
            MASK.set(mask);
            let notifier = Notifier::new();
            let mut sent = send_all(&notifier, Lang::Ko, &NotificationSettings::default()).await;
            notifier
                .quota_clock(&accounts, now, true, true, &[10], Lang::Ko)
                .await;
            sent.extend(SENT.take());
            assert_eq!(sent.len(), 5, "{sent:?}");
            let text = sent.join("\n");
            for email in ["alice@example.com", "bob@example.com"] {
                assert_eq!(text.contains(email), !mask, "{text}");
            }
            assert!(text.contains("의 5시간 한도가 8% 남았습니다."), "{text}");
            assert!(notifier.retry_at.lock().await.contains_key("banked-24h-a1"));
        }
    }

    fn keys(a: &[ClockAlert]) -> Vec<String> {
        a.iter()
            .map(|x| x.key.rsplit(':').next().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn pending_recovery_survives_following_readings() {
        let mut recovery = Recovery::default();
        for reading in [10.0, 100.0, 90.0] {
            recovery.observe(Some(reading), None, |_| false);
        }
        assert_eq!(recovery.pending, Some(100.0));
    }

    #[tokio::test]
    async fn failed_delivery_retries_and_success_expires() {
        let notifier = Notifier::new();
        let now = Utc::now();
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let send = || async {
            if attempts.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                Err("offline".into())
            } else {
                Ok(())
            }
        };
        for seconds in [
            0,
            1,
            20,
            21,
            FAILED_RETRY_SECONDS - 1,
            FAILED_RETRY_SECONDS,
            FAILED_RETRY_SECONDS + 1,
        ] {
            notifier
                .send_if_due("reset", now + Duration::seconds(seconds), 12, send())
                .await;
        }
        assert_eq!(
            attempts.into_inner(),
            2,
            "a failed delivery waits before its retry"
        );
        notifier
            .quota_clock(&[], now + Duration::hours(13), true, true, &[], Lang::Ko)
            .await;
        assert!(notifier.retry_at.lock().await.is_empty());
    }

    #[tokio::test]
    async fn a_failed_check_keeps_expiry_and_renewal_notices() {
        let now = Utc::now();
        let mut account = acc(vec![win(
            "five_hour",
            18000,
            100.0,
            now + Duration::hours(4),
        )]);
        account.api_banked_resets = vec![crate::models::BankedResetCredit {
            id: "b".into(),
            label: "Banked Reset".into(),
            expires_at: Some(now + Duration::hours(5)),
            source: "claude_api".into(),
        }];
        account.billing.next_renewal_date = Some(
            (chrono::Local::now().date_naive() + Duration::days(2))
                .format("%Y-%m-%d")
                .to_string(),
        );
        account.last_error = Some("Claude API HTTP 401 Unauthorized".into());
        let store = crate::models::PersistedStore {
            accounts: vec![account],
            ..Default::default()
        };
        let dash = crate::advisor::build_dashboard(&store, Default::default(), "en");
        let notifier = Notifier::new();
        let empty = Recovery {
            previous: Some(0.0),
            ..Default::default()
        };
        notifier
            .prev_session
            .lock()
            .await
            .insert("a1".into(), empty);
        notifier
            .evaluate(&dash, &NotificationSettings::default(), Lang::En)
            .await;
        let sent = notifier.retry_at.lock().await;
        assert!(sent.contains_key("banked-24h-a1"));
        assert!(sent.keys().any(|k| k.starts_with("renewal-a1-")));
        assert!(!sent.contains_key("recovery-a1"), "that is a quota number");
    }

    #[tokio::test]
    async fn sent_alerts_survive_a_restart() {
        let file = std::env::temp_dir()
            .join(format!("seeagents-alerts-{}", uuid::Uuid::new_v4()))
            .join("alerts-sent.json");
        let now = Utc::now();
        let first = Notifier::persistent(file.clone());
        assert!(first.send_if_due("k", now, 12, async { Ok(()) }).await);
        let again = Notifier::persistent(file.clone());
        assert!(
            !again
                .send_if_due("k", now + Duration::minutes(1), 12, async { Ok(()) })
                .await,
            "already sent before the restart"
        );
        assert!(
            again
                .send_if_due("k", now + Duration::hours(13), 12, async { Ok(()) })
                .await
        );
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn reset_clock_keys_are_stable_when_the_reset_time_jitters() {
        let reset = DateTime::parse_from_rfc3339("2026-12-02T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = reset - Duration::minutes(10);
        let key = |r| {
            clock_alerts(
                &[acc(vec![win("five_hour", 18000, 0.0, r)])],
                now,
                true,
                true,
                Lang::En,
            )[0]
            .key
            .clone()
        };
        assert_eq!(key(reset), key(reset + Duration::seconds(2)));
        assert_eq!(key(reset), key(reset - Duration::seconds(2)));
    }

    #[test]
    fn used_up_window_counts_down_to_its_reset() {
        let now = Utc::now();
        let at = |mins: i64| {
            vec![acc(vec![win(
                "five_hour",
                18000,
                0.0,
                now + Duration::minutes(mins),
            )])]
        };
        let run = |mins| keys(&clock_alerts(&at(mins), now, true, true, Lang::Ko));
        assert_eq!(run(40), Vec::<String>::new());
        assert_eq!(run(14), vec!["15"]);
        assert_eq!(run(4), vec!["5"]);
        assert_eq!(run(1), vec!["1"]);
        assert_eq!(run(-2), vec!["0"]);
        assert_eq!(
            run(-30),
            Vec::<String>::new(),
            "a stale reading long after the reset says nothing"
        );
        assert!(
            clock_alerts(&at(14), now, false, true, Lang::Ko).is_empty(),
            "off in settings"
        );
        let back = clock_alerts(&at(-2), now, true, true, Lang::Ko);
        assert!(back[0].body.contains("다시 찼습니다"), "{:?}", back);
    }

    #[test]
    fn failed_sync_keeps_the_countdown_but_skips_unused_quota() {
        let now = Utc::now();
        let mut account = acc(vec![
            win("five_hour", 18000, 0.0, now + Duration::minutes(4)),
            win("seven_day", 604800, 60.0, now + Duration::hours(2)),
        ]);
        account.last_error = Some("offline".into());
        let alerts = clock_alerts(&[account], now, true, true, Lang::En);
        assert_eq!(keys(&alerts), vec!["5"]);
    }

    #[test]
    fn unused_quota_warns_before_it_resets() {
        let now = Utc::now();
        let weekly = |left, hours| {
            vec![acc(vec![win(
                "seven_day",
                7 * 24 * 3600,
                left,
                now + Duration::hours(hours),
            )])]
        };
        assert_eq!(
            keys(&clock_alerts(&weekly(60.0, 20), now, true, true, Lang::En)),
            vec!["24h"]
        );
        assert_eq!(
            keys(&clock_alerts(&weekly(60.0, 2), now, true, true, Lang::En)),
            vec!["3h"]
        );
        assert!(
            clock_alerts(&weekly(10.0, 2), now, true, true, Lang::En).is_empty(),
            "little left: nothing to lose"
        );
        assert!(clock_alerts(&weekly(60.0, 30), now, true, true, Lang::En).is_empty());
        assert!(
            clock_alerts(&weekly(60.0, 2), now, true, false, Lang::En).is_empty(),
            "off in settings"
        );
        let five = vec![acc(vec![win(
            "five_hour",
            18000,
            70.0,
            now + Duration::minutes(20),
        )])];
        let a = clock_alerts(&five, now, true, true, Lang::En);
        assert_eq!(keys(&a), vec!["30m"]);
        assert!(
            a[0].body.contains("70%") && a[0].body.contains("20 min"),
            "{}",
            a[0].body
        );
    }

    #[test]
    fn low_limit_key_is_stable_across_the_hour() {
        let reset = DateTime::parse_from_rfc3339("2026-12-02T15:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let now = reset - Duration::hours(1);
        let key = |r| {
            low_alerts(
                &[acc(vec![win("five_hour", 18000, 15.0, r)])],
                now,
                &[20],
                Lang::En,
            )[0]
            .key
            .clone()
        };
        assert_eq!(key(reset - Duration::seconds(1)), key(reset));
        assert_eq!(key(reset), key(reset + Duration::seconds(1)));
        assert_ne!(key(reset), key(reset + Duration::hours(1)));
    }

    #[test]
    fn low_limit_warns_once_at_the_lowest_level_reached() {
        let now = Utc::now();
        let at = |left: f64| {
            vec![acc(vec![win(
                "five_hour",
                18000,
                left,
                now + Duration::hours(3),
            )])]
        };
        let levels = [20, 10];
        assert!(low_alerts(&at(35.0), now, &levels, Lang::En).is_empty());
        assert!(low_alerts(&at(15.0), now, &[], Lang::En).is_empty(), "off");
        let a = low_alerts(&at(15.0), now, &levels, Lang::En);
        assert_eq!(keys(&a), vec!["20"]);
        // 2h in, 85% used: about 42%/h, 15% lasts ~21 minutes, before the reset.
        assert!(
            a[0].body.contains("15%") && a[0].body.contains("runs out in about"),
            "{}",
            a[0].body
        );
        assert_eq!(
            keys(&low_alerts(&at(8.0), now, &levels, Lang::En)),
            vec!["10"]
        );
        assert!(
            !low_alerts(&at(0.0), now, &levels, Lang::En).is_empty(),
            "a sudden drop to zero must warn too"
        );
        let mut model = win("opus", 7 * 86400, 12.0, now + Duration::days(2));
        model.label = "Opus Weekly".into();
        let a = low_alerts(&[acc(vec![model])], now, &levels, Lang::Ko);
        assert!(a[0].body.contains("Opus Weekly"), "{}", a[0].body);
    }
    #[test]
    fn low_limit_says_which_account_to_use_instead() {
        let now = Utc::now();
        let low = acc(vec![win("five_hour", 18000, 8.0, now + Duration::hours(3))]);
        let mut codex = acc(vec![
            win("five_hour", 18000, 90.0, now + Duration::hours(2)),
            win("seven_day", 7 * 86400, 64.0, now + Duration::days(3)),
        ]);
        codex.id = "c1".into();
        codex.provider = ProviderKind::Codex;
        codex.label = "Work".into();
        let mut thin = codex.clone();
        thin.id = "c2".into();
        thin.label = "Spare".into();
        thin.windows[1].remaining_percent = Some(30.0);
        let a = low_alerts(&[low.clone(), thin, codex], now, &[10], Lang::Ko);
        assert!(
            a[0].body
                .contains("대신 OpenAI Codex · Work 계정을 쓰세요(64% 남음)"),
            "{}",
            a[0].body
        );
        let alone = low_alerts(&[low], now, &[10], Lang::En);
        assert!(
            alone[0].body.ends_with("No other account has room left."),
            "{}",
            alone[0].body
        );
    }
}
