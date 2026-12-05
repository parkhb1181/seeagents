//! Follows the agent board: which face the tray shows and which state changes
//! deserve a notification. Pure logic; the polling loop lives in `shell.rs`.

use crate::face::Face;
use seeagents::{
    Settings,
    desktop::{BoardBrief, SessionBrief, SessionState},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How long the "done" face stays after a session finishes.
pub const DONE_FLASH: Duration = Duration::from_secs(10);
/// A board that suddenly grows (e.g. a longer history window) must not flood the desktop.
pub const MAX_NOTICES_PER_TICK: usize = 3;
/// How long a session that left the board is still remembered.
const SEEN_FOR: Duration = Duration::from_secs(30 * 86400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Needs,
    Failed,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub session: SessionBrief,
}

#[derive(Default)]
pub struct Tracker {
    /// `None` until the first board: what is already there at launch is not news.
    /// Each session's last observed state and when, kept while it is briefly off the
    /// board so its return is not announced again.
    previous: Option<HashMap<String, (SessionState, Instant)>>,
    done_until: Option<Instant>,
}

impl Tracker {
    /// Take in a new board; returns the state changes since the last one.
    pub fn update(&mut self, board: &BoardBrief, now: Instant) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let Some(previous) = &self.previous {
            for session in &board.sessions {
                let before = previous.get(&session.key()).map(|(state, _)| *state);
                let kind = match session.state {
                    SessionState::Needs if before != Some(SessionState::Needs) => {
                        Some(NoticeKind::Needs)
                    }
                    SessionState::Failed if before != Some(SessionState::Failed) => {
                        Some(NoticeKind::Failed)
                    }
                    // Only a session we watched working counts as "just finished".
                    SessionState::Done
                        if matches!(before, Some(SessionState::Running | SessionState::Needs)) =>
                    {
                        Some(NoticeKind::Done)
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    if kind == NoticeKind::Done {
                        self.done_until = Some(now + DONE_FLASH);
                    }
                    notices.push(Notice {
                        kind,
                        session: session.clone(),
                    });
                }
            }
        }
        let seen = self.previous.get_or_insert_with(HashMap::new);
        // The board shows at most 30 days of history.
        seen.retain(|_, (_, at)| now.saturating_duration_since(*at) < SEEN_FOR);
        for session in &board.sessions {
            seen.insert(session.key(), (session.state, now));
        }
        notices
    }

    /// The face of the most urgent session: needs > failed > (just finished) > running > idle.
    pub fn face(&self, board: &BoardBrief, now: Instant) -> Face {
        if board.count(SessionState::Needs) > 0 {
            Face::Needs
        } else if board.count(SessionState::Failed) > 0 {
            Face::Failed
        } else if self.done_until.is_some_and(|until| now < until) {
            Face::Done
        } else if board.count(SessionState::Running) > 0 {
            Face::Running
        } else {
            Face::Idle
        }
    }
}

/// The notices to actually show this tick: the settings and what is on screen
/// filter first, then the flood cap applies, so a notice the user turned off never
/// takes the place of one they want.
pub fn to_show(
    notices: Vec<Notice>,
    settings: &Settings,
    minute_of_day: u32,
    visible: &[String],
) -> Vec<Notice> {
    notices
        .into_iter()
        .filter(|notice| allowed(notice, settings, minute_of_day, visible))
        .take(MAX_NOTICES_PER_TICK)
        .collect()
}

/// Should this notice be shown, given the notification settings, the local time and
/// the sessions the user is looking at right now (`visible`, as `provider:id`)?
pub fn allowed(
    notice: &Notice,
    settings: &Settings,
    minute_of_day: u32,
    visible: &[String],
) -> bool {
    if settings.in_quiet_hours(minute_of_day) {
        return false;
    }
    let n = &settings.notifications;
    match notice.kind {
        NoticeKind::Needs => n.needs_input,
        NoticeKind::Failed => n.failed,
        // "Done" is only news for a session that is not on screen.
        NoticeKind::Done => n.done && !visible.contains(&notice.session.key()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionState::{Done, Failed, Needs, Running, Stopped};

    fn session(id: &str, state: SessionState) -> SessionBrief {
        SessionBrief {
            provider: "claude".into(),
            id: id.into(),
            state,
            project: Some("demo".into()),
            title: None,
        }
    }

    fn board(sessions: &[(&str, SessionState)]) -> BoardBrief {
        BoardBrief {
            sessions: sessions
                .iter()
                .map(|(id, state)| session(id, *state))
                .collect(),
        }
    }

    #[test]
    fn what_is_already_there_at_launch_is_not_announced() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        let first = board(&[("a", Needs), ("b", Failed), ("c", Done)]);
        assert!(tracker.update(&first, now).is_empty());
        assert!(
            tracker.update(&first, now).is_empty(),
            "no change, no notice"
        );
    }

    #[test]
    fn transitions_become_notices() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(
            &board(&[("a", Running), ("b", Running), ("c", Running)]),
            now,
        );
        let notices = tracker.update(
            &board(&[("a", Needs), ("b", Failed), ("c", Done), ("d", Running)]),
            now,
        );
        let kinds: Vec<_> = notices
            .iter()
            .map(|n| (n.session.id.as_str(), n.kind))
            .collect();
        assert_eq!(
            kinds,
            [
                ("a", NoticeKind::Needs),
                ("b", NoticeKind::Failed),
                ("c", NoticeKind::Done)
            ]
        );
        // A session that shows up already waiting is news too.
        let appeared = tracker.update(
            &board(&[("a", Needs), ("b", Failed), ("c", Done), ("e", Needs)]),
            now,
        );
        assert_eq!(appeared.len(), 1);
        assert_eq!(appeared[0].session.id, "e");
    }

    #[test]
    fn a_session_that_briefly_left_the_board_is_not_announced_again() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(&board(&[("a", Running), ("b", Running)]), now);
        assert_eq!(
            tracker
                .update(&board(&[("a", Needs), ("b", Failed)]), now)
                .len(),
            2
        );
        assert!(tracker.update(&board(&[]), now).is_empty());
        assert!(
            tracker
                .update(&board(&[("a", Needs), ("b", Failed)]), now)
                .is_empty(),
            "same state as before it left"
        );
    }

    #[test]
    fn a_session_first_seen_as_done_or_stopped_is_quiet() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(&board(&[]), now);
        let notices = tracker.update(&board(&[("old", Done), ("idle", Stopped)]), now);
        assert!(notices.is_empty());
        // Stopped -> done is not "just finished" either.
        assert!(
            tracker
                .update(&board(&[("old", Done), ("idle", Done)]), now)
                .is_empty()
        );
    }

    #[test]
    fn a_flood_is_capped() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(&board(&[]), now);
        let ids: Vec<String> = (0..10).map(|i| format!("s{i}")).collect();
        let many: Vec<(&str, SessionState)> = ids.iter().map(|id| (id.as_str(), Failed)).collect();
        let notices = tracker.update(&board(&many), now);
        assert_eq!(
            to_show(notices, &Settings::default(), 12 * 60, &[]).len(),
            MAX_NOTICES_PER_TICK
        );
    }

    #[test]
    fn notices_turned_off_do_not_push_out_the_ones_turned_on() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(&board(&[]), now);
        let notices = tracker.update(
            &board(&[("a", Needs), ("b", Needs), ("c", Needs), ("d", Failed)]),
            now,
        );
        let mut settings = Settings::default();
        settings.notifications.needs_input = false;
        let shown = to_show(notices, &settings, 12 * 60, &[]);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].kind, NoticeKind::Failed);
        assert_eq!(shown[0].session.id, "d");
    }

    #[test]
    fn face_follows_urgency_and_flashes_done() {
        let mut tracker = Tracker::default();
        let start = Instant::now();
        let running = board(&[("a", Running), ("b", Running)]);
        tracker.update(&running, start);
        assert_eq!(tracker.face(&running, start), Face::Running);
        assert_eq!(tracker.face(&board(&[]), start), Face::Idle);
        assert_eq!(
            tracker.face(&board(&[("x", Stopped), ("y", Done)]), start),
            Face::Idle
        );

        let one_done = board(&[("a", Done), ("b", Running)]);
        tracker.update(&one_done, start);
        assert_eq!(
            tracker.face(&one_done, start + Duration::from_secs(9)),
            Face::Done
        );
        assert_eq!(
            tracker.face(&one_done, start + Duration::from_secs(11)),
            Face::Running
        );

        let urgent = board(&[("a", Failed), ("b", Needs), ("c", Running)]);
        assert_eq!(
            tracker.face(&urgent, start),
            Face::Needs,
            "needs beats failed and the done flash"
        );
        let failed = board(&[("a", Failed), ("c", Running)]);
        assert_eq!(tracker.face(&failed, start), Face::Failed);
    }

    #[test]
    fn settings_quiet_hours_and_visibility_filter_notices() {
        let notice = |kind| Notice {
            kind,
            session: session("a", Done),
        };
        let mut settings = Settings::default();
        let noon = 12 * 60;
        assert!(allowed(&notice(NoticeKind::Needs), &settings, noon, &[]));
        assert!(allowed(&notice(NoticeKind::Failed), &settings, noon, &[]));
        assert!(
            !allowed(&notice(NoticeKind::Done), &settings, noon, &[]),
            "done is off by default"
        );

        settings.notifications.done = true;
        let on_screen = ["claude:a".to_owned()];
        assert!(allowed(&notice(NoticeKind::Done), &settings, noon, &[]));
        assert!(!allowed(
            &notice(NoticeKind::Done),
            &settings,
            noon,
            &on_screen
        ));
        assert!(allowed(
            &notice(NoticeKind::Needs),
            &settings,
            noon,
            &on_screen
        ));

        settings.notifications.needs_input = false;
        assert!(!allowed(&notice(NoticeKind::Needs), &settings, noon, &[]));

        settings.notifications.quiet_hours.enabled = true; // 22:00–08:00
        assert!(!allowed(
            &notice(NoticeKind::Failed),
            &settings,
            23 * 60,
            &[]
        ));
        assert!(!allowed(
            &notice(NoticeKind::Failed),
            &settings,
            7 * 60,
            &[]
        ));
        assert!(allowed(&notice(NoticeKind::Failed), &settings, noon, &[]));
    }
}
