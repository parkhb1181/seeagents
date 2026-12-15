import { renderToStaticMarkup as render } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { LANGS, translate } from '../i18n';
import { phoneNotice, sharePhone } from './SessionComposer';

it('does not claim a session left the phone while local session mode is off', () => {
  // Regression: with local session mode off the phone sees every session, yet
  // removing one from the list said "phone sharing turned off".
  expect(phoneNotice(true, true)).toBe('composer.phoneUnshared');
  expect(phoneNotice(true, false)).toBe('composer.phoneUnsharedOpen');
  expect(phoneNotice(false, true)).toBe('composer.phoneShared');
  expect(phoneNotice(false, false)).toBe('composer.phoneSharedOpen');
  for (const lang of LANGS) {
    const text = translate(lang, 'composer.phoneUnsharedOpen');
    expect(text).not.toBe('composer.phoneUnsharedOpen');
    expect(text).not.toBe(translate(lang, 'composer.phoneUnshared'));
    expect(render(<p>{text}</p>)).toContain(text);
  }
});

it('says the share list changed only after the save succeeds', async () => {
  let finish!: () => void;
  const save = vi.fn(() => new Promise<void>(resolve => { finish = resolve; }));
  const patch = vi.fn(), done = vi.fn(), failed = vi.fn();
  const pending = sharePhone({ list: ['claude:a', 'codex:b'], key: 'codex:b', shared: true, localSessionsOnly: false, save, patch, done, failed });
  expect(save).toHaveBeenCalledWith({ phoneSessions: ['claude:a'] });
  await Promise.resolve();
  expect(done).not.toHaveBeenCalled();
  finish();
  await pending;
  expect(done).toHaveBeenCalledExactlyOnceWith('composer.phoneUnsharedOpen');
  expect(patch).not.toHaveBeenCalled();
  expect(failed).not.toHaveBeenCalled();
});

it('puts the old share list back and reports an error when the save fails', async () => {
  const error = new Error('offline');
  const save = vi.fn(async () => { throw error; });
  const patch = vi.fn(), done = vi.fn(), failed = vi.fn();
  await sharePhone({ list: ['claude:a'], key: 'codex:b', shared: false, localSessionsOnly: true, save, patch, done, failed });
  expect(save).toHaveBeenCalledWith({ phoneSessions: ['claude:a', 'codex:b'] });
  expect(patch).toHaveBeenCalledExactlyOnceWith({ phoneSessions: ['claude:a'] });
  expect(failed).toHaveBeenCalledExactlyOnceWith(error);
  expect(done).not.toHaveBeenCalled();
});
