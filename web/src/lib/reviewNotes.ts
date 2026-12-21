/** Line notes of the review pane: kept until sent, across restarts and handoffs. */
import { useCallback, useState, type Dispatch, type SetStateAction } from 'react';
import type { DiffFile, DiffLine, LineNote } from './diff';
import { savedValue, saveValue } from './recoveryStorage';

export type ReviewNotes = Map<string, LineNote>;

export const noteKey = (path: string, l: DiffLine) => `${path}:${l.kind === 'del' ? `-${l.old}` : l.new}`;

const kept = new Map<string, ReviewNotes>();
const slot = (session: string) => 'review-notes:' + session;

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
}

/** After a handoff: unsent notes go on in the session the conversation moved to. */
export function moveNotes(from: string, to: string): void {
  const notes = readNotes(from);
  if (!notes.size || from === to) return;
  saveNotes(to, new Map([...readNotes(to), ...notes]));
  saveNotes(from, new Map());
}

/** The unsent notes of `session`; every change is saved at once. */
export function useReviewNotes(session: string): [ReviewNotes, Dispatch<SetStateAction<ReviewNotes>>] {
  const [state, setState] = useState(() => ({ session, notes: readNotes(session) }));
  const notes = state.session === session ? state.notes : readNotes(session);
  const setNotes = useCallback((next: SetStateAction<ReviewNotes>) => {
    const value = typeof next === 'function' ? next(readNotes(session)) : next;
    saveNotes(session, value);
    setState({ session, notes: value });
  }, [session]);
  return [notes, setNotes];
}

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
    if (same) placed.set(noteKey(note.path, same), { from, note });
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

const lineNo = (l: DiffLine) => (l.kind === 'del' ? l.old : l.new) ?? 0;
