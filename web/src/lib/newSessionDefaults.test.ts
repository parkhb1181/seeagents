import { expect, it } from 'vitest';
import { newSessionDefaults } from './newSessionDefaults';

const saved = { newSessionDefault: { provider: 'codex' as const, model: 'test', effort: 'high', fast: 'priority' } };

it('uses the saved model, reasoning and speed for a generic or matching provider launch', () => {
  const expected = { provider: 'codex', choice: { model: 'test', effort: 'high', fast: 'priority' } };
  expect(newSessionDefaults(saved)).toEqual(expected);
  expect(newSessionDefaults(saved, 'codex')).toEqual(expected);
});

it('starts an explicitly requested different provider with its own CLI defaults', () => {
  expect(newSessionDefaults(saved, 'antigravity')).toEqual({
    provider: 'antigravity', choice: { model: '', effort: '', fast: '' },
  });
});

it('keeps the original new-chat provider for existing settings without a saved choice', () => {
  expect(newSessionDefaults({})).toEqual({ provider: 'claude', choice: { model: '', effort: '', fast: '' } });
});
