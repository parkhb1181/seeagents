import type { BoardProvider, Settings } from '../types';

export const emptyModelChoice = { model: '', effort: '', fast: '' };

export function newSessionDefaults(settings: Pick<Settings, 'newSessionDefault'>, explicit?: BoardProvider) {
  const saved = settings.newSessionDefault;
  const provider = explicit ?? saved?.provider ?? 'claude';
  const choice = saved?.provider === provider
    ? { model: saved.model || '', effort: saved.effort || '', fast: saved.fast || '' }
    : emptyModelChoice;
  return { provider, choice };
}

/** The folder a new session starts in: the draft's own saved choice, else the folder of the
 * session in view when it was opened, else the most recent project folder. */
export function initialFolder(saved: string | undefined, preferred: string | null | undefined, folders: readonly string[]): string {
  return saved ?? (preferred?.trim() || folders[0] || '');
}

/** The folder of the focused pane, for a new session opened from it (none for a new-session draft). */
export function focusedFolder(pane: { provider: string; cwd?: string } | undefined, session: { cwd: string | null } | undefined): string | null {
  if (!pane) return null;
  if (pane.provider === 'terminal') return pane.cwd || null;
  return session?.cwd || null;
}
