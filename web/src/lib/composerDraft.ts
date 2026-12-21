import { isUnsaved, savedValue, saveValue } from './recoveryStorage';
/** An image attached to a draft: uploaded once `path` is set; `preview` is its data URL. */
export interface DraftImage {
  id: number;
  path: string;
  preview: string;
}

export interface ComposerDraft {
  text: string;
  images: DraftImage[];
}

// Keep full previews only while the window is open. Uploaded files can be read again by name.
const drafts = new Map<string, ComposerDraft>();

/**
 * The unsent draft of session `key`. Opening another session in the pane unmounts its
 * composer; the draft and its attachments come back when the session is shown again.
 */
export function readDraft(key: string): ComposerDraft | undefined {
  const current = drafts.get(key);
  if (current) return current;
  const saved = savedValue<ComposerDraft>('draft:' + key);
  if (saved) drafts.set(key, saved);
  return saved;
}

/**
 * Remember the draft of session `key`; an empty one (sent or cleared) is forgotten.
 * `false`: it is only in memory (storage full).
 */
export function saveDraft(key: string, text: string, images: DraftImage[]): boolean {
  // An upload still in flight has no path yet: it cannot come back.
  const kept = images.filter((image) => image.path);
  const slot = 'draft:' + key;
  if (!text && !kept.length) {
    if (drafts.delete(key)) return saveValue(slot) !== false;
    return true;
  } else {
    const old = drafts.get(key);
    if (old?.text === text && old.images.length === kept.length && kept.every((img,i) => img === old.images[i]) && !isUnsaved(slot)) return true;
    drafts.set(key, { text, images: kept });
    return saveValue(slot, { text, images: kept.map(({ id, path }) => ({ id, path, preview: '' })) }) !== false;
  }
}

/**
 * After a handoff: what was being written goes on in the session the conversation moved
 * to, behind anything already written there. Call it before that session's composer opens.
 */
export function moveDraft(from: string, to: string) {
  const draft = readDraft(from);
  // `/handoff …` itself is what was typed to get here.
  if (!draft || from === to || /^\s*\/handoff\b/.test(draft.text)) return;
  const there = readDraft(to);
  const text = [there?.text, draft.text].filter(part => part?.trim()).join('\n\n');
  const images = [...(there?.images ?? []), ...draft.images].map((image, i) => ({ ...image, id: i + 1 }));
  // Not saved there (storage full): shown there, but the saved copy stays where it is.
  if (saveDraft(to, text, images)) saveDraft(from, '', []);
}

/**
 * Whether a composer insert still has to run. The pane keeps its last insert; a composer
 * mounted again (session briefly missing from the board, …) must not repeat it — a
 * "send again" would otherwise go out a second time without the user asking.
 */
export function freshInsert(seq: number | undefined, handled: number | undefined): seq is number {
  return seq !== undefined && seq !== handled;
}
