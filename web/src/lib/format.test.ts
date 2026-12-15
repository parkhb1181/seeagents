import { describe, expect, it } from 'vitest';
import { dateFormat, fmtDuration, fmtMessageTime, fmtTime, modelName, numberFormat } from './format';

const acct = (id: string, provider: 'claude' | 'codex', email: string | null, plan: string | null = null) => ({
  id,
  provider,
  provider_name: provider === 'claude' ? 'Claude' : 'Codex',
  plan,
  label: email ?? 'x',
  email,
  enabled: true,
});

describe('modelName', () => {
  it('shows only the model when there is one account for it', () => {
    const a = acct('1', 'claude', 'me@example.com', 'Max 5x');
    expect(modelName(a, [a, acct('2', 'codex', 'me@example.com')])).toBe('Claude Max 5x');
  });

  it('adds the email when the same service has two accounts', () => {
    const a = acct('1', 'codex', 'a@example.com', 'Plus');
    const b = acct('2', 'codex', 'b@example.com', 'Pro');
    expect(modelName(a, [a, b])).toBe('Codex Plus (a@example.com)');
    expect(modelName(b, [a, b])).toBe('Codex Pro (b@example.com)');
  });

  it('ignores disabled accounts when counting', () => {
    const a = acct('1', 'codex', 'a@example.com');
    const b = { ...acct('2', 'codex', 'b@example.com'), enabled: false };
    expect(modelName(a, [a, b])).toBe('Codex');
  });
});

describe('formatters', () => {
  it('are built once per language and options', () => {
    expect(numberFormat('en', { notation: 'compact' })).toBe(numberFormat('en', { notation: 'compact' }));
    expect(numberFormat('en', { notation: 'compact' })).not.toBe(numberFormat('ko', { notation: 'compact' }));
    expect(dateFormat('en', { month: 'short' })).not.toBe(dateFormat('en', { month: 'long' }));
    expect(fmtDuration(75, 'en')).toBe(fmtDuration(75, 'en'));
    expect(fmtTime('2026-01-01T10:05:00Z', 'en', '24h')).toMatch(/\d{2}:05/);
  });
});

describe('protected account labels', () => {
  it('masks the distinguishing address and fallback label', () => {
    const address = ['privateuser', 'example.test'].join('@');
    const a = acct('1', 'codex', address);
    const b = acct('2', 'codex', null);
    const display = modelName(a, [a, b], true);
    expect(display).toContain('p•••');
    expect(display).not.toContain(address);
    const fallback = { ...b, provider_name: '', label: address };
    expect(modelName(fallback, [fallback], true)).not.toContain(address);
  });
});

describe('fmtMessageTime', () => {
  const now = new Date(2026, 11, 15, 10, 0).getTime();
  it('shows only the clock for today and adds the day otherwise', () => {
    expect(fmtMessageTime(new Date(2026, 11, 15, 9, 53).getTime(), 'en', '24h', now)).toBe('09:53');
    const yesterday = fmtMessageTime(new Date(2026, 11, 14, 9, 53).getTime(), 'en', '24h', now);
    expect(yesterday).toContain('Dec');
    expect(yesterday).toContain('14');
    expect(yesterday).not.toContain('2026');
    expect(fmtMessageTime(new Date(2025, 11, 14, 9, 53).getTime(), 'en', '24h', now)).toContain('2025');
  });
});
