export type RouteName = 'workspace' | 'accounts' | 'settings' | 'tray' | 'mobile' | 'temporary';

export interface Route {
  name: RouteName;
  /** `#/?open=<provider>:<id>`: session to open in the focused pane (workspace only). */
  open: string | null;
  /** `#/?solo=<provider>:<id>`: a window that shows only this session (dragged out). */
  solo: string | null;
}

/** Parse the location hash. Unknown paths fall back to the workspace. */
export function parseHash(hash: string): Route {
  const [path, query = ''] = hash.replace(/^#\/?/, '').split('?');
  const name = path.split('/')[0];
  const params = new URLSearchParams(query);
  const open = params.get('open');
  const solo = params.get('solo');
  if (name === 'accounts' || name === 'settings' || name === 'tray' || name === 'mobile' || name === 'temporary') return { name, open: null, solo: null };
  return { name: 'workspace', open: open || null, solo: solo || null };
}

/** Split an `open` key into a pane reference; `null` when it is not `claude:<id>` / `codex:<id>`. */
export function parseOpenKey(key: string | null): { provider: 'claude' | 'codex' | 'antigravity'; id: string } | null {
  if (!key) return null;
  const at = key.indexOf(':');
  if (at <= 0) return null;
  const provider = key.slice(0, at);
  const id = key.slice(at + 1);
  if ((provider !== 'claude' && provider !== 'codex' && provider !== 'antigravity') || !id) return null;
  return { provider, id };
}

/** Hash that opens a session in the main window (used by the tray and the desktop shell's notifications). */
export function openHash(provider: string, id: string): string {
  return `#/?open=${encodeURIComponent(`${provider}:${id}`)}`;
}

/** Hash of a window that shows one session only. */
export function soloHash(provider: string, id: string): string {
  return `#/?solo=${encodeURIComponent(`${provider}:${id}`)}`;
}
