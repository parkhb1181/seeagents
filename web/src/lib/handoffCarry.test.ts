import { afterEach, expect, it, vi } from 'vitest';
import { carryOver } from './handoffCarry';
import { readDraft, saveDraft } from './composerDraft';
import * as storage from './recoveryStorage';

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
  await go(); await go();
  expect(readDraft('codex:disk')?.text).toBe('text');
  expect(readDraft('claude:disk')?.text).toBe('text');
  full.mockRestore(); unsaved.mockRestore();
  await go();
  expect(readDraft('codex:disk')?.text).toBe('text');
  expect(readDraft('claude:disk')).toBeUndefined();
});
