import { isUnsaved, newReceiptId, savedValue, savedValueKey, saveValue } from './recoveryStorage';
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

/** What is stored. `moved`: the part a handoff just put behind it, for a composer that has
 * the draft open in another window. */
interface SavedDraft extends ComposerDraft { moved?: ComposerDraft & { id: string; from?: string } }

const slotOf = (key: string) => 'draft:' + key;
const sameDraft = (a: ComposerDraft, b: ComposerDraft) => a.text === b.text
  && a.images.length === b.images.length && a.images.every((image, i) => image.path === b.images[i].path);
const withoutPreviews = (images: DraftImage[]) => images.map(({ id, path }) => ({ id, path, preview: '' }));
export const joinDraft = (...parts: (string | undefined)[]) => parts.filter(part => part?.trim()).join('\n\n');

/**
 * The unsent draft of session `key`. Opening another session in the pane unmounts its
 * composer; the draft and its attachments come back when the session is shown again.
 */
export function readDraft(key: string): ComposerDraft | undefined {
  const current = drafts.get(key);
  // Not stored: this window has the only copy.
  if (current && (isUnsaved(slotOf(key)) || !savedValueKey(slotOf(key)))) return current;
  // Another window may have changed, sent or moved it since.
  const saved = savedValue<SavedDraft>(slotOf(key));
  if (!saved) { drafts.delete(key); return; }
  if (current && sameDraft(current, saved)) return current;
  const draft = { text: saved.text, images: saved.images };
  drafts.set(key, draft);
  return draft;
}

/**
 * Remember the draft of session `key`; an empty one (sent or cleared) is forgotten.
 * `false`: it is only in memory (storage full).
 */
export function saveDraft(key: string, text: string, images: DraftImage[], moved?: ComposerDraft & { from: string }): boolean {
  // An upload still in flight has no path yet: it cannot come back.
  const kept = images.filter((image) => image.path);
  const slot = slotOf(key);
  if (!text && !kept.length) {
    if (drafts.delete(key)) return saveValue(slot) !== false;
    return true;
  } else {
    const old = drafts.get(key);
    if (old?.text === text && old.images.length === kept.length && kept.every((img,i) => img === old.images[i]) && !isUnsaved(slot)) return true;
    drafts.set(key, { text, images: kept });
    const saved: SavedDraft = { text, images: withoutPreviews(kept) };
    if (moved) saved.moved = { id: newReceiptId(), from: moved.from, text: moved.text, images: withoutPreviews(moved.images) };
    return saveValue(slot, saved) !== false;
  }
}

type AddDraft = (draft: ComposerDraft) => void;
const composers = new Map<string, AddDraft>();

/** An open composer of session `key`: `add` puts a draft a handoff brings behind its text. */
export function watchDraft(key: string, add: AddDraft): () => void {
  composers.set(key, add);
  let last: string | undefined;
  const changed = (e: StorageEvent) => {
    if (!e.key || e.key !== savedValueKey(slotOf(key))) return;
    const moved = savedValue<SavedDraft>(slotOf(key))?.moved;
    if (!moved || moved.id === last) return;
    last = moved.id;
    add(moved);
  };
  window.addEventListener('storage', changed);
  return () => {
    window.removeEventListener('storage', changed);
    if (composers.get(key) === add) composers.delete(key);
  };
}

/** Run by the shell, not sent to the agent. */
const isShell = (draft: ComposerDraft) => draft.text.startsWith('!');

/** Drafts already shown in the new session, which could not be saved there. */
const carried = new Map<string, ComposerDraft>();

/**
 * After a handoff: what was being written goes on in the session the conversation moved
 * to, behind anything already written there. Only one window finds it still there.
 * `false`: a saved copy is still in the first session, to be tried again. So is one that
 * would join a shell command, or be one behind other text, until the composer is empty.
 */
export function moveDraft(from: string, to: string): boolean {
  const draft = readDraft(from);
  // `/handoff …` itself is what was typed to get here.
  if (!draft || from === to || /^\s*\/handoff\b/.test(draft.text)) return true;
  const there = readDraft(to);
  const before = carried.get(from);
  if (before && sameDraft(before, draft)) {
    // Not a second time: only its old copy goes, once the new one is safe (or was sent).
    if (there && !saveDraft(to, there.text, there.images)) return false;
    carried.delete(from);
    saveDraft(from, '', []);
    return true;
  }
  // Closed between the two writes below: it is there already.
  const arrived = savedValue<SavedDraft>(slotOf(to))?.moved;
  if (arrived?.from === from && sameDraft(arrived, draft)) { saveDraft(from, '', []); return true; }
  if (there?.text.trim() && draft.text.trim() && (isShell(there) || isShell(draft))) return false;
  const images = [...(there?.images ?? []), ...draft.images].map((image, i) => ({ ...image, id: i + 1 }));
  // Not saved there (storage full): shown there, but the saved copy stays where it is.
  const saved = saveDraft(to, joinDraft(there?.text, draft.text), images, { ...draft, from });
  if (saved) saveDraft(from, '', []);
  else carried.set(from, draft);
  composers.get(to)?.(draft);
  return saved;
}

/**
 * Whether a composer insert still has to run. The pane keeps its last insert; a composer
 * mounted again (session briefly missing from the board, …) must not repeat it — a
 * "send again" would otherwise go out a second time without the user asking.
 */
export function freshInsert(seq: number | undefined, handled: number | undefined): seq is number {
  return seq !== undefined && seq !== handled;
}
