import { describe, expect, it } from 'vitest';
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
