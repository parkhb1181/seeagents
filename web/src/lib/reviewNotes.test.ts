import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { notesPrompt, parseDiff, type LineNote } from './diff';

const store = new Map<string, string>();
let full = false;
vi.mock('./recoveryStorage', () => ({
  savedValue: (name: string) => { const raw = store.get(name); return raw === undefined ? undefined : JSON.parse(raw); },
  newReceiptId: () => crypto.randomUUID(),
  savedValueKey: (name: string) => 'key:' + name,
  isUnsaved: () => full,
  onRecoveryKey: () => () => {},
  saveValue: (name: string, value?: unknown) => { if (full) return false; if (value === undefined) store.delete(name); else store.set(name, JSON.stringify(value)); },
}));

const note = (over: Partial<LineNote> = {}): LineNote => ({ path: 'a.ts', line: 2, removed: false, code: 'const b = 2;', note: 'why 2?', ...over });
const diff = (body: string, start = 1) => parseDiff(`diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -${start},1 +${start},9 @@\n${body}`);
// A fresh module has an empty memory, like the app after a restart.
const load = async () => { vi.resetModules(); return import('./reviewNotes'); };

beforeEach(() => store.clear());
afterEach(() => vi.resetModules());

describe('unsent review notes', () => {
  it('come back after a restart and are forgotten once cleared', async () => {
    const before = await load();
    before.saveNotes('claude:a', new Map([['a.ts:2', note()]]));
    const after = await load();
    expect([...after.readNotes('claude:a')]).toEqual([['a.ts:2', note()]]);
    expect(after.readNotes('codex:b').size).toBe(0);
    after.saveNotes('claude:a', new Map());
    expect((await load()).readNotes('claude:a').size).toBe(0);
  });

  it('move to the session a conversation was handed to, beside its own notes', async () => {
    const m = await load();
    m.saveNotes('claude:a', new Map([['a.ts:2', note()]]));
    m.saveNotes('codex:b', new Map([['b.ts:1', note({ path: 'b.ts', line: 1 })]]));
    m.moveNotes('claude:a', 'codex:b');
    expect(m.readNotes('claude:a').size).toBe(0);
    expect([...m.readNotes('codex:b').keys()].sort()).toEqual(['a.ts:2', 'b.ts:1']);
  });

  it('stay where they are when the other session cannot save them', async () => {
    const m = await load();
    m.saveNotes('claude:a', new Map([['a.ts:2', note()]]));
    full = true;
    try { m.moveNotes('claude:a', 'codex:b'); } finally { full = false; }
    const after = await load();
    expect(after.readNotes('claude:a').size).toBe(1);
    expect(after.readNotes('codex:b').size).toBe(0);
  });

  it('on the same line of both sessions become one note with both texts', async () => {
    const m = await load();
    m.saveNotes('claude:a', new Map([['a.ts:2', note({ note: 'old' })]]));
    m.saveNotes('codex:b', new Map([['a.ts:2', note({ note: 'new' })]]));
    m.moveNotes('claude:a', 'codex:b');
    expect([...m.readNotes('codex:b').values()].map((n) => n.note)).toEqual(['new\n\nold']);
    // Two notes saved for one line by an earlier version: neither is dropped.
    const files = diff(' const a = 1;\n+const b = 2;\n const c = 3;\n');
    const { placed, lost } = m.placeNotes(new Map([['a.ts:2', note({ note: 'x' })], ['a.ts:2#1', note({ note: 'y' })]]), files);
    expect([...placed.values()].map((p) => p.note.note)).toEqual(['x']);
    expect(lost.map((l) => l.note.note)).toEqual(['y']);
  });

  it('follow a change made in another window', async () => {
    const [here, there] = [await load(), await load()];
    here.saveNotes('claude:a', new Map([['a.ts:2', note()]]));
    expect(there.readNotes('claude:a').size).toBe(1);
    here.saveNotes('claude:a', new Map([['a.ts:2', note({ note: 'newer' })]]));
    here.moveNotes('claude:a', 'codex:b');
    there.otherWindowSaved('key:review-notes:claude:a');
    there.moveNotes('claude:a', 'codex:b');
    there.otherWindowSaved('key:review-notes:codex:b');
    expect([...there.readNotes('codex:b').values()].map((n) => n.note)).toEqual(['newer']);
  });

  it('that could not be saved survive a change made in another window', async () => {
    const m = await load();
    full = true;
    try {
      m.saveNotes('claude:a', new Map([['a.ts:2', note()]]));
      m.otherWindowSaved('key:review-notes:claude:a');
      m.otherWindowSaved(null);
      expect(m.readNotes('claude:a').size).toBe(1);
    } finally { full = false; }
  });

  it('a new note on the old line of a moved note keeps both', async () => {
    const { freeKey, placeNotes } = await load();
    const notes = new Map([['a.ts:2', note()]]);
    notes.set(freeKey(notes, 'a.ts:2'), note({ code: 'new2', note: 'and this?' }));
    const { placed, lost } = placeNotes(notes, diff('+new\n+new2\n+const a = 1;\n+const b = 2;\n'));
    expect(lost).toEqual([]);
    expect([placed.get('a.ts:2')?.note.note, placed.get('a.ts:4')?.note.note]).toEqual(['and this?', 'why 2?']);
  });

  it('ignores stored data of another shape', async () => {
    store.set('review-notes:claude:a', '{"x":1}');
    expect((await load()).readNotes('claude:a').size).toBe(0);
  });
});

describe('placing notes in the current diff', () => {
  it('follows the code when lines were added above it', async () => {
    const { placeNotes } = await load();
    const { placed, lost } = placeNotes(new Map([['a.ts:2', note()]]), diff('+new\n+new2\n+const a = 1;\n+const b = 2;\n'));
    expect(lost).toEqual([]);
    expect(placed.get('a.ts:4')).toEqual({ from: 'a.ts:2', note: note({ line: 4 }) });
  });

  it('reports a note whose code was rewritten, instead of showing it on other code', async () => {
    const { placeNotes } = await load();
    const { placed, lost } = placeNotes(new Map([['a.ts:2', note()]]), diff('+const a = 1;\n+const b = 3;\n'));
    expect(placed.size).toBe(0);
    expect(lost.map((l) => l.from)).toEqual(['a.ts:2']);
  });

  it('keeps two notes on identical lines apart and never guesses for blank lines', async () => {
    const { placeNotes } = await load();
    const notes = new Map([
      ['a.ts:1', note({ line: 1, code: 'x();' })],
      ['a.ts:2', note({ line: 2, code: 'x();' })],
      ['a.ts:9', note({ line: 9, code: '' })],
    ]);
    const { placed, lost } = placeNotes(notes, diff('+top\n+x();\n+x();\n+\n'));
    expect([...placed.keys()].sort()).toEqual(['a.ts:2', 'a.ts:3']);
    expect(lost.map((l) => l.from)).toEqual(['a.ts:9']);
  });

  it('does not put a note on a removed line onto an added one', async () => {
    const { placeNotes } = await load();
    const { placed, lost } = placeNotes(new Map([['a.ts:-2', note({ removed: true })]]), diff('+const b = 2;\n'));
    expect(placed.size).toBe(0);
    expect(lost).toHaveLength(1);
  });

  it('tells the agent when the noted line has changed since', () => {
    expect(notesPrompt([note({ outdated: true })], 'Fix:')).toContain('a.ts:2 (line changed since this note)');
  });
});
