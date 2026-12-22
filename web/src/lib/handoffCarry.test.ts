import { afterEach, expect, it, vi } from 'vitest';
import { carryOver } from './handoffCarry';
import { readDraft, saveDraft, watchDraft } from './composerDraft';
import * as storage from './recoveryStorage';
import { changeQueued, confirmQueued, dispatchHead, enqueue, queueEntries, saveDraftMode, savedDraftMode, waitingIds } from './sessionQueue';

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it('brings the draft along when the handoff was only confirmed after its pane closed', async () => {
  vi.stubGlobal('navigator', {});
  saveDraft('claude:late', 'half written', []);
  await carryOver({ provider: 'claude', id: 'late' }, { provider: 'codex', id: 'new' });
  expect(readDraft('codex:new')?.text).toBe('half written');
  expect(readDraft('claude:late')).toBeUndefined();
});

it('brings a draft that cannot be saved only once, however often it is tried', async () => {
  vi.stubGlobal('navigator', {});
  saveDraft('claude:disk', 'text', []);
  const full = vi.spyOn(storage, 'saveValue').mockReturnValue(false);
  const unsaved = vi.spyOn(storage, 'isUnsaved').mockReturnValue(true);
  const go = () => carryOver({ provider: 'claude', id: 'disk' }, { provider: 'codex', id: 'disk' });
  expect(await go()).toBe(1);
  await go();
  expect(readDraft('codex:disk')?.text).toBe('text');
  expect(readDraft('claude:disk')?.text).toBe('text');
  full.mockRestore(); unsaved.mockRestore();
  await go();
  expect(readDraft('codex:disk')?.text).toBe('text');
  expect(readDraft('claude:disk')).toBeUndefined();
});

it('keeps the draft a new session when it was one', async () => {
  vi.stubGlobal('navigator', {});
  const rows = new Map<string, unknown>();
  vi.spyOn(storage, 'savedValue').mockImplementation(name => rows.get(name) as never);
  vi.spyOn(storage, 'saveValue').mockImplementation((name, value) => { rows.set(name, value); return true; });
  saveDraft('claude:mode', 'start over', []);
  saveDraftMode('claude:mode', 'new');
  await carryOver({ provider: 'claude', id: 'mode' }, { provider: 'codex', id: 'mode' });
  expect(savedDraftMode('codex:mode')).toBe('new');
  expect(savedDraftMode('claude:mode')).toBeNull();
  // Its permissions only fit the same provider.
  for (const provider of ['claude', 'codex'] as const) {
    saveDraft('claude:perm', 'start over', []);
    saveDraftMode('claude:perm', 'new');
    rows.set('draft-permission:claude:perm', { picked: { mode: 'plan' } });
    await carryOver({ provider: 'claude', id: 'perm' }, { provider, id: 'perm2' });
    expect(rows.get('draft-permission:' + provider + ':perm2')).toEqual(provider === 'claude' ? { picked: { mode: 'plan' } } : undefined);
    expect(rows.get('draft-permission:claude:perm')).toBeUndefined();
  }
});

it('keeps a draft a new session when it could only be saved later', async () => {
  vi.stubGlobal('navigator', {});
  const rows = new Map<string, unknown>();
  let full = true;
  vi.spyOn(storage, 'savedValue').mockImplementation(name => rows.get(name) as never);
  vi.spyOn(storage, 'saveValue').mockImplementation((name, value) => {
    if (full && name === 'draft:codex:later') return false;
    rows.set(name, value);
    return true;
  });
  vi.spyOn(storage, 'isUnsaved').mockImplementation(name => full && name === 'draft:codex:later');
  saveDraft('claude:later', 'start over', []);
  saveDraftMode('claude:later', 'new');
  const go = () => carryOver({ provider: 'claude', id: 'later' }, { provider: 'codex', id: 'later' });
  expect(await go()).toBe(1);
  full = false;
  expect(await go()).toBe(0);
  expect(savedDraftMode('codex:later')).toBe('new');
  expect(savedDraftMode('claude:later')).toBeNull();
});

/** One storage in which the draft of `to` cannot be written while `full.now`. */
function fullFor(to: string) {
  const rows = new Map<string, unknown>();
  const full = { now: true };
  const refused = (name: string) => full.now && name === 'draft:' + to;
  vi.spyOn(storage, 'savedValue').mockImplementation(name => rows.get(name) as never);
  vi.spyOn(storage, 'saveValue').mockImplementation((name, value) => {
    if (refused(name) && value !== undefined) return false;
    if (value === undefined) rows.delete(name); else rows.set(name, value);
    return true;
  });
  vi.spyOn(storage, 'isUnsaved').mockImplementation(refused);
  return { rows, full };
}

it('leaves what was sent or picked in the new session alone when it tries again', async () => {
  vi.stubGlobal('navigator', {});
  const { rows, full } = fullFor('claude:again2');
  saveDraft('claude:again', 'start over', []);
  saveDraftMode('claude:again', 'new');
  rows.set('draft-permission:claude:again', { picked: { mode: 'acceptEdits' } });
  const go = () => carryOver({ provider: 'claude', id: 'again' }, { provider: 'claude', id: 'again2' });
  expect(await go()).toBe(1);
  expect(savedDraftMode('claude:again2')).toBe('new');
  expect(rows.get('draft-permission:claude:again2')).toEqual({ picked: { mode: 'acceptEdits' } });
  // Stricter there, then sent.
  rows.set('draft-permission:claude:again2', { picked: { mode: 'plan' } });
  expect(await go()).toBe(1);
  expect(rows.get('draft-permission:claude:again2')).toEqual({ picked: { mode: 'plan' } });
  saveDraft('claude:again2', '', []);
  saveDraftMode('claude:again2', null);
  rows.delete('draft-permission:claude:again2');
  full.now = false;
  expect(await go()).toBe(0);
  expect(savedDraftMode('claude:again2')).toBeNull();
  expect(rows.has('draft-permission:claude:again2')).toBe(false);
  expect(readDraft('claude:again')).toBeUndefined();
});

it('has the permissions of a `/new` draft there before the draft shows up', async () => {
  vi.stubGlobal('navigator', {});
  const { rows, full } = fullFor('claude:order2');
  full.now = false;
  saveDraft('claude:order', 'start over', []);
  saveDraftMode('claude:order', 'new');
  rows.set('draft-permission:claude:order', { picked: { mode: 'plan' } });
  let seen: unknown;
  vi.stubGlobal('window', { addEventListener: () => {}, removeEventListener: () => {} });
  const stop = watchDraft('claude:order2', () => { seen = rows.get('draft-permission:claude:order2'); });
  await carryOver({ provider: 'claude', id: 'order' }, { provider: 'claude', id: 'order2' });
  stop();
  expect(seen).toEqual({ picked: { mode: 'plan' } });
});

it('tries again for a held message that could not move', async () => {
  vi.stubGlobal('navigator', {});
  enqueue('claude:stuck', { kind: 'message', text: 'held', unasked: true, payload: { provider: 'claude', session_id: 's', prompt: 'held', cwd: '/w' } }, true);
  const [entry] = queueEntries('claude:stuck');
  await dispatchHead('claude:stuck', entry.id, async () => true, async () => { throw new Error('not asked'); }).catch(() => {});
  const go = () => carryOver({ provider: 'claude', id: 'stuck' }, { provider: 'codex', id: 'stuck' });
  // Another window has it.
  vi.stubGlobal('navigator', { locks: { request: async (_: string, _o: unknown, run: (lock: null) => unknown) => run(null) } });
  expect(await go()).toBe(1);
  vi.stubGlobal('navigator', {});
  expect(await go()).toBe(0);
  expect(queueEntries('codex:stuck')).toHaveLength(1);
});

it('takes along again what nobody was asked about, also after it was held back', async () => {
  vi.stubGlobal('navigator', {});
  enqueue('claude:held', { kind: 'message', text: 'held', unasked: true, payload: { provider: 'claude', session_id: 's', prompt: 'held', cwd: '/w' } }, true);
  const [entry] = queueEntries('claude:held');
  await dispatchHead('claude:held', entry.id, async () => true, async () => { throw new Error('not asked'); }).catch(() => {});
  expect(queueEntries('claude:held')[0].phase).toBe('claimed');
  await carryOver({ provider: 'claude', id: 'held' }, { provider: 'codex', id: 'held' });
  expect(queueEntries('claude:held')).toHaveLength(0);
  expect(queueEntries('codex:held')[0]).toMatchObject({ text: 'held', phase: 'waiting', unasked: true });
});

it('sends on only the messages the handoff was confirmed with', async () => {
  vi.stubGlobal('navigator', {});
  const write = (key: string, text: string) => enqueue(key, { kind: 'message', text, payload: { provider: 'claude', session_id: 's', prompt: text, cwd: '/w' } }, true);
  write('claude:ask', 'seen');
  // Queued in another window while the question was open.
  const named = waitingIds('claude:ask');
  write('claude:ask', 'not seen');
  confirmQueued('claude:ask', 'codex', named);
  await carryOver({ provider: 'claude', id: 'ask' }, { provider: 'codex', id: 'ask' });
  const [seen, other] = queueEntries('codex:ask');
  expect(seen).not.toHaveProperty('unasked');
  expect(other).toMatchObject({ text: 'not seen', unasked: true });
  await changeQueued('codex:ask', other.id, true);
  expect(queueEntries('codex:ask')[1]).toMatchObject({ phase: 'waiting', unasked: undefined });
});

it('asks again when the conversation went on to another agent than the confirmed one', async () => {
  vi.stubGlobal('navigator', {});
  enqueue('claude:far', { kind: 'message', text: 'for codex', payload: { provider: 'claude', session_id: 's', prompt: 'for codex', cwd: '/w' } }, true);
  enqueue('claude:far', { kind: 'command', text: '/rename x', args: 'x', command: { name: 'rename', kind: 'app', scope: 'app', insert: '', description: '' } }, true);
  confirmQueued('claude:far', 'codex');
  await carryOver({ provider: 'claude', id: 'far' }, { provider: 'antigravity', id: 'far' });
  expect(queueEntries('antigravity:far')).toMatchObject([{ unasked: true }, { unasked: true }]);
});

it('takes a message along whose sending broke off, and leaves sending it again to the user', async () => {
  const message = (text: string) => ({ kind: 'message' as const, text, payload: { provider: 'claude' as const, session_id: 's', prompt: text, cwd: '/w' } });
  enqueue('claude:broke', message('broke off'), true);
  enqueue('claude:broke', message('behind it'), true);
  const [first] = queueEntries('claude:broke');
  confirmQueued('claude:broke', 'codex');
  const go = () => carryOver({ provider: 'claude', id: 'broke' }, { provider: 'codex', id: 'broke2' });
  let fail = () => {};
  const sending = dispatchHead('claude:broke', first.id, async () => true, () => new Promise<void>((_, no) => { fail = () => no(new Error('gone')); }));
  await vi.waitFor(() => expect(queueEntries('claude:broke')[0].phase).toBe('claimed'));
  // On its way: it stays, and is looked at again.
  expect(await go()).toBe(1);
  fail();
  await expect(sending).rejects.toThrow('gone');
  expect(await go()).toBe(0);
  expect(queueEntries('codex:broke2')).toMatchObject([
    { id: first.id, text: 'broke off', phase: 'claimed', payload: { provider: 'codex', session_id: 'broke2' } },
    { text: 'behind it', phase: 'waiting' },
  ]);
  // Nothing sends it, nor what is behind it, before the user says so.
  const run = vi.fn(async () => {});
  await dispatchHead('codex:broke2', first.id, async () => true, run);
  expect(run).not.toHaveBeenCalled();
  await changeQueued('codex:broke2', first.id, true);
  await dispatchHead('codex:broke2', first.id, async () => true, run);
  expect(run).toHaveBeenCalledOnce();
});
