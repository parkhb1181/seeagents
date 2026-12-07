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
