import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api } from '../api';
import { translate } from '../i18n';
import { AuthHelpContext, AuthNotice, type AuthHelp } from './AuthNotice';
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

it.each([
  ['profile', { login: 'profile', login_command: "CLAUDE_CONFIG_DIR='/p/a' claude auth login" }],
  ['saved', { login: 'saved' }],
  ['local', { login: 'local' }],
  ['default', { login: 'default' }],
  ['failed', null],
] as const)('says how to sign in to the login the session runs on (%s)', async (kind, login) => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  let answer!: () => void;
  const asked = vi.spyOn(api, 'sessionLogin').mockReturnValue(new Promise((resolve, reject) => {
    answer = () => login ? resolve(login) : reject(new Error('offline'));
  }));
  const help: AuthHelp = { provider: 'claude', id: 's', openTerminal: vi.fn() };
  let view!: ReactTestRenderer;
  await act(async () => { view = create(<AuthHelpContext.Provider value={help}><AuthNotice raw={RAW} /></AuthHelpContext.Provider>); });
  const text = () => JSON.stringify(view.toJSON());
  try {
    // Not the wrong advice in the meantime.
    expect(text()).not.toContain('/login');
    expect(text()).toContain(RAW);
    await act(async () => answer());
    expect(asked).toHaveBeenCalledExactlyOnceWith('claude', 's');
    expect(text().includes('CLAUDE_CONFIG_DIR')).toBe(kind === 'profile');
    const inAccounts = kind === 'saved' || kind === 'local';
    expect(text().includes('#/accounts')).toBe(inAccounts);
    expect(text().includes('/login')).toBe(kind === 'default' || kind === 'failed');
    expect(text().includes('Open terminal')).toBe(!inAccounts);
    // Only by the names of what Accounts has; no card there reconnects an account.
    expect(text()).not.toContain('Reconnect');
    const named = (...keys: Parameters<typeof translate>[1][]) => keys.every(k => text().includes(translate('en', k, { provider: 'Claude' })));
    if (inAccounts) expect(named('acct.title', 'acct.add', 'add.oauthTitle')).toBe(true);
    if (kind === 'saved') expect(named('gpt.restore', 'gpt.use')).toBe(true);
    expect(named('edit.remove')).toBe(false);
  } finally {
    await act(async () => view.unmount());
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('also explains a failed result line', () => {
  const html = render([event('result', 'API Error: 401 {"type":"authentication_error"}', true)], { provider: 'claude' });
  expect(html).toContain('class="tx-auth"');
  expect(html).not.toContain('class="tx-error"');
});

it('says how to sign in to Codex when its turn was refused', () => {
  const raw = 'Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again.';
  // Beside a command that was never answered.
  const html = render([event('command', 'ls'), { ...event('result', raw, true), tool_use_id: 'turn:t' }], { provider: 'codex', openTerminal: vi.fn() });
  expect(html).toContain('<code>codex login</code>');
  expect(html).toContain('Open terminal');
  expect(html).toContain(raw);
  expect(html).not.toContain('Claude');
  expect(render([event('assistant', raw)], { provider: 'codex' })).not.toContain('tx-auth');
});

it('leaves other providers, unknown panes and ordinary replies unchanged', () => {
  expect(render([event('assistant', RAW)], { provider: 'antigravity' })).not.toContain('tx-auth');
  expect(render([event('assistant', RAW)], null)).not.toContain('tx-auth');
  const normal = render([event('assistant', 'All done.')], { provider: 'claude' });
  expect(normal).not.toContain('tx-auth');
  expect(normal).toContain('All done.');
});
