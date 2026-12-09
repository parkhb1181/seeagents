import type { BoardProvider, LayoutPane, PaneRef } from '../types';
import { saveDraft } from './composerDraft';
import { newReceiptId, saveValue } from './recoveryStorage';

// A workspace tab can exist before a provider issues a session id. The colon
// keeps this local id outside the format accepted by the session send routes.
export const isDraftPane = (pane: LayoutPane) => pane.provider !== 'terminal' && pane.id.startsWith('draft:');
export function newDraftPane(provider: BoardProvider): PaneRef {
  return { provider, id: 'draft:' + newReceiptId() };
}

export function clearNewSessionDraft(id: string) {
  saveDraft(id, '', []);
  saveValue('options:' + id);
}
