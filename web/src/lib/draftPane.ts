import type { BoardProvider, LayoutPane, PaneRef } from '../types';
import { saveDraft } from './composerDraft';
import type { DraftPicks, PermPicks } from './perm';
import { newReceiptId, savedValue, saveValue } from './recoveryStorage';

// A workspace tab can exist before a provider issues a session id. The colon
// keeps this local id outside the format accepted by the session send routes.
export const isDraftPane = (pane: LayoutPane) => pane.provider !== 'terminal' && pane.id.startsWith('draft:');
export function newDraftPane(provider: BoardProvider): PaneRef {
  return { provider, id: 'draft:' + newReceiptId() };
}

export function clearNewSessionDraft(id: string) {
  saveDraft(id, '', []);
  saveValue('options:' + id);
  saveValue('folder:' + id);
}

/** What was picked for this draft. A draft of an earlier version has `permissions` instead,
 * which also held what other sessions left behind: that counts as remembered, so it never
 * lets the agent do anything, and what other sessions pick now does not loosen it. */
export function draftPicks(saved: { provider: BoardProvider; picked?: PermPicks; permissions?: PermPicks } | undefined, provider: BoardProvider): DraftPicks | undefined {
  if (saved?.provider !== provider) return undefined;
  if (saved.picked) return { picked: saved.picked };
  return saved.permissions ? { inherited: saved.permissions } : undefined;
}

/** The folder a draft was opened from; stored, as the draft may open in a window of its own. */
export const setDraftFolder = (id: string, cwd: string) => { saveValue('folder:' + id, cwd); };
export const draftFolder = (id: string) => savedValue<string>('folder:' + id);
