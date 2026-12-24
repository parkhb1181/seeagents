import { afterEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api } from '../api';
import { allSessions } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import { Pane } from './Pane';
import { PaneHeader } from './PaneHeader';
import { SessionComposer } from './SessionComposer';
import { TerminalDrawer } from './TerminalDrawer';
import { TerminalPanel } from './TerminalPanel';

vi.mock('./Transcript', () => ({ Transcript: () => null }));
vi.mock('./PaneHeader', () => ({ PaneHeader: () => null }));
vi.mock('./SessionComposer', () => ({ SessionComposer: () => null, selRunning: () => false }));
vi.mock('@xterm/addon-fit', () => ({ FitAddon: class {} }));
vi.mock('@xterm/xterm', () => ({ Terminal: class {
  options = {};
  loadAddon() {} open() {} focus() {} dispose() {}
  onData() { return { dispose() {} }; }
} }));

let view: ReactTestRenderer;
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function open() {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('location', new URL('http://localhost/'));
  vi.stubGlobal('window', Object.assign(new EventTarget(), { setInterval, clearInterval, setTimeout, clearTimeout }));
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hasFocus: () => false }));
  vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')));
  vi.stubGlobal('getComputedStyle', () => ({ getPropertyValue: () => '' }));
  vi.stubGlobal('cancelAnimationFrame', vi.fn());
  for (const name of ['ResizeObserver', 'MutationObserver']) vi.stubGlobal(name, class { observe() {} disconnect() {} });
  const send = vi.fn();
  vi.stubGlobal('WebSocket', class {
    static OPEN = 1;
    readyState = 1;
    send = send;
    close() {}
    onopen?: () => void;
    constructor() { queueMicrotask(() => this.onopen?.()); }
  });
  const ticket = { ticket: 'fixture', term: 'native-fixture' };
  vi.spyOn(api, 'nativeTerminal').mockResolvedValue(ticket);
  vi.spyOn(api, 'terminalTicket').mockResolvedValue(ticket);
  const session = { ...allSessions(buildBoard())[0], managed: false };
  await act(async () => {
    view = create(<Pane paneRef={session} session={session} index={0} count={1} focused={false} boardReady showClose
      getSessions={() => [session]} onFocus={vi.fn()} onClose={vi.fn()} onSwitch={vi.fn()} onOpenBranch={vi.fn()} refreshBoard={vi.fn()} />,
      { createNodeMock: el => (el.props as { className?: string }).className === 'terminal-host' ? { clientWidth: 0 } : null });
  });
  return send;
}
const command = '/compact keep the tests';
const reopen = async () => {
  await act(async () => view.root.findByType(TerminalDrawer).props.onCollapse());
  await act(async () => view.root.findByType(PaneHeader).props.onToggleTerminal());
};

it('gives a queued command back when its CLI ended while the drawer was closed', async () => {
  const send = await open();
  const failed = vi.fn();
  await act(async () => {
    view.root.findByType(SessionComposer).props.onNative(command, true).catch(failed);
  });
  vi.mocked(api.terminalTicket).mockResolvedValue({ ticket: 'fixture', term: 'sess-fixture' });
  expect(failed).not.toHaveBeenCalled();
  await reopen();
  expect(failed).toHaveBeenCalledOnce();
  expect(send).not.toHaveBeenCalled();
  expect(api.nativeTerminal).toHaveBeenCalledOnce();
});

it.each([false, true])('offers a native command after collapse without launching or typing it (queued: %s)', async queued => {
  const send = await open();
  const acknowledged = vi.fn();
  await act(async () => {
    view.root.findByType(SessionComposer).props.onNative(command, queued)?.then(acknowledged);
  });
  await reopen();
  expect(api.nativeTerminal).toHaveBeenCalledOnce();
  expect(api.terminalTicket).toHaveBeenCalledOnce();
  expect(send).not.toHaveBeenCalled();
  expect(acknowledged).not.toHaveBeenCalled();
  expect(view.root.findByType(TerminalPanel).props.nativeCommand).toBe(command);
  await act(async () => view.root.findAllByType('button').find(b => b.children.join('') === command)!.props.onClick());
  expect(send).toHaveBeenCalledExactlyOnceWith(JSON.stringify({ t: 'in', d: command + (queued ? '\r' : '') }));
  expect(acknowledged).toHaveBeenCalledTimes(queued ? 1 : 0);
  await reopen();
  expect(view.root.findByType(TerminalPanel).props.nativeCommand).toBeFalsy();
  expect(api.nativeTerminal).toHaveBeenCalledOnce();
});
