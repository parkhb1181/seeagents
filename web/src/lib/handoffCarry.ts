import type { PaneRef } from '../types';
import { moveDraft } from './composerDraft';
import { moveNotes, readNotes } from './reviewNotes';
import { confirmedQueued, handedOff, moveQueued, queueEntries } from './sessionQueue';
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
  const draftLeft = moveDraft(source, target) ? 0 : 1;
  return queueEntries(source).filter(entry => entry.phase === 'waiting').length + readNotes(source).size + draftLeft;
}
