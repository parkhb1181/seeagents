import { useState } from 'react';
import { api } from '../api';
import type { BoardSession } from '../board-types';
import { phoneMode } from './phone';
import { usePoll } from './poll';
import { allSessions } from './status';

/** Sessions this app runs that are at work: a restart stops them. */
export const workingHere = (sessions: BoardSession[]) =>
  sessions.filter(s => s.managed && (s.status === 'running' || s.status === 'needs')).length;

/** The update the desktop app has downloaded, and the restart that installs it. */
export function useAppUpdate() {
  const [waiting, setWaiting] = useState(false);
  /** How many working sessions the user is asked about, while asked. */
  const [asking, setAsking] = useState<number | null>(null);
  const { data, set, refresh } = usePoll(async signal => {
    const next = await api.getAppUpdate(signal);
    setWaiting(next?.phase === 'installing');
    return next;
  }, waiting ? 2000 : 30_000, { enabled: !phoneMode(), pauseWhenHidden: true });
  const update = data ?? null;

  const install = () => {
    setAsking(null);
    if (!update) return;
    set({ ...update, phase: 'installing' });
    setWaiting(true);
    api.installAppUpdate().then(refresh, refresh);
  };
  const start = () => {
    // Asked of the server now: the list on screen can be some seconds old.
    api.getBoard().then(board => {
      const working = workingHere(allSessions(board));
      if (working) setAsking(working);
      else install();
    }, refresh);
  };
  return { update, start, install, asking, cancel: () => setAsking(null) };
}
