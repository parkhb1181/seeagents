import { describe, expect, it } from 'vitest';
import { modelName } from './format';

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
