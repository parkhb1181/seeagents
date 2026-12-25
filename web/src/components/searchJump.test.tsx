import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '../api';
import type { ChatEvent, SessionEvents } from '../types';
import type { Conversation } from '../lib/conversations';
import { ConversationHistory } from './ConversationHistory';
import { Transcript, type SessionEventsState } from './Transcript';

const event = (offset: number): ChatEvent =>
  ({ offset, index: 0, kind: 'user', text: `message ${offset}`, file: '', failed: false, timestamp: '' });
const base: SessionEventsState = {
  events: [event(900)], hasOlder: true, nextBefore: 900, older: 'idle', loading: false, error: null,
  partial: false, activeRun: false, synced: true, loadEarlier: vi.fn(), refresh: vi.fn(),
};

let view: ReactTestRenderer;
let landed: string[];
let focused: string[];
const ownPane = {};
/** The messages on the page, found by their key as in a browser. */
const createNodeMock = () => ({
  scrollTop: 500, scrollHeight: 1000, clientHeight: 400, clientWidth: 400, focus() {},
  getBoundingClientRect: () => ({ top: 0, bottom: 400, right: 400 }),
  closest: () => ownPane,
  querySelectorAll: (selector: string) => {
    const key = /^\[data-message-key="(.+)"\]$/.exec(selector)?.[1];
    return !key ? [] : view.root.findAll(n => n.type === 'div' && n.props['data-message-key'] === key)
      .map(() => ({ focus: () => focused.push(key), closest: () => null, scrollIntoView: () => landed.push(key) }));
  },
});
beforeEach(() => {
  landed = [];
  focused = [];
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('CSS', { escape: (s: string) => s });
  vi.stubGlobal('document', { activeElement: null });
});
afterEach(async () => {
  await act(async () => view.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const show = (state: Partial<SessionEventsState>, message: string, onJumped: () => void) => {
  const node = <Transcript state={{ ...base, ...state }} live={false} changesOnly={false} jumpTo={message} onJumped={onJumped} />;
  return act(async () => { if (view?.toJSON()) view.update(node); else view = create(node, { createNodeMock }); });
};

it('loads earlier pages up to the message a search found', async () => {
  const loadEarlier = vi.fn();
  const done = vi.fn();
  await show({ loadEarlier }, '300:0', done);
  expect(loadEarlier).toHaveBeenCalledTimes(1);
  await show({ loadEarlier, events: [event(600), event(900)], nextBefore: 600 }, '300:0', done);
  expect(loadEarlier).toHaveBeenCalledTimes(2);
  // The view moved because of what was loaded above it, not by the reader.
  await act(async () => view.root.findByProps({ role: 'log' }).props.onScroll());
  expect(done).not.toHaveBeenCalled();
  await show({ loadEarlier, events: [event(300), event(600), event(900)], nextBefore: 300 }, '300:0', done);
  expect(landed).toEqual(['300:0']);
  expect(focused).toEqual(['300:0']);
  expect(done).toHaveBeenCalledTimes(1);
});

it.each([
  ['a message being written', { tagName: 'TEXTAREA', closest: () => ownPane }, []],
  ['another pane', { tagName: 'BUTTON', closest: () => ({}) }, []],
  ['a button of its pane', { tagName: 'BUTTON', closest: () => ownPane }, ['300:0']],
  ['the sidebar', { tagName: 'BUTTON', closest: () => null }, ['300:0']],
])('moves the view to the message, but takes no focus from %s', async (_, activeElement, takes) => {
  vi.stubGlobal('document', { activeElement });
  await show({ events: [event(300)] }, '300:0', vi.fn());
  expect(landed).toEqual(['300:0']);
  expect(focused).toEqual(takes);
});

it.each([
  ['the wheel', 'onWheel', { deltaY: -40 }, true],
  ['a sideways wheel', 'onWheel', { deltaY: 0 }, false],
  ['a zoom', 'onWheel', { deltaY: -40, ctrlKey: true }, false],
  ['a finger', 'onTouchMove', {}, true],
  ['the scrollbar', 'onMouseDown', { clientX: 395 }, true],
  ['a click beside the text', 'onMouseDown', { clientX: 20 }, false],
  ['a key', 'onKeyDown', { key: 'PageUp' }, true],
  ['another key', 'onKeyDown', { key: 'Tab' }, false],
])('waits for the message until the reader scrolls: %s', async (_, handler, event, ends) => {
  const done = vi.fn();
  await show({}, '300:0', done);
  const target = createNodeMock();
  await act(async () => view.root.findByProps({ role: 'log' }).props[handler]({ target, currentTarget: target, ...event }));
  expect(done).toHaveBeenCalledTimes(ends ? 1 : 0);
});

it('opens the conversation as usual when the message is not there any more', async () => {
  const loadEarlier = vi.fn();
  const done = vi.fn();
  await show({ loadEarlier }, '950:0', done);
  expect(done).toHaveBeenCalledTimes(1);
  expect(loadEarlier).not.toHaveBeenCalled();
  expect(landed).toEqual([]);
  expect(view.root.findAllByProps({ role: 'alert' })).toEqual([]);
});

it('finds a message in an earlier part of a switched conversation', async () => {
  const part = (id: string) => ({ provider: 'claude' as const, id });
  const link = (from: string, to: string) => ({ from: part(from), to: part(to), title: '', marker: from, pending: false, started_at: 0 });
  const chat: Conversation = { root: part('one'), head: part('three'), links: [link('one', 'two'), link('two', 'three')] };
  const read = vi.spyOn(api, 'getSessionEvents').mockImplementation(async (_provider, id, before) => {
    const page = id === 'two' ? [event(10)] : before === undefined ? [event(700)] : [event(before - 200)];
    return { events: page, has_older: id === 'one' && page[0].offset > 100, partial: false } as unknown as SessionEvents;
  });
  const done = vi.fn();
  const history = <ConversationHistory chat={chat} changesOnly={false} redact={false} jumpTo={{ session: 'claude:one', message: '300:0' }} onJumped={done} />;
  await act(async () => {
    view = create(<Transcript state={{ ...base, hasOlder: false }} live={false} changesOnly={false} history={history} />, { createNodeMock });
  });
  await act(async () => {});
  expect(read.mock.calls.filter(c => c[1] === 'one').map(c => c[2])).toEqual([undefined, 700, 500]);
  expect(landed).toEqual(['300:0']);
  expect(done).toHaveBeenCalledTimes(1);
});
