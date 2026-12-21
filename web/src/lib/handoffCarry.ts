import type { PaneRef } from '../types';
import { moveDraft } from './composerDraft';
import { moveNotes, readNotes } from './reviewNotes';
import { handedOff, moveQueued, queueEntries } from './sessionQueue';
import { sessionKey } from './status';

/**
 * After a handoff: what was waiting in the session a conversation left goes on in the one
 * it moved to. An item that cannot move yet (storage full, another window sending it) stays
 * saved where it is. Returns how many still wait there, so the caller can try again.
 */
export async function carryOver(from: PaneRef, to: PaneRef, cwd?: string | null): Promise<number> {
  const [source, target] = [sessionKey(from), sessionKey(to)];
  await moveQueued(source, target, work => handedOff(work, to, cwd));
  moveNotes(source, target);
  moveDraft(source, target);
  return queueEntries(source).filter(entry => entry.phase === 'waiting').length + readNotes(source).size;
}
