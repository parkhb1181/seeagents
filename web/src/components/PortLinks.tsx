import { useEffect, useState } from 'react';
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

/** Dev servers running in this session's folder: `localhost:5173` links in the pane header. */
export function PortLinks({ cwd }: { cwd: string | null | undefined }) {
  const { t } = useT();
  const [ports, setPorts] = useState<Listening[]>([]);
  useEffect(() => {
    if (!cwd) return;
    let live = true;
    const load = () =>
      api.getPorts().then(
        (all) => live && setPorts(all.filter((p) => inside(p.cwd, cwd)).slice(0, 3)),
        () => {},
      );
    load();
    const id = setInterval(load, 10_000);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, [cwd]);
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
}
