/** Line notes of the review pane: kept until sent, across restarts and handoffs. */
import { useCallback, useEffect, useState, type Dispatch, type SetStateAction } from 'react';
import type { PushTarget } from '../types';
import type { DiffFile, DiffLine, LineNote } from './diff';
import { isUnsaved, newReceiptId, onRecoveryKey, savedValue, savedValueKey, saveValue } from './recoveryStorage';

export type ReviewNotes = Map<string, LineNote>;

export const noteKey = (path: string, l: DiffLine) => `${path}:${l.kind === 'del' ? `-${l.old}` : l.new}`;

/**
 * Where to store a note: a note that moved with its code still has the key of its old
 * line, and a new note on that line must not replace it.
 */
export const freeKey = (notes: ReviewNotes, key: string) => (notes.has(key) ? `${key}#${newReceiptId()}` : key);

const kept = new Map<string, ReviewNotes>();
const watchers = new Map<string, Set<() => void>>();
const slot = (session: string) => 'review-notes:' + session;

// Another window changed, sent or moved a session's notes: this one must not go on with,
// or move, its older copy.
export function otherWindowSaved(key: string | null): void {
  for (const session of new Set([...kept.keys(), ...watchers.keys()])) {
    if (key !== null && savedValueKey(slot(session)) !== key) continue;
    // Notes that could not be saved are nowhere else.
    if (isUnsaved(slot(session))) continue;
    kept.delete(session);
    for (const refresh of watchers.get(session) ?? []) refresh();
  }
}
if (typeof window !== 'undefined') window.addEventListener('storage', e => otherWindowSaved(e.key));

export function readNotes(session: string): ReviewNotes {
  const current = kept.get(session);
  if (current) return current;
  const saved = savedValue<[string, LineNote][]>(slot(session));
  if (!Array.isArray(saved)) return new Map();
  const notes = new Map(saved);
  kept.set(session, notes);
  return notes;
}

export function saveNotes(session: string, notes: ReviewNotes): void {
  if (notes.size) kept.set(session, notes);
  else kept.delete(session);
  saveValue(slot(session), notes.size ? [...notes] : undefined);
  for (const refresh of watchers.get(session) ?? []) refresh();
}

function joinNotes(there: ReviewNotes, notes: ReviewNotes): ReviewNotes {
  const all = new Map(there);
  for (const [key, note] of notes) {
    // The same line has a note there already: one note with both texts.
    const at = [...all].find(([, n]) => n.path === note.path && n.line === note.line && n.removed === note.removed && n.code === note.code);
    if (!at) all.set(freeKey(all, key), note);
    else if (!at[1].note.split('\n\n').includes(note.note)) all.set(at[0], { ...at[1], note: `${at[1].note}\n\n${note.note}` });
  }
  return all;
}

// The key came after the app opened: notes made meanwhile join the saved ones.
onRecoveryKey(() => {
  for (const session of new Set([...kept.keys(), ...watchers.keys()])) {
    const made = kept.get(session);
    if (made && !isUnsaved(slot(session))) continue;
    kept.delete(session);
    if (made) saveNotes(session, joinNotes(readNotes(session), made));
    else for (const refresh of watchers.get(session) ?? []) refresh();
  }
});

/** After a handoff: unsent notes go on in the session the conversation moved to. */
export function moveNotes(from: string, to: string): void {
  const notes = readNotes(from);
  if (!notes.size || from === to) return;
  const all = joinNotes(readNotes(to), notes);
  // Not saved there (storage full): they stay where they are safe.
  if (saveValue(slot(to), [...all]) === false) return;
  saveNotes(to, all);
  saveNotes(from, new Map());
}

/** The unsent notes of `session`; every change is saved at once. */
export function useReviewNotes(session: string): [ReviewNotes, Dispatch<SetStateAction<ReviewNotes>>] {
  const [state, setState] = useState(() => ({ session, notes: readNotes(session) }));
  const notes = state.session === session ? state.notes : readNotes(session);
  // Notes can arrive from the session this conversation was handed over from.
  useEffect(() => {
    const refresh = () => setState({ session, notes: readNotes(session) });
    const set = watchers.get(session) ?? new Set();
    watchers.set(session, set.add(refresh));
    refresh();
    return () => { set.delete(refresh); if (!set.size) watchers.delete(session); };
  }, [session]);
  const setNotes = useCallback((next: SetStateAction<ReviewNotes>) => {
    const value = typeof next === 'function' ? next(readNotes(session)) : next;
    saveNotes(session, value);
    setState({ session, notes: value });
  }, [session]);
  return [notes, setNotes];
}

/**
 * The open note editor: folding a file, switching the layout, a new diff or closing the
 * review remounts it. `left` is how the last one was left; the focus is taken again only
 * from there.
 */
export interface Typing { text?: string; left?: { focused: boolean; start: number; end: number } }

/** What is being written in a review and was not saved or sent yet, and what its git bar does. */
export interface ReviewDraft {
  commitMsg: string;
  prTitle: string;
  prBody: string;
  prForm: boolean;
  /** A draft the agent was asked for. */
  asked: { kind: 'commit' | 'pr'; tag: string } | null;
  /** The note being written: its line, and the key it is stored under ('' for a new one). */
  editing: { from: string; note: LineNote; typing: Typing } | null;
  /** An operation of the git bar runs. */
  busy: boolean;
  /** How the last one ended. */
  msg: { ok: boolean; text: string; said?: string } | null;
  /** What is asked about is what is sent: the server refuses when it changed meanwhile. */
  confirm: { kind: 'push' | 'pr'; to: PushTarget } | null;
  /** How many operations that can change the repository have ended. */
  done: number;
}

/**
 * Holds a `ReviewDraft` outside the review, which is gone while it is closed. Only what
 * reads a changed value renders again: typing must not draw the pane or the diff.
 */
export function reviewDraft() {
  let draft: ReviewDraft = {
    commitMsg: '', prTitle: '', prBody: '', prForm: false, asked: null, editing: null,
    busy: false, msg: null, confirm: null, done: 0,
  };
  const watching = new Set<() => void>();
  return {
    get: () => draft,
    set: (part: Partial<ReviewDraft>) => {
      draft = { ...draft, ...part };
      for (const refresh of watching) refresh();
    },
    subscribe: (refresh: () => void) => {
      watching.add(refresh);
      return () => { watching.delete(refresh); };
    },
  };
}
export type ReviewDraftStore = ReturnType<typeof reviewDraft>;

export interface PlacedNotes {
  /** Key of the line a note is shown on now -> the note, and the key it is stored under. */
  placed: Map<string, { from: string; note: LineNote }>;
  /** Notes whose line is no longer in the diff. */
  lost: { from: string; note: LineNote }[];
}

/**
 * Finds each note's line in the current diff. Edits above a line change its number, so a
 * note follows its code to the nearest line with the same text; when that text is gone
 * the note is reported as lost instead of sitting on unrelated code.
 */
export function placeNotes(notes: ReviewNotes, files: DiffFile[]): PlacedNotes {
  const placed: PlacedNotes['placed'] = new Map();
  const lost: PlacedNotes['lost'] = [];
  const moved: [string, LineNote, DiffLine[]][] = [];
  for (const [from, note] of notes) {
    const lines = (files.find((f) => f.path === note.path)?.hunks ?? [])
      .flatMap((h) => h.lines)
      .filter((l) => (l.kind === 'del') === note.removed && l.text === note.code);
    const same = lines.find((l) => lineNo(l) === note.line);
    // A line shows one note: a second one on it is listed, never dropped.
    if (same && placed.has(noteKey(note.path, same))) lost.push({ from, note });
    else if (same) placed.set(noteKey(note.path, same), { from, note });
    else moved.push([from, note, lines]);
  }
  for (const [from, note, lines] of moved) {
    // A blank line matches any other blank line: that says nothing about where it went.
    const near = !note.code.trim() ? undefined : lines
      .filter((l) => !placed.has(noteKey(note.path, l)))
      .sort((a, b) => Math.abs(lineNo(a) - note.line) - Math.abs(lineNo(b) - note.line))[0];
    if (near) placed.set(noteKey(note.path, near), { from, note: { ...note, line: lineNo(near) } });
    else lost.push({ from, note });
  }
  return { placed, lost };
}

/** A line of the diff as a note names it. */
export const lineNote = (path: string, l: DiffLine, note = ''): LineNote =>
  ({ path, line: lineNo(l), removed: l.kind === 'del', code: l.text, note });

/** The key of the line in the current diff that `note` is about, if it is still there. */
export const followLine = (note: LineNote, files: DiffFile[]): string | undefined =>
  placeNotes(new Map([['', note]]), files).placed.keys().next().value;

const lineNo = (l: DiffLine) => (l.kind === 'del' ? l.old : l.new) ?? 0;
