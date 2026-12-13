import { describe, expect, it } from 'vitest';
import { isCreditWindow, percentLeft, headlineWindow, windowLabel } from './quota';
import type { QuotaWindow } from '../types';

const win = (id: string, label: string, remaining: number | null, resets_at: string | null = null): QuotaWindow => ({
  id, label, remaining_percent: remaining, used_percent: remaining == null ? null : 100 - remaining,
  window_seconds: null, resets_at, extra_note: null,
});

const ko = { five: '5시간', week: '주간', credits: '추가 사용량' };

describe('percentLeft', () => {
  it('clamps to 0–100 and keeps missing readings missing', () => {
    expect(percentLeft(win('a', 'x', 42.4))).toBe(42.4);
    expect(percentLeft(win('a', 'x', 130))).toBe(100);
    expect(percentLeft(win('a', 'x', -3))).toBe(0);
    expect(percentLeft(win('a', 'x', null))).toBeNull();
    expect(percentLeft(win('a', 'x', Number.NaN))).toBeNull();
    expect(percentLeft(null)).toBeNull();
  });
});

describe('headlineWindow', () => {
  it('picks the plan-wide limit with the least left, ignoring tighter model limits', () => {
    const five = win('five_hour', 'Session (5h)', 58);
    const week = win('seven_day', 'Weekly (7d)', 42);
    const fable = win('claude-limit-0', 'Fable Weekly', 33);
    expect(headlineWindow([five, week, fable])).toBe(week);
    expect(headlineWindow([win('five_hour', 'Session (5h)', 10), week, fable])?.id).toBe('five_hour');
  });

  it('falls back to the best model pool when no plan-wide limit has a reading', () => {
    const gemini = win('agy-0-0-gemini-5h', 'Gemini Session (5h)', 70);
    const other = win('agy-0-1-3p-weekly', 'Claude/GPT Weekly (7d)', 25);
    expect(headlineWindow([gemini, other])).toBe(gemini);
    expect(headlineWindow([win('seven_day', 'Weekly (7d)', null), gemini])).toBe(gemini);
  });

  it('skips credit balances and windows without a reading', () => {
    const week = win('codex-primary', 'Weekly', 54);
    const credits = win('claude-extra-usage', 'Extra Usage ($3.00 left)', 2);
    const unknown = win('codex-add-0-p', 'Codex Spark Session', null);
    expect(headlineWindow([credits, unknown, week])).toBe(week);
    expect(headlineWindow([credits, unknown])).toBeNull();
    expect(headlineWindow([])).toBeNull();
  });

  it('breaks ties toward the limit that resets later', () => {
    const soon = win('a', 'Session (5h)', 20, '2026-12-06T15:00:00Z');
    const later = win('b', 'Weekly', 20, '2026-12-09T06:00:00Z');
    expect(headlineWindow([soon, later])).toBe(later);
    expect(headlineWindow([later, soon])).toBe(later);
  });
});

describe('windowLabel', () => {
  it.each([
    ['five_hour', 'Session (5h)', '5시간'],
    ['seven_day', 'Weekly (7d)', '주간'],
    ['seven_day_opus', 'Opus Weekly', '주간 · Opus'],
    ['claude-limit-0', 'Fable Weekly', '주간 · Fable'],
    ['codex-primary', 'Session (5h)', '5시간'],
    ['codex-secondary', 'Weekly (7d)', '주간'],
    ['codex-primary', 'Weekly', '주간'],
    ['codex-add-0-p', 'Codex Spark Session', '5시간 · Codex Spark'],
    ['codex-add-0-s', 'Codex Spark Weekly', '주간 · Codex Spark'],
    ['agy-0-0-gemini-5h', 'Gemini Session (5h)', '5시간 · Gemini'],
    ['agy-0-1-3p-weekly', 'Claude/GPT Weekly (7d)', '주간 · Claude/GPT'],
    ['claude-extra-usage', 'Extra Usage ($12.40 left)', '추가 사용량'],
    ['agy-m-0', 'gemini-3-pro', 'gemini-3-pro'],
  ])('%s "%s" → %s', (id, label, want) => {
    expect(windowLabel({ id, label }, ko)).toBe(want);
  });

  it('leaves no English window words in a translated label', () => {
    for (const label of ['Session (5h)', 'Weekly (7d)', 'Opus Weekly', 'Codex Spark Session', 'Gemini Weekly (7d)']) {
      expect(windowLabel({ id: 'x', label }, ko)).not.toMatch(/weekly|session/i);
    }
  });

  it('recognises credit windows by id or label', () => {
    expect(isCreditWindow({ id: 'claude-extra-usage', label: '' })).toBe(true);
    expect(isCreditWindow({ id: 'x', label: 'Extra Usage ($1 left)' })).toBe(true);
    expect(isCreditWindow({ id: 'seven_day', label: 'Weekly (7d)' })).toBe(false);
  });
});
