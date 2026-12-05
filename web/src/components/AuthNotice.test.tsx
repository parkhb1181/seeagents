import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { AuthHelpContext, type AuthHelp } from './AuthNotice';
import { Transcript, type SessionEventsState } from './Transcript';
import type { ChatEvent } from '../types';

const RAW = 'Failed to authenticate: OAuth session expired and could not be refreshed';

const state: SessionEventsState = {
  events: [], hasOlder: false, older: 'idle', loading: false, error: null,
  partial: false, activeRun: false, synced: true, loadEarlier: vi.fn(), refresh: vi.fn(),
};

const event = (kind: string, text: string, failed = false): ChatEvent =>
  ({ offset: 2, index: 0, kind, text, file: '', failed, timestamp: '' });

const render = (events: ChatEvent[], help: AuthHelp | null) => renderToStaticMarkup(
  <AuthHelpContext.Provider value={help}>
    <Transcript state={{ ...state, events: [event('user', 'hi'), ...events.map((e, i) => ({ ...e, offset: 3 + i }))] }}
      live={false} changesOnly={false} />
  </AuthHelpContext.Provider>,
);

it('explains an expired Claude login, offers the terminal and keeps the raw error', () => {
  const html = render([event('assistant', RAW)], { provider: 'claude', openTerminal: vi.fn() });
  expect(html).toContain('class="tx-auth"');
  expect(html).toContain('Claude Code sign-in on this PC has expired');
  expect(html).toContain('<code>/login</code>');
  expect(html).toContain('Open terminal');
  expect(html).toContain(`class="tx-auth-raw muted small"`);
  expect(html).toContain(RAW);
});

it('shows the advice without a terminal button where none can open', () => {
  const html = render([event('assistant', RAW)], { provider: 'claude' });
  expect(html).toContain('Claude Code sign-in on this PC has expired');
  expect(html).not.toContain('Open terminal');
});

it('also explains a failed result line', () => {
  const html = render([event('result', 'API Error: 401 {"type":"authentication_error"}', true)], { provider: 'claude' });
  expect(html).toContain('class="tx-auth"');
  expect(html).not.toContain('class="tx-error"');
});

it('leaves other providers, unknown panes and ordinary replies unchanged', () => {
  expect(render([event('assistant', RAW)], { provider: 'codex' })).not.toContain('tx-auth');
  expect(render([event('assistant', RAW)], null)).not.toContain('tx-auth');
  const normal = render([event('assistant', 'All done.')], { provider: 'claude' });
  expect(normal).not.toContain('tx-auth');
  expect(normal).toContain('All done.');
});
