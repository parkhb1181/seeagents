import { isUnsaved, newReceiptId, onRecoveryKey, savedValue, savedValueKey, saveValue } from './recoveryStorage';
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

/** Names this window in what it stores. */
const ME = newReceiptId();
/** Drafts written in this window since its box began to show them. In any other a box only
 * shows what another window wrote. */
const edited = new Set<string>();
/** What each draft read when this window's box began to show it. */
const loaded = new Map<string, string>();
/** What this window's box holds, also when another window has stored something newer. */
const own = new Map<string, ComposerDraft>();

/** A draft one window sent or cleared, as it was there. */
interface Cleared { key: string; text: string; from?: string; images: string[] }
let channel: BroadcastChannel | undefined;
/** Tells the other windows, which may show the same draft. */
function cleared(): BroadcastChannel | undefined {
  return channel ??= typeof BroadcastChannel === 'undefined' ? undefined : new BroadcastChannel('seeagents-draft-cleared');
}

/** `mode`: `/new` or `/fork` was picked for it. */
export type MovedDraft = ComposerDraft & { mode?: 'new' | 'fork' };

type Arrival = MovedDraft & { id: string; from?: string; at?: number };
/** What is stored. `moved`: the parts handoffs just put behind it, for a composer that has
 * the draft open in another window. `by`: the window that wrote it (`ME`). */
interface SavedDraft extends ComposerDraft { moved?: Arrival | Arrival[]; by?: string }
/** Arrivals this window already shows. */
const shown = new Set<string>();
/** Kept while something is written over the draft, until every window had time to look. */
const ARRIVAL_MS = 10_000;
const arrivals = (key: string): Arrival[] => [savedValue<SavedDraft>(slotOf(key))?.moved ?? []].flat();

const slotOf = (key: string) => 'draft:' + key;
export const sameDraft = (a: ComposerDraft, b: ComposerDraft) => a.text === b.text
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
  // A box that is open goes on showing what it has, and that is not what is stored.
  if (composers.has(key)) return draft;
  drafts.set(key, draft);
  loaded.set(key, draft.text);
  edited.delete(key);
  own.set(key, draft);
  return draft;
}

const tellCleared = (key: string, text: string, images: DraftImage[]) =>
  cleared()?.postMessage({ key, text, from: loaded.get(key), images: images.map(image => image.path) } satisfies Cleared);

/** The images of `saved` that are not among `mine`: another window attached them. */
const othersIn = (saved: DraftImage[], mine: DraftImage[]) => saved.filter(image => !mine.some(m => m.path === image.path));

/** The draft of `key` was sent with this text and these images. What another window has
 * attached to it meanwhile was not, and stays. */
export function draftSent(key: string, text: string, images: DraftImage[]) {
  const mine = own.get(key);
  const saved = readDraft(key);
  if (!saved || saved.text !== text) return;
  const left = othersIn(saved.images, images);
  if (othersIn(left, mine?.images ?? []).length) {
    // As this window had it: the empty box saved next leaves the stored one alone.
    own.set(key, { text, images });
    saveDraft(key, '', []);
    saveValue(slotOf(key), { by: 'other', text: '', images: withoutPreviews(left) });
  } else {
    saveDraft(key, '', left);
    // Attached here while it was on its way: the draft is not empty, but what was sent is gone.
    if (left.length) tellCleared(key, text, images);
  }
}

/**
 * Remember the draft of session `key`; an empty one (sent or cleared) is forgotten.
 * `false`: it is only in memory (storage full).
 */
export function saveDraft(key: string, text: string, images: DraftImage[], moved?: MovedDraft & { from: string }): boolean {
  // An upload still in flight has no path yet: it cannot come back.
  const kept = images.filter((image) => image.path);
  const slot = slotOf(key);
  if (!text && !kept.length) {
    const old = own.get(key) ?? (composers.has(key) ? undefined : drafts.get(key));
    if (!old) return true;
    // Last: a window that keeps its own text stores it again, after this one is gone.
    const tell = () => tellCleared(key, old.text, old.images);
    // Another window stored something newer: that one is not what was sent here.
    const saved = savedValue<SavedDraft>(slot);
    if (saved && !isUnsaved(slot) && ((saved.by !== ME && saved.text !== old.text) || othersIn(saved.images, old.images).length)) {
      for (const kept of [drafts, edited, own]) kept.delete(key);
      tell();
      loaded.delete(key);
      return true;
    }
    edited.delete(key);
    own.delete(key);
    const gone = !drafts.delete(key) || saveValue(slot) !== false;
    tell();
    loaded.delete(key);
    return gone;
  } else {
    const old = drafts.get(key);
    drafts.set(key, { text, images: kept });
    own.set(key, { text, images: kept });
    // A composer makes its own objects of the images a handoff brings.
    if (old && sameDraft(old, { text, images: kept }) && !isUnsaved(slot)) return true;
    // Only images went from it here (sent with a command typed over it): no reason to
    // write over what another window has stored since.
    const stored = !moved && old?.text === text && kept.every(image => old.images.some(o => o.path === image.path))
      ? savedValue<SavedDraft>(slot) : undefined;
    if (stored && stored.by !== ME && stored.text !== text && !isUnsaved(slot)) return true;
    edited.add(key);
    const saved: SavedDraft = { by: ME, text, images: withoutPreviews(kept) };
    const now = Date.now();
    const recent = arrivals(key).filter(({ at }) => at !== undefined && now - at < ARRIVAL_MS);
    if (recent.length) saved.moved = recent;
    if (moved) {
      const id = newReceiptId();
      shown.add(id);
      // Several can come before the other window looks.
      saved.moved = [...recent.slice(-7), { id, at: now, from: moved.from, mode: moved.mode, text: moved.text, images: withoutPreviews(moved.images) }];
    }
    return saveValue(slot, saved) !== false;
  }
}

/** Uploads under way, by draft: they have no path yet, so the saved draft cannot hold them. */
const uploads = new Map<string, number>();
const receivers = new Map<string, (image: DraftImage) => void>();
export const uploading = (key: string) => uploads.has(key);
export const forgetUploads = (key: string) => { uploads.delete(key); };
export const uploadStarted = (key: string) => { uploads.set(key, (uploads.get(key) ?? 0) + 1); };
/** `false`: the draft was thrown away meanwhile. */
export function uploadEnded(key: string): boolean {
  const left = uploads.get(key);
  if (left === undefined) return false;
  if (left > 1) uploads.set(key, left - 1);
  else uploads.delete(key);
  return true;
}
/** The box of draft `key` on screen: `add` puts in what one before it began to upload. */
export function receiveUploads(key: string, add: (image: DraftImage) => void): () => void {
  receivers.set(key, add);
  return () => { if (receivers.get(key) === add) receivers.delete(key); };
}
/** An upload whose own box is gone. */
export function deliverUpload(key: string, image: DraftImage) {
  const add = receivers.get(key);
  if (add) return add(image);
  const draft = readDraft(key);
  const images = draft?.images ?? [];
  saveDraft(key, draft?.text ?? '', [...images, { ...image, id: Math.max(0, ...images.map(i => i.id)) + 1 }]);
}

type AddDraft = (draft: MovedDraft) => void;
const composers = new Map<string, AddDraft>();

/** An open composer of session `key`: `add` puts a draft a handoff brings behind its text.
 * `gone`: another window sent or cleared the draft this one shows. One that was edited
 * here since stays, and is stored again. */
export function watchDraft(key: string, add: AddDraft, gone?: (draft: ComposerDraft) => void): () => void {
  composers.set(key, add);
  for (const { id } of arrivals(key)) shown.add(id);
  const changed = (e: StorageEvent) => {
    if (!e.key || e.key !== savedValueKey(slotOf(key))) return;
    for (const moved of arrivals(key)) {
      if (shown.has(moved.id)) continue;
      shown.add(moved.id);
      add(moved);
    }
  };
  const emptied = ({ data }: MessageEvent<Cleared>) => {
    const here = own.get(key);
    if (data.key !== key || !here || !gone) return;
    const saved = savedValue<SavedDraft>(slotOf(key));
    const others = here.images.filter(image => !data.images.includes(image.path));
    // Also what the other window went on from.
    const same = here.text === data.text || here.text === data.from;
    if (!same && edited.has(key)) {
      // Something newer than both is stored: that stays.
      if (saved && !isUnsaved(slotOf(key))) return;
      drafts.set(key, here);
      saveValue(slotOf(key), { by: ME, text: here.text, images: withoutPreviews(here.images) });
      return;
    }
    // Shows another draft than the one sent, which is still stored; or its own images
    // would be stored over that one.
    if (saved && (same ? others.length > 0 && ((saved.by !== ME && saved.text !== '') || othersIn(saved.images, here.images).length) : saved.text === here.text)) return;
    for (const kept of [drafts, edited, own, loaded]) kept.delete(key);
    gone({ text: here.text, images: same ? here.images.filter(image => !others.includes(image)) : here.images });
  };
  window.addEventListener('storage', changed);
  cleared()?.addEventListener('message', emptied);
  return () => {
    channel?.removeEventListener('message', emptied);
    window.removeEventListener('storage', changed);
    if (composers.get(key) === add) composers.delete(key);
  };
}

/** `moved` behind `there`, but never as part of a shell command (`!…`): a text that holds
 * one next to something else is a message to look over, not a command to run. */
export function joinMoved(there: string | undefined, moved: string): string {
  const joined = joinDraft(there, moved);
  return there?.trim() && moved.trim() && joined.startsWith('!') ? '\n' + joined : joined;
}

// The key came after the app opened: the saved draft goes behind what was written meanwhile.
onRecoveryKey(() => {
  for (const key of new Set([...drafts.keys(), ...composers.keys()])) {
    const current = drafts.get(key);
    const saved = savedValue<SavedDraft>(slotOf(key));
    if (!saved || (current && !isUnsaved(slotOf(key)))) continue;
    for (const { id } of arrivals(key)) shown.add(id);
    if (current && sameDraft(current, saved)) { saveValue(slotOf(key), saved); continue; }
    const images = [...(current?.images ?? []), ...saved.images].map((image, i) => ({ ...image, id: i + 1 }));
    saveDraft(key, joinMoved(current?.text, saved.text), images);
    composers.get(key)?.({ text: saved.text, images: saved.images });
  }
});

/** Drafts already shown in the new session, which could not be saved there. */
const carried = new Map<string, ComposerDraft>();

/**
 * After a handoff: what was being written goes on in the session the conversation moved
 * to, behind anything already written there. Only one window finds it still there.
 * `false`: a saved copy is still in the first session, to be tried again.
 */
export function moveDraft(from: string, to: string, mode?: 'new' | 'fork'): boolean {
  const draft = readDraft(from);
  // `/handoff …` itself is what was typed to get here.
  if (!draft || from === to || /^\s*\/handoff\b/.test(draft.text)) return true;
  const there = readDraft(to);
  const before = carried.get(from);
  if (before && sameDraft(before, draft)) {
    // Not a second time: only its old copy goes, once the new one is safe (or was sent).
    if (there && !saveDraft(to, there.text, there.images)) return false;
    carried.delete(from);
    own.set(from, draft);
    saveDraft(from, '', []);
    return true;
  }
  // Closed between the two writes below: it is there already.
  if (arrivals(to).some(there => there.from === from && sameDraft(there, draft))) { own.set(from, draft); saveDraft(from, '', []); return true; }
  const images = [...(there?.images ?? []), ...draft.images].map((image, i) => ({ ...image, id: i + 1 }));
  // Not saved there (storage full): shown there, but the saved copy stays where it is.
  const saved = saveDraft(to, joinMoved(there?.text, draft.text), images, { ...draft, mode, from });
  if (saved) { own.set(from, draft); saveDraft(from, '', []); }
  else carried.set(from, draft);
  composers.get(to)?.({ ...draft, mode });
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
