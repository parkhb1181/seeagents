import { memo, useMemo } from 'react';
import { usePoll } from '../lib/poll';
import { shareSnapshot } from '../lib/share';
import { Radio } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import type { Listening } from '../types';

function inside(dir: string, cwd: string): boolean {
  if (!dir || !cwd) return false;
  const a = dir.replace(/[\\/]+$/, '');
  const b = cwd.replace(/[\\/]+$/, '');
  return a === b || a.startsWith(`${b}/`) || a.startsWith(`${b}\\`);
}

// All mounted panes share one in-flight read and a short TTL.
let cached: { value: Listening[]; at: number } | undefined;
let inflight: Promise<Listening[]> | undefined;
function getPorts() {
  if (cached && Date.now() - cached.at < 9_000) return Promise.resolve(cached.value);
  inflight ??= api.getPorts().then(value => {
    cached = { value, at: Date.now() };
    return value;
  }).finally(() => { inflight = undefined; });
  return inflight;
}

/** Dev servers running in this session's folder: `localhost:5173` links in the pane header. */
export const PortLinks = memo(function PortLinks({ cwd }: { cwd: string | null | undefined }) {
  const { t } = useT();
  const poll = usePoll(getPorts, 10_000, { enabled: Boolean(cwd), share: shareSnapshot });
  const ports = useMemo(() => (poll.data ?? []).filter(p => cwd && inside(p.cwd, cwd)).slice(0, 3), [poll.data, cwd]);
  if (ports.length === 0) return null;
  return (
    <span className="port-links">
      {ports.map((p) => {
        const url = `http://localhost:${p.port}`;
        return (
          <button
            key={`${p.pid}:${p.port}`}
            type="button"
            className="port-link"
            title={t('pane.portTitle', { command: p.command || '?', url })}
            onClick={() => api.openUrl(url).catch(() => window.open(url, '_blank', 'noopener,noreferrer'))}
          >
            <Radio size={12} aria-hidden="true" />:{p.port}
          </button>
        );
      })}
    </span>
  );
});
