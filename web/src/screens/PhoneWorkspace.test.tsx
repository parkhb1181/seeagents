import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { PhoneWorkspace } from './PhoneWorkspace';

vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  const poll = { data: undefined, error: null, loading: true, refresh: () => {} };
  return {
    useData: () => ({ board: poll, dashboard: poll }),
    useBoard: () => poll,
    useDashboard: () => poll,
    usePhoneApprovals: () => ({ approvals: [], verified: false }),
    useSettings: () => ({ settings: DEFAULT_SETTINGS, loaded: false }),
    useSessionMeta: () => ({ meta: {}, update: () => {} }),
  };
});

it('paints a full list without waiting for settings, board, quotas or approvals', () => {
  const html = renderToStaticMarkup(<PhoneWorkspace openParam={null} />);
  expect(html).toContain('class="app phone-stack"');
  expect(html).toContain('class="sidebar"');
  expect(html).toMatch(/class="panes-wrap phone-conversation" hidden="" inert=""/);
  expect(html).not.toContain('side-rail');
  expect(html).not.toContain('tab-strip');
  expect(html).not.toContain('pane-col');
});

it('shows a back action and only one conversation area on a deep link', () => {
  const html = renderToStaticMarkup(<PhoneWorkspace openParam="claude:fixture" />);
  expect(html).toContain('class="app phone-stack is-conversation"');
  expect(html).toMatch(/class="sidebar"[^>]* hidden="" inert=""/);
  expect(html).toContain('phone-back');
  expect(html).not.toContain('tab-strip');
  expect(html).not.toContain('pane-col');
});
