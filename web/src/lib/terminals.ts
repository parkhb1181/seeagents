import { sha256 } from '@noble/hashes/sha256';
import type { LayoutPane, TerminalRef } from '../types';

/** A new terminal tab in `cwd`; its id names the shell on the server across reloads. */
export function newTerminalRef(cwd: string): TerminalRef {
  const bytes = new Uint8Array(8);
  crypto.getRandomValues(bytes);
  const id = `term-${Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')}`;
  return { provider: 'terminal', id, cwd };
}

export type TerminalState = 'connecting' | 'open' | 'closed' | 'error';

export const isTerminal = (p: LayoutPane | null | undefined): p is TerminalRef => p?.provider === 'terminal';

/** The server's id for a session drawer (SHA-256 of provider:id). */
export function sessionTermId(provider: string, id: string): string {
  return 's-' + Array.from(sha256(new TextEncoder().encode(`${provider}:${id}`)), (b) => b.toString(16).padStart(2, '0')).join('');
}

/** Last folder name of a path (either slash), or the path itself. */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

const DRAWERS = 'seeagents.terminalDrawers';

/** Session panes whose terminal drawer was left open (per browser). */
export function drawerOpen(key: string): boolean {
  try {
    const list = JSON.parse(localStorage.getItem(DRAWERS) ?? '[]') as unknown;
    return Array.isArray(list) && list.includes(key);
  } catch {
    return false;
  }
}

export function setDrawerOpen(key: string, open: boolean): void {
  try {
    const raw = JSON.parse(localStorage.getItem(DRAWERS) ?? '[]') as unknown;
    const list = Array.isArray(raw) ? raw.filter((k): k is string => typeof k === 'string' && k !== key) : [];
    if (open) list.push(key);
    localStorage.setItem(DRAWERS, JSON.stringify(list.slice(-32)));
  } catch {
    /* storage unavailable: the drawer just starts closed next time */
  }
}

/** Discarding the desktop layout ends its tab and drawer shells. */
export function discardLayoutTerminals(panes: LayoutPane[], remote: boolean, close: (id: string) => Promise<unknown>): void {
  if (remote) return;
  for (const pane of panes) {
    if (!isTerminal(pane)) setDrawerOpen(`${pane.provider}:${pane.id}`, false);
    const id = isTerminal(pane) ? pane.id : sessionTermId(pane.provider, pane.id);
    close(id).catch(() => undefined);
  }
}

/** The program to type for a CLI: the one set in Settings, quoted for the terminal's shell
 * (cmd.exe for a Windows path), or its plain name. */
export function shellProgram(path: string | null, name: string): string {
  if (!path) return name;
  const home = /^~([\\/])/.exec(path)?.[1];
  if (home === '\\' || home && /\.(exe|cmd|bat)$/i.test(path)) return `"%USERPROFILE%${path.slice(1).replace(/\//g, '\\')}"`;
  if (home) return `~/${shellProgram(path.slice(2), name)}`;
  return /^([A-Za-z]:|\\)/.test(path) ? `"${path}"` : `'${path.replace(/'/g, `'\\''`)}'`;
}
