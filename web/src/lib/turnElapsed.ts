// When the running turn of a session began, for the pane header's "Working · 3m" clock.
// The board's `started_at` is the session's first record, not the current turn.

/** A drifted transcript may trail the live status: a user message older than this
 * before the observed switch to running belongs to an earlier turn. */
export const TURN_SKEW_MS = 60_000;

/** Time (ms) of the latest user message: the transcript's last `user` event or a message just sent from here. */
export function lastUserAt(
  events: readonly { kind: string; timestamp: string }[],
  pending: readonly { at: number }[] = [],
): number | null {
  let latest = NaN;
  for (let i = events.length - 1; i >= 0; i--) {
    if (events[i].kind !== 'user') continue;
    latest = Date.parse(events[i].timestamp);
    break;
  }
  for (const p of pending) if (Number.isFinite(p.at) && !(p.at <= latest)) latest = p.at;
  return Number.isFinite(latest) ? latest : null;
}

/**
 * The current turn's start (ms), or null when it is unknown (the header then hides the
 * clock rather than show the session's age).
 * `runningSince`: when this client saw the session switch to running (null if it was
 * already running when first seen).
 */
export function turnStartedAt({ userAt, runningSince, sessionStart, now }: {
  userAt: number | null;
  runningSince: number | null;
  sessionStart?: string | null;
  now: number;
}): number | null {
  const started = sessionStart ? Date.parse(sessionStart) : NaN;
  let at: number | null = userAt;
  if (runningSince !== null && (at === null || at < runningSince - TURN_SKEW_MS)) at = runningSince;
  if (at === null) return null;
  // Never before the session itself, never in the future.
  if (Number.isFinite(started) && at < started) at = started;
  return Math.min(at, now);
}
