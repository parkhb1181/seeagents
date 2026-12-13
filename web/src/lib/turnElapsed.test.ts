import { describe, expect, it } from 'vitest';
import { lastUserAt, turnStartedAt, TURN_SKEW_MS } from './turnElapsed';

const ev = (kind: string, timestamp: string) => ({ kind, timestamp });
const T = Date.parse('2026-12-11T10:00:00Z');
const iso = (ms: number) => new Date(ms).toISOString();

describe('running turn clock', () => {
  it('takes the last user message, or a newer message sent from here', () => {
    const events = [ev('user', iso(T - 3600_000)), ev('assistant', iso(T - 3500_000)), ev('user', iso(T - 120_000)), ev('assistant', iso(T - 60_000))];
    expect(lastUserAt(events)).toBe(T - 120_000);
    expect(lastUserAt(events, [{ at: T - 5_000 }])).toBe(T - 5_000);
    expect(lastUserAt(events, [{ at: T - 9_000_000 }])).toBe(T - 120_000);
    expect(lastUserAt([ev('assistant', iso(T))])).toBeNull();
    expect(lastUserAt([], [{ at: T }])).toBe(T);
  });

  it('times the current turn, not the session (19 hours old, turn started 3 minutes ago)', () => {
    const sessionStart = iso(T - 19 * 3600_000);
    const now = T;
    expect(turnStartedAt({ userAt: T - 180_000, runningSince: null, sessionStart, now })).toBe(T - 180_000);
  });

  it('prefers the observed switch to running when the transcript only has an older turn', () => {
    const now = T;
    expect(turnStartedAt({ userAt: T - 3600_000, runningSince: T - 30_000, now })).toBe(T - 30_000);
    // Within the skew the user message is the more precise start.
    expect(turnStartedAt({ userAt: T - 40_000, runningSince: T - 40_000 + TURN_SKEW_MS / 2, now })).toBe(T - 40_000);
    expect(turnStartedAt({ userAt: null, runningSince: T - 10_000, now })).toBe(T - 10_000);
  });

  it('hides the clock rather than fall back to the session age', () => {
    expect(turnStartedAt({ userAt: null, runningSince: null, sessionStart: iso(T - 19 * 3600_000), now: T })).toBeNull();
  });

  it('never starts before the session or in the future', () => {
    expect(turnStartedAt({ userAt: T - 1000, runningSince: null, sessionStart: iso(T - 500), now: T })).toBe(T - 500);
    expect(turnStartedAt({ userAt: T + 5000, runningSince: null, now: T })).toBe(T);
  });
});
