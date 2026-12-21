import type { PaneRef } from '../types';
import { moveDraft, readDraft } from './composerDraft';
import { isUnsaved, savedValue, saveValue } from './recoveryStorage';
import { moveNotes, readNotes } from './reviewNotes';
import { confirmedQueued, toCarry, handedOff, moveQueued, queueEntries, saveDraftMode, savedDraftMode } from './sessionQueue';
import { sessionKey } from './status';

/**
 * After a handoff: what was waiting in the session a conversation left goes on in the one
 * it moved to. An item that cannot move yet (storage full, another window sending it) stays
 * saved where it is. Returns how many still wait there, so the caller can try again.
 */
export async function carryOver(from: PaneRef, to: PaneRef, cwd?: string | null): Promise<number> {
  const [source, target] = [sessionKey(from), sessionKey(to)];
  const asked = confirmedQueued(source, to.provider);
  await moveQueued(source, target, (work, id) => handedOff(work, to, cwd, asked.has(id)));
  moveNotes(source, target);
  const draftLeft = carryDraft(from, to) ? 0 : 1;
  return queueEntries(source).filter(toCarry).length + readNotes(source).size + draftLeft;
}

/** Drafts that could not be saved in the other session yet, with their mode: there they are
 * already shown, so they would look like ones written there. */
const waiting = new Map<string, { text: string; mode?: 'new' | 'fork' }>();

/** The draft alone (`moveDraft`), with its `/new` or `/fork` unless something is written in
 * the other session already. */
export function carryDraft(from: PaneRef, to: PaneRef): boolean {
  const [source, target] = [sessionKey(from), sessionKey(to)];
  const draft = readDraft(source);
  const picked = savedDraftMode(source);
  const before = waiting.get(source);
  const again = before !== undefined && before.text === draft?.text;
  const mode = again ? before.mode
    : picked && draft && !readDraft(target) && !(picked === 'fork' && to.provider === 'antigravity') ? picked : undefined;
  // Tried again: the other session has them since, and what was sent or picked there stays.
  const write = (name: string, save: () => void) => { if (!again || isUnsaved(name + target)) save(); };
  // First: closed in between, the draft must not turn up there without it.
  if (mode) write('draft-mode:', () => saveDraftMode(target, mode));
  // Each provider names its permissions differently: only the same one takes them along.
  if (mode === 'new') write('draft-permission:', () => saveValue('draft-permission:' + target, from.provider === to.provider ? savedValue('draft-permission:' + source) : undefined));
  const moved = moveDraft(source, target, mode);
  if (moved) waiting.delete(source);
  else if (draft) waiting.set(source, { text: draft.text, mode });
  if (picked && moved) {
    saveValue('draft-permission:' + source);
    saveDraftMode(source, null);
  }
  return moved;
}
