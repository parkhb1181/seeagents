import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { buildBoard } from '../mock/fixtures';
import { PhoneWorkspace } from './PhoneWorkspace';

const poll = vi.hoisted(() => ({ data: undefined as unknown, error: null, loading: true, refresh: () => {} }));
const quotas = vi.hoisted(() => ({ data: undefined, error: null, loading: true, refresh: () => {} }));
vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return {
    useData: () => ({ board: poll, dashboard: quotas }),
    useBoard: () => poll,
    useDashboard: () => quotas,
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

it('leaves out the sessions the desktop marks as not listed', () => {
  const board = buildBoard();
  const row = (id: string, unlisted?: boolean) => ({ ...board.groups.needs[0], id, title: `Title ${id}`, unlisted });
  poll.data = { ...board, groups: { ...board.groups, needs: [row('shown'), row('archived', true)] } };
  poll.loading = false;
  try {
    const html = renderToStaticMarkup(<PhoneWorkspace openParam={null} />);
    expect(html).toContain('Title shown');
    expect(html).not.toContain('Title archived');
  } finally { poll.data = undefined; poll.loading = true; }
});
