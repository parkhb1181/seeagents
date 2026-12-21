import type { PaneRef } from '../types';
import { moveDraft, readDraft } from './composerDraft';
import { savedValue, saveValue } from './recoveryStorage';
import { moveNotes, readNotes } from './reviewNotes';
import { confirmedQueued, handedOff, moveQueued, queueEntries, saveDraftMode, savedDraftMode } from './sessionQueue';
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
  return queueEntries(source).filter(entry => entry.phase === 'waiting').length + readNotes(source).size + draftLeft;
}

/** The mode of a draft that could not be saved in the other session yet: there it is
 * already shown, so it would look like one written there. */
const modes = new Map<string, 'new' | 'fork'>();

/** The draft alone (`moveDraft`), with its `/new` or `/fork` unless something is written in
 * the other session already. */
export function carryDraft(from: PaneRef, to: PaneRef): boolean {
  const [source, target] = [sessionKey(from), sessionKey(to)];
  const picked = savedDraftMode(source);
  const mode = modes.get(source) ?? (picked && readDraft(source) && !readDraft(target) && !(picked === 'fork' && to.provider === 'antigravity') ? picked : undefined);
  // First: closed in between, the draft must not turn up there without it.
  if (mode) saveDraftMode(target, mode);
  const moved = moveDraft(source, target, mode);
  if (moved) modes.delete(source);
  else if (mode) modes.set(source, mode);
  if (picked && moved) {
    if (mode) saveDraftMode(target, mode);
    // Each provider names its permissions differently: only the same one takes them along.
    const permission = savedValue('draft-permission:' + source);
    if (mode === 'new' && permission && from.provider === to.provider) saveValue('draft-permission:' + target, permission);
    saveValue('draft-permission:' + source);
    saveDraftMode(source, null);
  }
  return moved;
}
