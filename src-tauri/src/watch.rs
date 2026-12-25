//! Tracks agent-board state changes for desktop notifications.

use chrono::{DateTime, Utc};
use seeagents::{
    Settings,
    desktop::{BoardBrief, SessionBrief, SessionState},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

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

/// A session's last observed state, its newest finished turn then, and when that was.
type Seen = (SessionState, Option<DateTime<Utc>>, Instant);

#[derive(Default)]
pub struct Tracker {
    /// `None` until the first board: what is already there at launch is not news.
    /// How each session was seen last, kept while it is briefly off the
    /// board so its return is not announced again.
    previous: Option<HashMap<String, Seen>>,
    /// When the last board was built.
    looked_at: Option<DateTime<Utc>>,
}

impl Tracker {
    /// Take in a new board; returns the state changes since the last one.
    pub fn update(&mut self, board: &BoardBrief, now: Instant) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let Some(previous) = &self.previous {
            for session in &board.sessions {
                let seen = previous.get(&session.key());
                let before = seen.map(|(state, ..)| *state);
                // A turn that began and ended since the last board was never seen working.
                let ended = session.ended_since(seen.map_or(self.looked_at, |(_, turn, _)| *turn));
                let kind = match session.state {
                    SessionState::Needs if before != Some(SessionState::Needs) => {
                        Some(NoticeKind::Needs)
                    }
                    SessionState::Failed if before != Some(SessionState::Failed) || ended => {
                        Some(NoticeKind::Failed)
                    }
                    // Only a session we watched working, or that worked since the last
                    // board, counts as "just finished".
                    SessionState::Done
                        if ended
                            || matches!(
                                before,
                                Some(SessionState::Running | SessionState::Needs)
                            ) =>
                    {
                        Some(NoticeKind::Done)
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    notices.push(Notice {
                        kind,
                        session: session.clone(),
                    });
                }
            }
        }
        let seen = self.previous.get_or_insert_with(HashMap::new);
        // The board shows at most 30 days of history.
        seen.retain(|_, (_, _, at)| now.saturating_duration_since(*at) < SEEN_FOR);
        for session in &board.sessions {
            let before = seen.get(&session.key()).and_then(|(_, turn, _)| *turn);
            // Without a finished turn yet, any that starts from here on is news.
            let turn = session.turn_at.or(before).or(board.generated_at);
            seen.insert(session.key(), (session.state, turn, now));
        }
        self.looked_at = board.generated_at;
        notices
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
            turn_at: None,
            folder: String::new(),
            updated_at: None,
        }
    }

    fn board(sessions: &[(&str, SessionState)]) -> BoardBrief {
        BoardBrief {
            generated_at: None,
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
    fn a_turn_that_came_and_went_between_two_looks_is_announced_once() {
        let at = |second: i64| chrono::DateTime::from_timestamp(second, 0);
        let look = |time: i64, sessions: &[(&str, SessionState, i64)]| BoardBrief {
            generated_at: at(time),
            sessions: sessions
                .iter()
                .map(|(id, state, turn)| SessionBrief {
                    turn_at: at(*turn),
                    ..session(id, *state)
                })
                .collect(),
        };
        let mut tracker = Tracker::default();
        let now = Instant::now();
        let mut first = look(10, &[("a", Done, 1), ("b", Failed, 1), ("c", Stopped, 1)]);
        // An interrupted turn has no finished one to name.
        first.sessions[2].turn_at = None;
        assert!(tracker.update(&first, now).is_empty());
        let next = look(
            20,
            &[
                ("a", Done, 13),
                ("b", Failed, 13),
                ("c", Done, 13),
                ("new", Done, 13),
                ("old", Done, 5),
                ("halted", Stopped, 13),
            ],
        );
        let notices = tracker.update(&next, now);
        let told: Vec<_> = notices
            .iter()
            .map(|n| (n.session.id.as_str(), n.kind))
            .collect();
        assert_eq!(
            told,
            [
                ("a", NoticeKind::Done),
                ("b", NoticeKind::Failed),
                ("c", NoticeKind::Done),
                ("new", NoticeKind::Done),
            ]
        );
        assert!(tracker.update(&next, now).is_empty(), "the same board");
        let later = look(30, &[("a", Done, 13), ("b", Failed, 13)]);
        assert!(tracker.update(&later, now).is_empty());
    }

    #[test]
    fn a_stopped_turn_is_not_announced_as_finished() {
        let mut tracker = Tracker::default();
        let now = Instant::now();
        tracker.update(&board(&[("a", Running), ("b", Running)]), now);
        let notices = tracker.update(&board(&[("a", Stopped), ("b", Failed)]), now);
        let kinds: Vec<_> = notices
            .iter()
            .map(|n| (n.session.id.as_str(), n.kind))
            .collect();
        assert_eq!(kinds, [("b", NoticeKind::Failed)]);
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
