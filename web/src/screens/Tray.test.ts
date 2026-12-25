import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { expect, it, vi } from 'vitest';
import { api } from '../api';
import { buildAccounts, buildBoard, buildDashboard } from '../mock/fixtures';
import { Tray } from './Tray';

const accounts = buildAccounts().slice(0, 2);
accounts[0].label = 'Work person@example.com';
accounts[0].email = null;
accounts[1].email = 'other@example.com';
const board = buildBoard();
Object.assign(board.groups.needs[0], { title: 'Help user@example.com', project: 'folder@example.com' });
const preferences = { loaded: true, settings: { privacy: { mask: true } } };
vi.mock('../state/app', () => ({
  useSettings: () => preferences,
  useData: () => ({ board: { data: board, refresh: vi.fn() }, dashboard: { data: buildDashboard(accounts, 'en') } }),
}));

it('masks embedded addresses in the recommendation, quota rows and session labels only when enabled', () => {
  const render = () => renderToStaticMarkup(createElement(Tray));
  const masked = render();
  expect(masked).toContain('<b>Work p•••@•••.com</b>');
  expect(masked).not.toContain('@example.com');
  const { privacy } = preferences.settings;
  privacy.mask = false;
  try {
    const visible = render();
    expect(visible.match(/person@example.com/g)).toHaveLength(2);
    for (const name of ['other', 'user', 'folder']) expect(visible).toContain(name + '@example.com');
    preferences.loaded = false;
    expect(render()).not.toContain('@example.com');
  } finally { privacy.mask = preferences.loaded = true; }
});

it('masks addresses in refresh errors', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const refresh = vi.spyOn(api, 'refreshAll').mockRejectedValue(new Error('Sync person@example.com'));
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(createElement(Tray)); });
    await act(async () => view.root.findAllByType('button')[0].props.onClick());
    expect(view.root.findByProps({ role: 'alert' }).children.join('')).toContain('Sync p•••@•••.com');
  } finally {
    refresh.mockRestore();
    await act(async () => view.unmount());
    vi.unstubAllGlobals();
  }
});
