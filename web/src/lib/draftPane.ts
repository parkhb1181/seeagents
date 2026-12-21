import type { BoardProvider, LayoutPane, PaneRef } from '../types';
import { saveDraft } from './composerDraft';
import type { PermPicks } from './perm';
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
 * which also held what other sessions left behind: that may let the agent do anything. */
export const draftPicks = (saved: { provider: BoardProvider; picked?: PermPicks } | undefined, provider: BoardProvider) =>
  saved?.provider === provider ? saved.picked : undefined;

/** The folder a draft was opened from; stored, as the draft may open in a window of its own. */
export const setDraftFolder = (id: string, cwd: string) => { saveValue('folder:' + id, cwd); };
export const draftFolder = (id: string) => savedValue<string>('folder:' + id);
