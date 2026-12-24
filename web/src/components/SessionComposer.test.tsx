import { renderToStaticMarkup as render } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import type { BoardSession } from '../board-types';
import { I18nContext, LANGS, translate, type Lang } from '../i18n';
import * as app from '../state/app';
import { allSessions } from '../lib/status';
import { createLiveStore } from '../lib/useLive';
import { buildBoard } from '../mock/fixtures';
import { SessionComposer, phoneNotice, sharePhone } from './SessionComposer';

function composer(extra: Partial<BoardSession>, lang: Lang = 'en', activeRun = false) {
  const session: BoardSession = { ...allSessions(buildBoard())[0], provider: 'codex', status: 'done',
    needs: null, writer: 'alive', writer_app: 'terminal', managed: false, ...extra };
  return render(<I18nContext.Provider value={{ lang, t: translate.bind(null, lang) }}>
    <SessionComposer session={session} activeRun={activeRun} title={session.title}
      outbox={{ add: vi.fn(), sent: vi.fn(), failed: vi.fn(), discard: vi.fn() }} onSwitch={vi.fn()}
      getHistory={() => []} feed={createLiveStore()} refreshBoard={vi.fn()} />
  </I18nContext.Provider>);
}

it.each(LANGS)('explains external Codex delivery and warns only about a second managed writer in %s', lang => {
  const t = translate.bind(null, lang);
  const queue = t('composer.codexQueueNote', { app: t('composer.appTerminal') });
  expect(composer({}, lang)).toContain(`<p class="takeover-note">${queue}</p>`);
  for (const provider of ['claude', 'codex'] as const) {
    for (const writer of ['alive', 'unknown', 'absent'] as const) {
      const html = composer({ provider, managed: true, writer, writer_app: 'desktop' }, lang);
      expect(html).toContain(t('composer.sharedWriterNote', { app: t('composer.appDesktop') }));
      expect(html.match(/takeover-note/g)).toHaveLength(1);
      expect(html).not.toContain(queue);
    }
  }
});

it('keeps the Claude takeover choice and skips unsupported or unconfirmed writer notes', () => {
  const app = translate('en', 'composer.appTerminal');
  expect(composer({ provider: 'claude' })).toContain(translate('en', 'composer.sendToApp', { app }));
  expect(composer({ writer_app: null })).toContain(translate('en', 'composer.codexQueueNote', { app: translate('en', 'composer.appOther') }));
  expect(composer({ managed: true, writer_app: null })).not.toContain('takeover-note');
  expect(composer({ queue_unavailable: true })).not.toContain('takeover-note');
  expect(composer({ writer: 'unknown' })).not.toContain('takeover-note');
  expect(composer({ status: 'needs' })).not.toContain('takeover-note');
  expect(composer({}, 'en', true)).not.toContain('takeover-note');
});

it('does not promise the external Codex queue in local session mode', () => {
  const settings = app.useSettings;
  const spy = vi.spyOn(app, 'useSettings').mockImplementation(() => {
    const ctx = settings();
    return { ...ctx, settings: { ...ctx.settings, privacy: { ...ctx.settings.privacy, localSessionsOnly: true } } };
  });
  try { expect(composer({})).not.toContain('takeover-note'); }
  finally { spy.mockRestore(); }
});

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
