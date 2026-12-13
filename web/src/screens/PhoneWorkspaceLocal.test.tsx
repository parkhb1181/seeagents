import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { PhoneWorkspace } from './PhoneWorkspace';

const mode = vi.hoisted(() => ({ local: false }));
vi.mock('../lib/phone', async (importOriginal) => ({ ...(await importOriginal<object>()), phoneMode: () => true }));
vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  const poll = { data: { groups: {}, counts: {} }, error: null, loading: false, refresh: () => {} };
  const dash = { data: undefined, error: null, loading: true, refresh: () => {} };
  return {
    useData: () => ({ board: poll, dashboard: dash }),
    useBoard: () => poll,
    useDashboard: () => dash,
    usePhoneApprovals: () => ({ approvals: [], verified: true }),
    useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, privacy: { ...DEFAULT_SETTINGS.privacy, localSessionsOnly: mode.local } }, loaded: true }),
    useSessionMeta: () => ({ meta: {}, update: () => {} }),
  };
});

const newButton = (html: string) => html.match(/<button[^>]*>New session<\/button>/)?.[0] ?? '';

it('offers a new session on a phone with full access', () => {
  mode.local = false;
  const button = newButton(renderToStaticMarkup(<PhoneWorkspace openParam={null} />));
  expect(button).not.toBe('');
  expect(button).not.toContain('disabled');
});

it('turns the new session button off in local session mode, where the desktop refuses it', () => {
  mode.local = true;
  expect(newButton(renderToStaticMarkup(<PhoneWorkspace openParam={null} />))).toContain('disabled');
});

it('says only shared sessions are listed in local session mode', () => {
  mode.local = true;
  expect(renderToStaticMarkup(<PhoneWorkspace openParam={null} />)).toContain('only sessions shared with /phone');
  mode.local = false;
  expect(renderToStaticMarkup(<PhoneWorkspace openParam={null} />)).not.toContain('only sessions shared with /phone');
});
