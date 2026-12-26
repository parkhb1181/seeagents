import { expect, it } from 'vitest';
import { focusedFolder, initialFolder, newSessionDefaults } from './newSessionDefaults';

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

it('starts a new session in the focused session folder before the most recent one', () => {
  const folders = ['/p/agent-board', '/p/api-server'];
  expect(initialFolder(undefined, '/p/api-server', folders)).toBe('/p/api-server');
  expect(initialFolder(undefined, null, folders)).toBe('/p/agent-board');
  expect(initialFolder(undefined, '  ', folders)).toBe('/p/agent-board');
  expect(initialFolder(undefined, undefined, [])).toBe('');
  // A reopened draft keeps what it was set to.
  expect(initialFolder('/p/docs', '/p/api-server', folders)).toBe('/p/docs');
});

it('reads the focused pane folder from its session or terminal', () => {
  expect(focusedFolder({ provider: 'claude' }, { cwd: '/p/api-server' })).toBe('/p/api-server');
  expect(focusedFolder({ provider: 'terminal', cwd: '/p/shell' }, undefined)).toBe('/p/shell');
  expect(focusedFolder({ provider: 'codex' }, undefined)).toBeNull();
  expect(focusedFolder({ provider: 'claude' }, { cwd: null })).toBeNull();
  expect(focusedFolder(undefined, { cwd: '/p/x' })).toBeNull();
});

it('starts with an agent that is installed when Claude Code is not', () => {
  expect(newSessionDefaults({}, undefined, ['codex']).provider).toBe('codex');
  expect(newSessionDefaults({}, undefined, ['claude', 'codex']).provider).toBe('claude');
  expect(newSessionDefaults({}, undefined, []).provider).toBe('claude');
  expect(newSessionDefaults(saved, undefined, ['claude']).provider).toBe('codex');
});
