import { afterEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api, ApiError } from '../api';
import { translate } from '../i18n';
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
  loadAddon() {} open() {} focus() {} dispose() {} write() {}
  onData() { return { dispose() {} }; }
} }));

let view: ReactTestRenderer;
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const store = vi.hoisted(() => ({ meta: null as Record<string, object> | null, update: vi.fn(), providers: {} }));
vi.mock('../state/app', async original => {
  const actual = await original<typeof import('../state/app')>();
  return {
    ...actual,
    useSessionMeta: () => store.meta ? { ...actual.useSessionMeta(), meta: store.meta, update: store.update } : actual.useSessionMeta(),
    useSettings: () => {
      const state = actual.useSettings();
      return { ...state, settings: { ...state.settings, providers: { ...state.settings.providers, ...store.providers } } };
    },
  };
});

it.each([
  ['gone', new ApiError(404, 'session_not_found'), true, {}, true],
  ['of an agent that is off', new ApiError(404, 'session_not_found'), true, { claude: false }, false],
  ['not archived', new ApiError(404, 'session_not_found'), false, {}, false],
  ['out of reach', new ApiError(404, 'session_unreachable'), true, {}, false],
  ['out of reach, agent off', new ApiError(404, 'session_unreachable'), true, { claude: false }, false],
  ['another 404', new ApiError(404, 'Not found'), true, {}, false],
  ['an error', new ApiError(500, 'internal'), true, {}, false],
  ['offline', new ApiError(0, 'network error'), true, {}, false],
] as const)('takes an opened archived session off the archive only when it is gone (%s)', async (_, error, archived, providers, leaves) => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('location', new URL('http://localhost/'));
  vi.stubGlobal('window', Object.assign(new EventTarget(), { setInterval, clearInterval, setTimeout, clearTimeout }));
  vi.stubGlobal('document', Object.assign(new EventTarget(), { hasFocus: () => false }));
  vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new Error('offline')));
  vi.spyOn(api, 'getSessionEvents').mockRejectedValue(error);
  store.meta = { 'claude:old': { archived } };
  store.update.mockReset().mockImplementation((key: string, change: object) => { store.meta = { [key]: change }; });
  store.providers = providers;
  const ref = { provider: 'claude' as const, id: 'old' };
  const pane = (boardReady: boolean) => <Pane paneRef={ref} session={undefined} index={0} count={1} focused={false} boardReady={boardReady} showClose
    getSessions={() => []} onFocus={vi.fn()} onClose={vi.fn()} onSwitch={vi.fn()} onOpenBranch={vi.fn()} refreshBoard={vi.fn()} />;
  try {
    await act(async () => { view = create(pane(true)); });
    await act(async () => { await new Promise(done => setTimeout(done, 20)); });
    if (leaves) expect(store.update).toHaveBeenCalledExactlyOnceWith('claude:old', { archived: false });
    else expect(store.update).not.toHaveBeenCalled();
    expect(JSON.stringify(view.toJSON()).includes(translate('en', 'pane.archivedGone'))).toBe(leaves);
    const outOfReach = error.message === 'session_unreachable' && !('claude' in providers);
    expect(JSON.stringify(view.toJSON()).includes(translate('en', 'pane.unreachable'))).toBe(outOfReach);
  } finally {
    store.meta = null;
    store.providers = {};
  }
});

it('does not ask the older route about a log that is out of reach', async () => {
  vi.stubGlobal('location', new URL('http://localhost/'));
  const ask = vi.fn().mockImplementation(async () => Response.json({ error: 'session_unreachable' }, { status: 404 }));
  vi.stubGlobal('fetch', ask);
  await expect(api.getSessionEvents('claude', 'away')).rejects.toMatchObject({ status: 404, message: 'session_unreachable' });
  expect(ask).toHaveBeenCalledOnce();
});

let exit: (code?: number) => void;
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
    onclose?: (e: { code: number }) => void;
    constructor() {
      exit = (code = 1000) => this.onclose?.({ code });
      queueMicrotask(() => this.onopen?.());
    }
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

const key = (key: string, tagName: string, more = {}) => () => {
  const event = Object.assign(new Event('keydown'), { key, ...more });
  Object.defineProperty(event, 'target', { value: { tagName } });
  window.dispatchEvent(event);
};
const header = () => view.root.findByType(PaneHeader).props;
const outbox = () => view.root.findByType(SessionComposer).props.outbox;
it.each<[string, () => void, boolean]>([
  ['writing', () => window.dispatchEvent(new Event('input')), true],
  ['a key in the terminal', key('l', 'TEXTAREA'), true],
  ['a modifier', key('Shift', 'TEXTAREA'), false],
  ['a shortcut', key('c', 'TEXTAREA', { metaKey: true }), false],
  ['a key outside text', key('l', 'BUTTON'), false],
  ['sending', () => outbox().add('hi', 'hi'), true],
  ['the queue sending by itself', () => outbox().add('hi', 'hi', 'q1', false, true), false],
  ['the review', () => header().onToggleReview(), true],
  ['the changes', () => header().onToggleChanges(), true],
  ['the terminal', () => header().onToggleTerminal(), false],
])('gives up on the message a search found: %s', async (_, act_, ends) => {
  await open();
  const { paneRef, session } = view.root.findByType(Pane).props;
  const onJumped = vi.fn();
  const pane = (jumpTo: object | null) => <Pane {...view.root.findByType(Pane).props as Parameters<typeof Pane>[0]} jumpTo={jumpTo as never} onJumped={onJumped} />;
  // A review that was open already makes way for the message.
  await act(async () => header().onToggleReview());
  await act(async () => view.update(pane(null)));
  onJumped.mockClear();
  await act(async () => view.update(pane({ session: `${paneRef.provider}:${session.id}`, message: '1:0' })));
  expect(header().review).toBe(false);
  expect(onJumped).not.toHaveBeenCalled();
  await act(async () => act_());
  expect(onJumped).toHaveBeenCalledTimes(ends ? 1 : 0);
});

it.each([false, true])('Open again relaunches the CLI and offers the command (reattached: %s)', async reattached => {
  const send = await open();
  await act(async () => view.root.findByType(SessionComposer).props.onNative(command, false));
  if (reattached) await reopen();
  vi.mocked(api.terminalTicket).mockResolvedValue({ ticket: 'fixture', term: 'sess-fixture' });
  await act(async () => exit());
  await act(async () => view.root.findAllByType('button').find(b => b.children.join('') === translate('en', 'terminal.reopen'))!.props.onClick());
  expect(api.nativeTerminal).toHaveBeenCalledTimes(2);
  expect(api.terminalTicket).toHaveBeenCalledTimes(reattached ? 1 : 0);
  expect(view.root.findByType(TerminalPanel).props.nativeCommand).toBe(command);
  expect(send).not.toHaveBeenCalled();
});

it('says what to do when too many terminals run', async () => {
  await open();
  await act(async () => view.root.findByType(PaneHeader).props.onToggleTerminal());
  const alerts = () => view.root.findAll(n => n.type === 'p' && n.props.role === 'alert').map(n => n.children.join(''));
  const full = translate('en', 'terminal.tooMany');
  await act(async () => exit(4001));
  expect(alerts()).toEqual([full]);
  const again = () => act(async () => view.root.findAllByType('button').find(b => b.children.join('') === translate('en', 'terminal.reopen'))!.props.onClick());
  await again();
  expect(alerts()).toEqual([]);
  // The CLI is refused before it has a socket.
  await act(async () => exit());
  vi.mocked(api.nativeTerminal).mockRejectedValue(new ApiError(409, 'too many terminals open'));
  await again();
  expect(alerts()).toEqual([full]);
});

it('appends a direct command to the draft if the CLI ended while collapsed', async () => {
  const send = await open();
  await act(async () => view.root.findByType(SessionComposer).props.onNative(command, false));
  vi.mocked(api.terminalTicket).mockResolvedValue({ ticket: 'fixture', term: 'sess-fixture' });
  await reopen();
  expect(view.root.findByType(SessionComposer).props.insert).toMatchObject({ text: command, mode: 'append' });
  expect(view.root.findByType(TerminalDrawer).props.native).toBeUndefined();
  expect(view.root.findByType(TerminalPanel).props.resume).toBeTruthy();
  expect(api.nativeTerminal).toHaveBeenCalledOnce();
  expect(send).not.toHaveBeenCalled();
});

it('gives a queued command back as soon as the drawer collapses', async () => {
  const send = await open();
  const failed = vi.fn();
  await act(async () => {
    view.root.findByType(SessionComposer).props.onNative(command, true).catch(failed);
  });
  expect(failed).not.toHaveBeenCalled();
  await act(async () => view.root.findByType(TerminalDrawer).props.onCollapse());
  expect(failed).toHaveBeenCalledExactlyOnceWith(new Error(translate('en', 'terminal.closed')));
  await act(async () => view.root.findByType(PaneHeader).props.onToggleTerminal());
  expect(view.root.findByType(TerminalPanel).props.nativeCommand).toBeFalsy();
  expect(send).not.toHaveBeenCalled();
});

it.each([false, true])('waits for a click to send a queued command or a reopened direct command (queued: %s)', async queued => {
  const send = await open();
  const acknowledged = vi.fn();
  await act(async () => {
    view.root.findByType(SessionComposer).props.onNative(command, queued)?.then(acknowledged);
  });
  if (!queued) await reopen();
  expect(api.nativeTerminal).toHaveBeenCalledOnce();
  expect(api.terminalTicket).toHaveBeenCalledTimes(queued ? 0 : 1);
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
