import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';
import { api, ApiError } from '../api';
import { b64, type PhoneCreds } from '../lib/phone';
import { readPhoneConversation } from '../lib/phoneCache';
import type { ChatEvent, PaneRef } from '../types';
import { useSessionEvents, type SessionEventsState } from './sessionEvents';

const { creds, settings } = vi.hoisted(() => ({
  creds: { value: null as unknown },
  settings: { settings: { privacy: { redactSecrets: true } }, redactApplied: true },
}));
vi.mock('../lib/phone', async (load) => ({
  ...await load<typeof import('../lib/phone')>(), phoneMode: () => true, loadCreds: () => creds.value,
}));
vi.mock('../state/app', () => ({ useSettings: () => settings }));

const ref: PaneRef = { provider: 'claude', id: 'shared' };
const event = { kind: 'assistant', text: 'private answer', offset: 1, index: 0 } as unknown as ChatEvent;
let state: SessionEventsState;
let view: ReactTestRenderer | undefined;
function Probe() { state = useSessionEvents(ref, true, true); return null; }
const open = () => act(async () => { view = create(<Probe />); });
const close = () => act(async () => { view?.unmount(); view = undefined; });
const read = () => act(async () => { state.refresh(); });

beforeEach(() => {
  const rows = new Map<string, string>();
  const target = { addEventListener: () => {}, removeEventListener: () => {} };
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('localStorage', {
    getItem: (k: string) => rows.get(k) ?? null, setItem: (k: string, v: string) => { rows.set(k, v); }, removeItem: (k: string) => { rows.delete(k); },
  });
  vi.stubGlobal('window', target);
  vi.stubGlobal('document', { ...target, hidden: false });
  creds.value = { desktop: 'd', device: 'p', key: b64(new Uint8Array(32).fill(1)), name: 'Fixture', via: 'lan' } satisfies PhoneCreds;
});
afterEach(async () => { await close(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it('hides a conversation no longer shared, offline and reopened too, until it is shared again', async () => {
  const answer = vi.spyOn(api, 'getSessionEvents');
  const shared = () => answer.mockImplementation(async () => ({ events: [event], has_older: false }));
  const fails = (status: number, message: string) => answer.mockImplementation(async () => { throw new ApiError(status, message); });
  const hidden = () => {
    expect(state.notShared).toBe(true);
    expect(state.events).toEqual([]);
    expect(readPhoneConversation(ref)).toBeUndefined();
  };
  shared();
  await open();
  expect(state.events).toHaveLength(1);
  expect(readPhoneConversation(ref)?.events).toHaveLength(1);

  fails(403, 'session_not_shared');
  await read();
  hidden();
  fails(0, 'Failed to fetch');
  await read();
  hidden();
  await close();
  await open();
  hidden();

  shared();
  await read();
  expect(state.notShared).toBe(false);
  expect(state.events.map(e => e.text)).toEqual(['private answer']);
  expect(readPhoneConversation(ref)?.events).toHaveLength(1);
});
