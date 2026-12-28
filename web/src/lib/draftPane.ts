import type { BoardProvider, LayoutPane, PaneRef } from '../types';
import { forgetUploads, readDraft, saveDraft, uploading, type ComposerDraft } from './composerDraft';
import { phoneMode } from './phone';
import type { DraftPicks, PermPicks } from './perm';
import { newReceiptId, savedValue, saveValue } from './recoveryStorage';

// A workspace tab can exist before a provider issues a session id. The colon
// keeps this local id outside the format accepted by the session send routes.
export const isDraftPane = (pane: LayoutPane) => pane.provider !== 'terminal' && pane.id.startsWith('draft:');
export function newDraftPane(provider: BoardProvider): PaneRef {
  return { provider, id: 'draft:' + newReceiptId() };
}

// Recovery storage is scoped to the phone's pairing with this desktop.
const PHONE_DRAFT = 'phone:new-session';
export function phoneDraftPane(provider: BoardProvider): PaneRef {
  return savedValue<PaneRef>(PHONE_DRAFT) ?? newDraftPane(provider);
}

export function rememberPhoneDraft(id: string, provider: BoardProvider) {
  saveValue(PHONE_DRAFT, { id, provider });
}

export function clearNewSessionDraft(id: string) {
  if (phoneMode() && savedValue<PaneRef>(PHONE_DRAFT)?.id === id) saveValue(PHONE_DRAFT);
  forgetUploads(id);
  saveDraft(id, '', []);
  saveValue('options:' + id);
  saveValue('folder:' + id);
}

export interface StartResult { open?: LayoutPane; started?: boolean; error?: string }
/** Drafts whose session or worktree is being made. */
export const starts = new Map<string, { finish?: (result: StartResult) => void }>();

/** Whether taking this new session off the screen would lose something: what was written or
 * attached, a start under way, or the worktree made for it. */
export function draftHasWork(id: string): boolean {
  const draft = readDraft(id);
  return Boolean(draft?.text.trim() || draft?.images.length) || starts.has(id) || uploading(id)
    || Boolean(savedValue<{ created?: unknown }>('options:' + id)?.created);
}

// Recovery appends text with joinMoved and can renumber images. Match each sent path once.
export function finishNewSessionDraft(id: string, sent: ComposerDraft) {
  const current = readDraft(id);
  if (current) {
    let { text } = current;
    const prefix = (sent.text.startsWith('!') ? '\n' : '') + sent.text + '\n\n';
    if (text === sent.text) text = '';
    else if (sent.text.trim() && text.startsWith(prefix)) text = text.slice(prefix.length);
    const images = [...current.images];
    for (const image of sent.images) {
      const at = images.findIndex(i => i.path === image.path);
      if (at >= 0) images.splice(at, 1);
    }
    if (text.trim() || images.length) {
      saveDraft(id, text, images);
      return true;
    }
  }
  clearNewSessionDraft(id);
  return false;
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
