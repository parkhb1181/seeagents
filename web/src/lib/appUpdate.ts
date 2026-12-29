import { useState } from 'react';
import { api } from '../api';
import { phoneMode } from './phone';
import { usePoll } from './poll';

/** The update the desktop app has downloaded, and the restart that installs it. */
export function useAppUpdate() {
  const [waiting, setWaiting] = useState(false);
  /** What would stop, while the user is asked about it. */
  const [asking, setAsking] = useState<{ sessions: number; terminals: number } | null>(null);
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
    // Asked of the server now: what is known here can be half a minute old.
    api.getAppUpdate().then(next => {
      // Started from another window or the tray meanwhile.
      if (!next || next.phase === 'installing') refresh();
      else if (next.sessions || next.terminals) setAsking(next);
      else install();
    }, refresh);
  };
  return { update, start, install, asking, cancel: () => setAsking(null) };
}
