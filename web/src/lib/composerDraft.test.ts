import { describe, expect, it, vi } from 'vitest';
import { freshInsert, readDraft, saveDraft } from './composerDraft';

describe('composer drafts', () => {
  it('keeps a draft and its uploaded images per session until it is emptied', () => {
    const uploaded = { id: 1, path: '/tmp/a.png', preview: 'data:a' };
    const pending = { id: 2, path: '', preview: '' };
    saveDraft('claude:a', 'half written', [uploaded, pending]);
    saveDraft('codex:b', 'other', []);
    expect(readDraft('claude:a')).toEqual({ text: 'half written', images: [uploaded] });
    expect(readDraft('codex:b')?.text).toBe('other');

    saveDraft('claude:a', '', [uploaded]);
    expect(readDraft('claude:a')).toEqual({ text: '', images: [uploaded] });
    saveDraft('claude:a', '', [pending]);
    expect(readDraft('claude:a')).toBeUndefined();
    expect(readDraft('codex:b')?.text).toBe('other');
  });

  it('runs a composer insert once, not again when the composer mounts anew', () => {
    // Mounted with the pane's last insert (seq 3) already handled by the previous composer.
    expect(freshInsert(3, 3)).toBe(false);
    expect(freshInsert(4, 3)).toBe(true);
    expect(freshInsert(1, undefined)).toBe(true);
    expect(freshInsert(undefined, undefined)).toBe(false);
  });
});

it('keeps the saved copy when the session it moves to cannot save it', async () => {
  const storage = await import('./recoveryStorage');
  const { moveDraft, readDraft, saveDraft } = await import('./composerDraft');
  saveDraft('claude:full', 'long text', []);
  const write = vi.spyOn(storage, 'saveValue').mockReturnValue(false);
  try { moveDraft('claude:full', 'codex:full'); } finally { write.mockRestore(); }
  expect(readDraft('codex:full')?.text).toBe('long text');
  expect(readDraft('claude:full')?.text).toBe('long text');
});

it('goes on in the session a conversation was handed to', async () => {
  const { moveDraft, readDraft, saveDraft } = await import('./composerDraft');
  const image = (path: string) => ({ id: 1, path, preview: '' });
  saveDraft('claude:old', 'and also this', [image('/a.png')]);
  saveDraft('codex:new', 'first', [image('/b.png')]);
  moveDraft('claude:old', 'codex:new');
  expect(readDraft('claude:old')).toBeUndefined();
  expect(readDraft('codex:new')).toEqual({ text: 'first\n\nand also this', images: [image('/b.png'), { ...image('/a.png'), id: 2 }] });
  saveDraft('claude:typed', '/handoff codex', []);
  moveDraft('claude:typed', 'codex:other');
  expect(readDraft('codex:other')).toBeUndefined();
});
