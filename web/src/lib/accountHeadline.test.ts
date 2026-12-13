import { describe, expect, it } from 'vitest';
import { accountHeadline, poolKey, quotaPools } from './quota';
import { pickWindows } from './format';
import type { QuotaWindow } from '../types';

const win = (id: string, label: string, remaining: number | null, window_seconds: number | null = null, resets_at: string | null = null): QuotaWindow => ({
  id, label, remaining_percent: remaining, used_percent: remaining == null ? null : 100 - remaining,
  window_seconds, resets_at, extra_note: null,
});
const H5 = 5 * 3600, W7 = 7 * 86400;

describe('poolKey', () => {
  it.each([
    ['five_hour', 'Session (5h)', ''],
    ['codex-secondary', 'Weekly (7d)', ''],
    ['seven_day_opus', 'Opus Weekly', 'opus'],
    ['claude-limit-0', 'Fable Weekly', 'fable'],
    ['codex-add-0-p', 'Codex Spark Session', 'codex spark'],
    ['agy-0-0-gemini-weekly', 'Gemini Weekly (7d)', 'gemini'],
    ['agy-1-0-3p-weekly', 'Claude/GPT Weekly (7d)', 'claude/gpt'],
    ['agy-m-0', 'gemini-3-pro', 'gemini-3-pro'],
  ])('%s "%s" → "%s"', (id, label, key) => {
    expect(poolKey({ id, label })).toBe(key);
  });
  it('puts credit balances in no pool', () => {
    expect(poolKey({ id: 'claude-extra-usage', label: 'Extra Usage ($3 left)' })).toBeNull();
  });
});

describe('accountHeadline', () => {
  it('Antigravity: an exhausted Claude/GPT pool does not hide a usable Gemini pool', () => {
    const gemWeek = win('agy-0-0-gemini-weekly', 'Gemini Weekly (7d)', 34, W7);
    const gem5h = win('agy-0-1-gemini-5h', 'Gemini Session (5h)', 100, H5);
    const other = win('agy-1-0-3p-weekly', 'Claude/GPT Weekly (7d)', 0, W7);
    const head = accountHeadline([gemWeek, gem5h, other]);
    expect(head.win).toBe(gemWeek); // the Gemini pool, bound by its weekly limit
    expect(head.pooled).toBe(true);
    expect(head.exhausted).toEqual([other]);
    // The tray's 5h / weekly columns follow the same pool.
    expect(pickWindows([gemWeek, gem5h, other])).toEqual({ five: gem5h, week: gemWeek });
    expect(pickWindows([other, gem5h, gemWeek])).toEqual({ five: gem5h, week: gemWeek });
  });

  it('Antigravity: reads 0% only when every pool is used up, and lists the other pools', () => {
    const gem = win('agy-0-0-gemini-weekly', 'Gemini Weekly (7d)', 0, W7, '2026-12-14T00:00:00Z');
    const other = win('agy-1-0-3p-weekly', 'Claude/GPT Weekly (7d)', 0, W7, '2026-12-12T00:00:00Z');
    const head = accountHeadline([other, gem]);
    expect(head.win).toBe(gem); // tie → resets later
    expect(head.exhausted).toEqual([other]);
  });

  it('Antigravity: bare per-model buckets are pools of their own', () => {
    const pro = win('agy-m-0', 'gemini-3-pro', 0);
    const flash = win('agy-m-1', 'gemini-3-flash', 60);
    const head = accountHeadline([pro, flash]);
    expect(head.win).toBe(flash);
    expect(head.exhausted).toEqual([pro]);
  });

  it('Claude: the plan-wide limit stays the headline; a used-up model limit is a warning', () => {
    const five = win('five_hour', 'Session (5h)', 58, H5);
    const week = win('seven_day', 'Weekly (7d)', 42, W7);
    const opus = win('seven_day_opus', 'Opus Weekly', 0, W7);
    const fable = win('claude-limit-0', 'Fable Weekly', 20, W7);
    const head = accountHeadline([five, week, opus, fable]);
    expect(head).toEqual({ win: week, pooled: false, exhausted: [opus] });
  });

  it('Claude: an exhausted plan-wide limit is the headline even when model limits are left', () => {
    const five = win('five_hour', 'Session (5h)', 0, H5);
    const week = win('seven_day', 'Weekly (7d)', 42, W7);
    const fable = win('claude-limit-0', 'Fable Weekly', 80, W7);
    expect(accountHeadline([fable, week, five])).toEqual({ win: five, pooled: false, exhausted: [] });
  });

  it('Codex: Codex Spark limits never replace the plan limit', () => {
    const p = win('codex-primary', 'Session (5h)', 71, H5);
    const s = win('codex-secondary', 'Weekly (7d)', 64, W7);
    const sparkP = win('codex-add-0-p', 'Codex Spark Session', 0, H5);
    const sparkS = win('codex-add-0-s', 'Codex Spark Weekly', 30, W7);
    const head = accountHeadline([p, s, sparkP, sparkS]);
    expect(head.win).toBe(s);
    expect(head.pooled).toBe(false);
    expect(head.exhausted).toEqual([sparkP]);
    expect(pickWindows([p, s, sparkP, sparkS])).toEqual({ five: p, week: s });
  });

  it('skips credits and unread limits; nothing read → no headline', () => {
    const credits = win('claude-extra-usage', 'Extra Usage ($0.00 left)', 0);
    expect(accountHeadline([credits, win('five_hour', 'Session (5h)', null)])).toEqual({ win: null, pooled: false, exhausted: [] });
    expect(quotaPools([credits])).toEqual([]);
  });
});
