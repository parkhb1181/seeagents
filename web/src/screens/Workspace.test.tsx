import { afterEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api } from '../api';
import * as app from '../state/app';
import { DEFAULT_SETTINGS } from '../state/defaults';
import { allSessions, isUnseen, nextNeeds, sessionKey } from '../lib/status';
import { buildBoard } from '../mock/fixtures';
import { Workspace } from './Workspace';

vi.mock('../components/Phone', () => ({ ApprovalsBar: () => null }));
let view: ReactTestRenderer;
afterEach(async () => {
  await act(async () => view?.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('leaves a finished pane unread until the document is visible and its window has focus', async () => {
  let focused = true;
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('window', new EventTarget());
  vi.stubGlobal('location', new URL('http://localhost/'));
  vi.stubGlobal('navigator', {});
  vi.stubGlobal('matchMedia', () => Object.assign(new EventTarget(), { matches: false }));
  vi.stubGlobal('document', Object.assign(new EventTarget(), {
    hidden: true, visibilityState: 'hidden', hasFocus: () => focused, documentElement: new EventTarget(),
    createElement: () => ({ style: {}, remove: vi.fn() }), getElementById: () => null,
  }));
  const data = buildBoard();
  const done = allSessions(data).find(s => s.status === 'done')!;
  const key = sessionKey(done);
  const baseline = '2000-01-01T00:00:00Z';
  const update = vi.fn();
  vi.spyOn(api, 'conversationLinks').mockResolvedValue([]);
  vi.spyOn(api, 'getApprovals').mockResolvedValue([]);
  vi.spyOn(app, 'useData').mockReturnValue({ board: { data }, dashboard: {} } as ReturnType<typeof app.useData>);
  vi.spyOn(app, 'useSettings').mockReturnValue({ settings: DEFAULT_SETTINGS, loaded: true } as ReturnType<typeof app.useSettings>);
  vi.spyOn(app, 'useSessionMeta').mockReturnValue({ meta: {}, baseline, update, updateMany: vi.fn() });
  await act(async () => { view = create(<Workspace openParam={null} solo={key} />); });
  expect(isUnseen(done, undefined, baseline)).toBe(true);
  expect(nextNeeds([done], null)).toBeNull();
  expect(update).not.toHaveBeenCalled();
  focused = false;
  Object.assign(document, { hidden: false, visibilityState: 'visible' });
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(update).not.toHaveBeenCalled();
  focused = true;
  await act(async () => { window.dispatchEvent(new Event('focus')); });
  expect(update).toHaveBeenCalledExactlyOnceWith(key, { unread: false, seenAt: expect.any(String) });
  expect(isUnseen(done, update.mock.calls[0][1], baseline)).toBe(false);
});
