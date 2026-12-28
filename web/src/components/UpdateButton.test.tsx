import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import type { AppUpdate } from '../types';
import { ConfirmDialog } from './ui';
import { UpdateButton } from './UpdateButton';

// The real one draws into the page through a portal.
vi.mock('./ui', () => ({ ConfirmDialog: () => null }));

let now: AppUpdate | null;
const install = vi.fn();
const board = vi.fn();
const session = (id: string, status: string, managed: boolean) => ({ provider: 'claude', id, status, managed });
const groups = (...list: ReturnType<typeof session>[]) => ({ groups: { running: list } });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hidden: false }));
  vi.spyOn(api, 'getAppUpdate').mockImplementation(async () => now);
  vi.spyOn(api, 'installAppUpdate').mockImplementation(install);
  vi.spyOn(api, 'getBoard').mockImplementation(board);
  install.mockReset().mockImplementation(async () => { now = now && { ...now, phase: 'installing' }; return { ok: true }; });
  board.mockReset().mockResolvedValue(groups(session('a', 'done', true), session('b', 'running', false)));
});
let view: ReactTestRenderer;
afterEach(() => { act(() => view.unmount()); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

const show = async (update: AppUpdate | null) => {
  now = update;
  await act(async () => { view = create(<UpdateButton />); });
};
const buttons = () => view.root.findAllByType('button');
const click = (i: number) => act(async () => { buttons()[i].props.onClick(); });

it('is not there until an update is downloaded', async () => {
  await show(null);
  expect(view.toJSON()).toBeNull();
});

it('installs at once when no session of this app is working, and only once', async () => {
  await show({ version: '9.9.9', phase: 'ready' });
  await click(0);
  expect(install).toHaveBeenCalledTimes(1);
  expect(buttons()[0].props.disabled).toBe(true);
});

it('asks first when sessions are working here', async () => {
  board.mockResolvedValue(groups(session('a', 'running', true), session('b', 'needs', true), session('c', 'running', false)));
  await show({ version: '9.9.9', phase: 'ready' });
  await click(0);
  expect(install).not.toHaveBeenCalled();
  const dialog = () => view.root.findAllByType(ConfirmDialog);
  expect(dialog()[0].props.children.props.children).toMatch(/9\.9\.9.*2/);
  await act(async () => dialog()[0].props.onClose());
  expect(dialog()).toHaveLength(0);
  expect(install).not.toHaveBeenCalled();
  await click(0);
  await act(async () => dialog()[0].props.onConfirm());
  expect(install).toHaveBeenCalledTimes(1);
});

it('says that it failed and can be tried again', async () => {
  await show({ version: '9.9.9', phase: 'failed' });
  expect(view.root.findAllByProps({ role: 'alert' })).toHaveLength(1);
  await click(0);
  expect(install).toHaveBeenCalledTimes(1);
});
