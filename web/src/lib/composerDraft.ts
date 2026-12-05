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

// Kept in memory (not sessionStorage): image previews are data URLs, too large for its quota.
const drafts = new Map<string, ComposerDraft>();

/**
 * The unsent draft of session `key`. Opening another session in the pane unmounts its
 * composer; the draft and its attachments come back when the session is shown again.
 */
export function readDraft(key: string): ComposerDraft | undefined {
  return drafts.get(key);
}

/** Remember the draft of session `key`; an empty one (sent or cleared) is forgotten. */
export function saveDraft(key: string, text: string, images: DraftImage[]) {
  // An upload still in flight has no path yet: it cannot come back.
  const kept = images.filter((image) => image.path);
  if (!text && kept.length === 0) drafts.delete(key);
  else drafts.set(key, { text, images: kept });
}

/**
 * Whether a composer insert still has to run. The pane keeps its last insert; a composer
 * mounted again (session briefly missing from the board, …) must not repeat it — a
 * "send again" would otherwise go out a second time without the user asking.
 */
export function freshInsert(seq: number | undefined, handled: number | undefined): seq is number {
  return seq !== undefined && seq !== handled;
}
