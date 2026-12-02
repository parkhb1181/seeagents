//! Sentences of the quota advisor (reasons, headlines, tips, timeline titles) in
//! Korean, English, Japanese and Simplified Chinese.
//!
//! This is the one place where the server still writes prose: the advisor predates
//! the "codes + params" rule (docs/DESIGN.md §4). Every template lists its texts in
//! the order ko, en, ja, zh-CN; an unknown language gets English.

use crate::i18n::Lang;

/// Message catalogue bound to one language.
#[derive(Debug, Clone, Copy)]
pub struct Text(pub Lang);

fn n0(value: f64) -> String {
    format!("{value:.0}")
}

fn n1(value: f64) -> String {
    format!("{value:.1}")
}

fn banked_unit(count: usize) -> &'static str {
    if count == 1 {
        "Banked Reset"
    } else {
        "Banked Resets"
    }
}

impl Text {
    pub fn new(lang: &str) -> Self {
        Self(Lang::parse(lang))
    }

    fn t(self, texts: [&'static str; 4], args: &[&dyn std::fmt::Display]) -> String {
        self.0.fill(texts, args)
    }

    pub fn disabled(self) -> String {
        self.t(["비활성화됨", "Disabled", "無効", "已停用"], &[])
    }

    pub fn remaining(self, tier: &str, tokens: &str, value: f64, daily: f64) -> String {
        self.t(
            [
                "{0} · 예상 잔여 ~{1} tok (주간 가치 ≈ ${2}, 일 ${3} 소진 권장)",
                "{0} · ~{1} tok left (≈ ${2}/wk, burn ${3}/d)",
                "{0} · 残り約 {1} tok(週あたり ≈ ${2}、1日 ${3} の消化を推奨)",
                "{0} · 预计剩余约 {1} tok(每周价值 ≈ ${2},建议每日消耗 ${3})",
            ],
            &[&tier, &tokens, &n0(value), &n0(daily)],
        )
    }

    pub fn banked_expiring_soon(
        self,
        count: usize,
        hours: f64,
        tokens: &str,
        value: f64,
    ) -> String {
        self.t(
            [
                "리셋권(Banked Reset) {0}개 · 가장 빠른 만료까지 약 {1}시간 (약 {2}토큰 · ≈ ${3})",
                if count == 1 {
                    "{0} Banked Reset expires in about {1}h (~{2} tok · ≈ ${3} at risk)"
                } else {
                    "{0} Banked Resets · next expiry in about {1}h (~{2} tok · ≈ ${3} at risk)"
                },
                "Banked Reset {0}個。次の有効期限まで約{1}時間（約{2}トークン、約${3}相当）",
                "有 {0} 个 Banked Reset，最近的一个约 {1} 小时后到期（约 {2} 个词元，价值约 ${3}）",
            ],
            &[&count, &n0(hours), &tokens, &n0(value)],
        )
    }

    pub fn banked_expiring_soon_action(self, tier: &str, hours: f64) -> (String, String) {
        let hours = n0(hours);
        (
            self.t(
                [
                    "{0} — 만료 임박 리셋권({1}시간 뒤) 먼저 소진하세요",
                    "{0} — Banked Reset expires in {1}h, burn now",
                    "{0} — Banked Reset があと{1}時間で失効、今すぐ消化を",
                    "{0} — Banked Reset 将在 {1} 小时后到期,请立即使用",
                ],
                &[&tier, &hours],
            ),
            self.t(
                [
                    "현재 한도를 먼저 사용하고 약 {0}시간 안에 리셋권을 사용하세요.",
                    "Exhaust your current quota first, then trigger your Banked Reset before it evaporates in ~{0}h.",
                    "現在の枠を使い切ってから、失効(約{0}時間後)の前に Banked Reset を発動してください。",
                    "请先用完当前额度,再在到期(约 {0} 小时后)之前触发 Banked Reset,以免浪费。",
                ],
                &[&hours],
            ),
        )
    }

    pub fn banked_expiring_week(self, count: usize, days: f64, tokens: &str, value: f64) -> String {
        let word = if count == 1 { "reset" } else { "resets" };
        self.t(
            [
                "7일 내 만료 리셋권 {0}개 (최단 D-{1} · 증발 위험 ~{2} tok / ≈ ${3})",
                "{0} {4} expiring <7d (soonest D-{1} · ~{2} tok / ≈ ${3} at risk)",
                "7日以内に失効する Banked Reset {0}個(最短 D-{1} · 失効リスク 約 {2} tok / ≈ ${3})",
                "7 天内到期的 Banked Reset {0} 个(最早 D-{1} · 可能损失约 {2} tok / ≈ ${3})",
            ],
            &[&count, &n0(days), &tokens, &n0(value), &word],
        )
    }

    pub fn banked_expiring_week_action(
        self,
        tier: &str,
        count: usize,
        days: f64,
        total_tokens: &str,
        remaining_tokens: &str,
        value: f64,
    ) -> (String, String) {
        let word = banked_unit(count);
        (
            self.t(
                [
                    "{0} — 리셋권 {1}개 만료 D-{2} (~{3} tok)",
                    "{0} — {1} {4} expiring D-{2} (~{3} tok)",
                    "{0} — Banked Reset {1}個が D-{2} で失効(約 {3} tok)",
                    "{0} — {1} 个 Banked Reset 将于 D-{2} 到期(约 {3} tok)",
                ],
                &[&tier, &count, &n0(days), &total_tokens, &word],
            ),
            self.t(
                [
                    "남은 약 {0}토큰을 먼저 사용한 뒤, 약 ${1} 상당의 리셋권을 만료 전에 사용하세요.",
                    "Cook your remaining ~{0} tok first so you can trigger Banked Resets before ≈ ${1} in value evaporates.",
                    "残り約 {0} tok を先に消化してから Banked Reset を発動すると、≈ ${1} 分の失効を防げます。",
                    "请先用完剩余约 {0} tok,再触发 Banked Reset,以免约 ${1} 的价值作废。",
                ],
                &[&remaining_tokens, &n0(value)],
            ),
        )
    }

    pub fn banked_with_days(self, count: usize, tokens: &str, days: f64) -> String {
        self.t(
            [
                "리셋권 {0}개 (+~{1} tok · 최단 만료 {2}일)",
                "{0} {3} (+~{1} tok · soonest {2}d)",
                "Banked Reset {0}個(+約 {1} tok · 最短で{2}日後に失効)",
                "{0} 个 Banked Reset(+约 {1} tok · 最早 {2} 天后到期)",
            ],
            &[&count, &tokens, &n0(days), &banked_unit(count)],
        )
    }

    pub fn banked(self, count: usize, tokens: &str) -> String {
        self.t(
            [
                "리셋권 {0}개 (+~{1} tok)",
                "{0} {2} (+~{1} tok)",
                "Banked Reset {0}個(+約 {1} tok)",
                "{0} 个 Banked Reset(+约 {1} tok)",
            ],
            &[&count, &tokens, &banked_unit(count)],
        )
    }

    pub fn weekly_reset_hours(self, hours: f64, remaining: &str) -> String {
        self.t(
            [
                "주간 리셋 {0}시간 남음 · {1} 증발 예정",
                "Weekly reset in {0}h · {1} expiring",
                "週次リセットまで{0}時間 · {1} が失効予定",
                "距每周重置还有 {0} 小时 · {1} 即将作废",
            ],
            &[&n1(hours), &remaining],
        )
    }

    pub fn weekly_reset_hours_action(
        self,
        tier: &str,
        remaining: &str,
        hours: f64,
    ) -> (String, String) {
        (
            self.t(
                [
                    "{0} — 잔여 {1}가 {2}시간 뒤 초기화됩니다",
                    "{0} — {1} resets in {2}h",
                    "{0} — 残り {1} が{2}時間後にリセットされます",
                    "{0} — 剩余 {1} 将在 {2} 小时后重置",
                ],
                &[&tier, &remaining, &n0(hours)],
            ),
            self.t(
                [
                    "초기화 전 남은 주간 용량을 최우선으로 소진하세요.",
                    "Use your remaining weekly quota before it resets.",
                    "リセット前に、残りの週次枠を最優先で消化してください。",
                    "请在重置前优先用完剩余的每周额度。",
                ],
                &[],
            ),
        )
    }

    pub fn weekly_reset_days(self, days: f64, remaining: &str) -> String {
        self.t(
            [
                "주간 리셋 {0}일 남음 · {1}",
                "Weekly reset in {0}d · {1}",
                "週次リセットまで{0}日 · {1}",
                "距每周重置还有 {0} 天 · {1}",
            ],
            &[&n1(days), &remaining],
        )
    }

    pub fn weekly_reset_soon(self, days: f64, remaining: &str) -> String {
        self.t(
            [
                "주간 리셋 {0}일 남음 · {1} 증발 임박",
                "Weekly reset in {0}d · {1} expiring soon",
                "週次リセットまで{0}日 · {1} がまもなく失効",
                "距每周重置还有 {0} 天 · {1} 即将作废",
            ],
            &[&n1(days), &remaining],
        )
    }

    pub fn weekly_reset_soon_action(
        self,
        tier: &str,
        remaining: &str,
        days: f64,
    ) -> (String, String) {
        (
            self.t(
                [
                    "{0} — 잔여 {1}가 {2}일 뒤 초기화됩니다",
                    "{0} — {1} resets in {2}d",
                    "{0} — 残り {1} が{2}日後にリセットされます",
                    "{0} — 剩余 {1} 将在 {2} 天后重置",
                ],
                &[&tier, &remaining, &n1(days)],
            ),
            self.t(
                [
                    "곧 주간 한도가 리셋되므로 다른 여유 계정보다 먼저 소진하세요.",
                    "Your weekly quota resets soon — burn this before fresher accounts.",
                    "まもなく週次枠がリセットされます。余裕のある他のアカウントより先に使い切ってください。",
                    "每周额度即将重置，请先于其他宽裕账户用完。",
                ],
                &[],
            ),
        )
    }

    pub fn session_window(self, hours: f64, percent: f64) -> String {
        self.t(
            [
                "5시간 한도 {1}% 남음 · 초기화까지 {0}시간",
                "5-hour quota {1}% remaining · resets in {0}h",
                "5時間枠の残り {1}% · リセットまで{0}時間",
                "5 小时额度剩余 {1}%，{0} 小时后重置",
            ],
            &[&n1(hours), &n0(percent)],
        )
    }

    pub fn session_window_action(self, percent: f64) -> (String, String) {
        (
            self.t(
                [
                    "5시간 한도 {0}% 남음 · 이 계정부터 사용하세요",
                    "Use this account's remaining 5-hour quota ({0}%) first",
                    "5時間枠の残り {0}% を先に利用",
                    "优先使用当前 5 小时额度（剩余 {0}%）",
                ],
                &[&n0(percent)],
            ),
            self.t(
                [
                    "5시간 한도가 초기화되기 전에 남은 양을 사용한 뒤 계정을 전환하세요.",
                    "Use the remaining 5-hour quota before it resets, then switch accounts.",
                    "5時間枠がリセットされる前に残りを使ってから、次のアカウントに切り替えてください。",
                    "请在 5 小时额度重置前用完剩余额度，再切换账号。",
                ],
                &[],
            ),
        )
    }

    pub fn session_active(self, percent: f64) -> String {
        self.t(
            [
                "5시간 한도 {0}% 남음",
                "5-hour quota · {0}% remaining",
                "5時間枠の残り {0}%",
                "5 小时额度剩余 {0}%",
            ],
            &[&n0(percent)],
        )
    }

    pub fn renewal_burn(self, days: i64) -> String {
        self.t(
            [
                "재결제 D-{0} · 결제 전 잔여 회수 구간",
                "Renewal D-{0} · pre-billing burn window",
                "更新 D-{0} · 課金前に残りを使い切る期間",
                "续费 D-{0} · 扣费前的消耗窗口",
            ],
            &[&days],
        )
    }

    pub fn renewal_burn_action(self, days: i64) -> (String, String) {
        (
            self.t(
                [
                    "재결제 D-{0} — 결제 전 잔여 토큰 소진 추천",
                    "Renewal D-{0} — burn remaining quota before billing",
                    "更新 D-{0} — 課金前に残りの枠を消化しましょう",
                    "续费 D-{0} — 建议在扣费前用完剩余额度",
                ],
                &[&days],
            ),
            self.t(
                [
                    "곧 다음 달 결제가 진행됩니다. 남은 한도를 소진하거나 해지를 검토하세요.",
                    "Next billing cycle is around the corner. Use remaining tokens or review whether to renew.",
                    "まもなく次回の課金が行われます。残りの枠を使い切るか、更新を見直してください。",
                    "下一个计费周期即将开始。请用完剩余额度,或考虑是否续费。",
                ],
                &[],
            ),
        )
    }

    pub fn renewal_soon(self, days: i64) -> String {
        self.t(
            [
                "재결제 D-{0} 다가옴",
                "Renewal D-{0} approaching",
                "更新 D-{0} が近づいています",
                "续费 D-{0} 临近",
            ],
            &[&days],
        )
    }

    /// `window_hours` is 24 or 48.
    pub fn codex_odds(self, window_hours: u32, percent: impl std::fmt::Display) -> String {
        self.t(
            [
                "codex-reset.com {0}h 리셋 확률 {1}%",
                "codex-reset.com {0}h reset odds {1}%",
                "codex-reset.com {0}時間以内のリセット確率 {1}%",
                "codex-reset.com {0} 小时内重置概率 {1}%",
            ],
            &[&window_hours, &percent],
        )
    }

    pub fn codex_odds_action(self, percent: impl std::fmt::Display) -> (String, String) {
        (
            self.t(
                [
                    "글로벌 리셋 확률 {0}% — Codex 선소진 유리",
                    "Global reset odds {0}% — cook Codex first",
                    "グローバルリセット確率 {0}% — Codex を先に消化",
                    "全局重置概率 {0}% — 建议先用 Codex",
                ],
                &[&percent],
            ),
            self.t(
                [
                    "무료 리셋 가능성이 높으므로 현재 남은 Codex 용량을 먼저 소진하세요.",
                    "High probability of a free global reset soon — burn your current Codex quota aggressively.",
                    "まもなく無料のグローバルリセットが行われる可能性が高いため、残りの Codex 枠を先に消化してください。",
                    "很可能即将免费全局重置,请先用完当前的 Codex 额度。",
                ],
                &[],
            ),
        )
    }

    pub fn event(self, title: &str) -> String {
        self.t(
            ["이벤트: {0}", "Event: {0}", "イベント: {0}", "活动: {0}"],
            &[&title],
        )
    }

    pub fn promo(self, title: &str) -> String {
        self.t(
            [
                "프로모션: {0}",
                "Active promo: {0}",
                "プロモーション: {0}",
                "促销: {0}",
            ],
            &[&title],
        )
    }

    pub fn quota_unknown(self) -> String {
        self.t(
            [
                "모델 한도 잔량 미확인",
                "Model quota remaining is unknown",
                "モデルの残り枠は不明です",
                "模型剩余额度未知",
            ],
            &[],
        )
    }

    pub fn exhausted(self) -> String {
        self.t(
            [
                "현재 한도 소진됨 (리셋 대기)",
                "Quota exhausted (waiting for reset)",
                "現在の枠を使い切りました(リセット待ち)",
                "当前额度已用完(等待重置)",
            ],
            &[],
        )
    }

    pub fn exhausted_banked_ready(self, count: usize) -> String {
        self.t(
            [
                "한도 소진 → 리셋권 {0}개 즉시 발동 가능",
                "Quota empty — {0} {1} ready to use",
                "枠を使い切りました → Banked Reset {0}個をすぐに発動できます",
                "额度已用完 → 可立即触发 {0} 个 Banked Reset",
            ],
            &[&count, &banked_unit(count)],
        )
    }

    pub fn banked_ready_action(self, tier: &str, count: usize, provider: &str) -> (String, String) {
        (
            self.t(
                [
                    "{0} — 리셋권 {1}개 즉시 발동 가능",
                    "{0} — {1} {2} ready to use",
                    "{0} — Banked Reset {1}個をすぐに発動できます",
                    "{0} — 可立即触发 {1} 个 Banked Reset",
                ],
                &[&tier, &count, &banked_unit(count)],
            ),
            self.t(
                [
                    "{0} 설정에서 리셋권을 사용하면 주간 한도가 초기화됩니다.",
                    "Trigger a Banked Reset in {0} settings to restore full weekly quota immediately.",
                    "{0} の設定で Banked Reset を発動すると、週次枠がすぐに回復します。",
                    "在 {0} 设置中触发 Banked Reset,即可立即恢复每周额度。",
                ],
                &[&provider],
            ),
        )
    }

    pub fn waiting_action(self) -> (String, String) {
        (
            self.t(
                [
                    "리셋 대기 중",
                    "Waiting for quota reset",
                    "リセット待ち",
                    "等待额度重置",
                ],
                &[],
            ),
            self.t(
                [
                    "다음 리셋까지 다른 계정을 먼저 사용하세요.",
                    "Switch to another account until the next reset window.",
                    "次のリセットまで、別のアカウントを使ってください。",
                    "在下次重置前,请先使用其他账号。",
                ],
                &[],
            ),
        )
    }

    pub fn remaining_action(
        self,
        tier: &str,
        tokens: &str,
        value: f64,
        app: &str,
    ) -> (String, String) {
        (
            self.t(
                [
                    "{0} — 예상 잔여 ~{1} tok (주간 가치 ≈ ${2})",
                    "{0} — ~{1} tok remaining (≈ ${2}/wk)",
                    "{0} — 残り約 {1} tok(週あたり ≈ ${2})",
                    "{0} — 预计剩余约 {1} tok(每周价值 ≈ ${2})",
                ],
                &[&tier, &tokens, &n0(value)],
            ),
            self.t(
                [
                    "{0}에서 우선 사용하면 유료 쿼터 가치 손실을 가장 줄일 수 있습니다.",
                    "Cook this first in {0} to maximize paid quota value.",
                    "{0} で先に使うと、有料枠の価値を最も無駄なく使えます。",
                    "优先在 {0} 中使用,可最大限度利用付费额度。",
                ],
                &[&app],
            ),
        )
    }

    pub fn fresh_action(self, tier: &str, app: &str) -> (String, String) {
        (
            self.t(
                [
                    "{0} — 여유 한도 사용 가능",
                    "{0} — fresh quota available",
                    "{0} — 枠に余裕があります",
                    "{0} — 额度充足",
                ],
                &[&tier],
            ),
            self.t(
                [
                    "{0}에서 바로 작업을 시작하세요.",
                    "Ready to cook in {0}.",
                    "{0} ですぐに作業を始められます。",
                    "可以直接在 {0} 中开始工作。",
                ],
                &[&app],
            ),
        )
    }

    pub fn expires(self, label: &str) -> String {
        self.t(
            ["{0} 만료", "{0} expires", "{0} の期限切れ", "{0} 到期"],
            &[&label],
        )
    }

    pub fn tokens_left(self, tokens: &str) -> String {
        self.t(
            [
                "~{0} tok 남음",
                "~{0} tok left",
                "残り約 {0} tok",
                "剩余约 {0} tok",
            ],
            &[&tokens],
        )
    }

    pub fn percent_left(self, percent: f64) -> String {
        self.t(
            ["{0}% 남음", "{0}% left", "残り {0}%", "剩余 {0}%"],
            &[&n0(percent)],
        )
    }

    pub fn weekly_quota_reset(self) -> String {
        self.t(
            [
                "주간 한도 초기화",
                "Weekly quota reset",
                "週次枠のリセット",
                "每周额度重置",
            ],
            &[],
        )
    }

    pub fn subscription_renewal(self) -> String {
        self.t(
            [
                "구독 재결제",
                "Subscription renewal",
                "サブスクリプションの更新",
                "订阅续费",
            ],
            &[],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_texts(lang: &str) -> Vec<String> {
        let t = Text::new(lang);
        let pair = |(a, b): (String, String)| vec![a, b];
        let mut out = vec![
            t.disabled(),
            t.remaining("Max · $100", "120M", 23.0, 4.0),
            t.banked_expiring_soon(2, 5.0, "1.2B", 23.0),
            t.banked_expiring_week(1, 3.0, "1.2B", 23.0),
            t.banked_with_days(2, "1.2B", 9.0),
            t.banked(2, "1.2B"),
            t.weekly_reset_hours(5.5, "~120M tok"),
            t.weekly_reset_days(2.5, "~120M tok"),
            t.session_window(1.5, 40.0),
            t.session_active(40.0),
            t.renewal_burn(2),
            t.renewal_soon(6),
            t.codex_odds(24, 45),
            t.event("Double quota week"),
            t.promo("Double quota week"),
            t.exhausted(),
            t.exhausted_banked_ready(2),
            t.expires("Banked Reset #1"),
            t.tokens_left("120M"),
            t.percent_left(42.0),
            t.weekly_quota_reset(),
            t.subscription_renewal(),
        ];
        out.extend(pair(t.banked_expiring_soon_action("Max", 5.0)));
        out.extend(pair(
            t.banked_expiring_week_action("Max", 2, 3.0, "1.2B", "120M", 23.0),
        ));
        out.extend(pair(t.weekly_reset_hours_action("Max", "~120M tok", 5.0)));
        out.extend(pair(t.session_window_action(40.0)));
        out.extend(pair(t.renewal_burn_action(2)));
        out.extend(pair(t.codex_odds_action(45)));
        out.extend(pair(t.banked_ready_action("Max", 2, "Claude")));
        out.extend(pair(t.waiting_action()));
        out.extend(pair(t.remaining_action(
            "Max",
            "120M",
            23.0,
            "Claude Code / Web",
        )));
        out.extend(pair(t.fresh_action("Max", "Claude Code / Web")));
        out
    }

    #[test]
    fn every_language_has_every_text_with_all_placeholders_filled() {
        let english = all_texts("en");
        for lang in ["ko", "ja", "zh-CN"] {
            let texts = all_texts(lang);
            assert_eq!(texts.len(), english.len());
            for (text, en) in texts.iter().zip(&english) {
                assert!(!text.trim().is_empty());
                assert!(
                    !text.contains('{') && !text.contains('}'),
                    "unfilled placeholder: {text}"
                );
                assert_ne!(text, en, "{lang} text is still English: {en}");
            }
        }
        for en in &english {
            assert!(!en.contains('{'), "unfilled placeholder: {en}");
            assert!(
                en.is_ascii() || en.contains(['—', '≈', '·', '→']),
                "non-English text in en: {en}"
            );
        }
    }

    #[test]
    fn expiring_banked_resets_identify_the_next_expiry() {
        let t = Text::new("en");
        assert!(
            t.banked_expiring_soon(1, 4.0, "2M", 1.0)
                .starts_with("1 Banked Reset expires")
        );
        assert!(
            t.banked_expiring_soon(2, 4.0, "2M", 1.0)
                .starts_with("2 Banked Resets · next expiry")
        );
    }

    #[test]
    fn unknown_language_falls_back_to_english() {
        assert_eq!(all_texts("fr"), all_texts("en"));
        assert_eq!(all_texts(""), all_texts("en"));
        assert_eq!(all_texts("zh"), all_texts("zh-CN"));
        assert_eq!(Text::new("ja").weekly_quota_reset(), "週次枠のリセット");
        assert_eq!(
            Text::new("en").banked_expiring_week(1, 3.0, "1B", 9.0),
            "1 reset expiring <7d (soonest D-3 · ~1B tok / ≈ $9 at risk)"
        );
        assert_eq!(
            Text::new("en").banked_expiring_week(2, 3.0, "1B", 9.0),
            "2 resets expiring <7d (soonest D-3 · ~1B tok / ≈ $9 at risk)"
        );
    }
}
