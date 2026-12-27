import { memo, useMemo, useState } from 'react';
import { Menu } from './Menu';
import { PreviewDialog } from './Previews';
import { usePoll } from '../lib/poll';
import { shareSnapshot } from '../lib/share';
import { Radio, Smartphone } from 'lucide-react';
import { api } from '../api';
import { useT } from '../i18n';
import { useSettings } from '../state/app';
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

/** How the header shows `count` ports: wide headers show the first chip and a "+N" for
 * the rest; compact ones a single chip with the count. The title keeps the space. */
export function portChips(count: number, compact: boolean): { inline: number; more: number } {
  if (count === 0) return { inline: 0, more: 0 };
  if (compact) return count === 1 ? { inline: 1, more: 0 } : { inline: 0, more: count };
  return { inline: 1, more: count - 1 };
}

/** Dev servers running in this session's folder: `localhost:5173` links in the pane header. */
export const PortLinks = memo(function PortLinks({ cwd, compact = false }: { cwd: string | null | undefined; compact?: boolean }) {
  const { t } = useT();
  const [menu, setMenu] = useState(false);
  const [phone, setPhone] = useState(false);
  const phoneLab = useSettings().settings.labs?.phone === true;
  const poll = usePoll(getPorts, 10_000, { enabled: Boolean(cwd), share: shareSnapshot });
  const ports = useMemo(() => (poll.data ?? []).filter(p => cwd && inside(p.cwd, cwd)).slice(0, 8), [poll.data, cwd]);
  const numbers = useMemo(() => [...new Set(ports.map(p => p.port))], [ports]);
  if (ports.length === 0) return null;
  const open = (url: string) => api.openUrl(url).catch(() => window.open(url, '_blank', 'noopener,noreferrer'));
  const { inline, more } = portChips(ports.length, compact);
  const rest = ports.slice(inline);
  return (
    <span className="port-links">
      {ports.slice(0, inline).map((p) => {
        const url = `http://localhost:${p.port}`;
        return (
          <button
            key={`${p.pid}:${p.port}`}
            type="button"
            className="port-link"
            title={t('pane.portTitle', { command: p.command || '?', url })}
            onClick={() => open(url)}
          >
            <Radio size={12} aria-hidden="true" />:{p.port}
          </button>
        );
      })}
      {more > 0 && (
        <span className="port-more">
          <button
            type="button"
            className="port-link"
            aria-haspopup="menu"
            aria-expanded={menu}
            aria-label={t('pane.portsMore', { n: rest.length })}
            title={rest.map(p => `localhost:${p.port}`).join(' · ')}
            onClick={() => setMenu(v => !v)}
          >
            {inline === 0 && <Radio size={12} aria-hidden="true" />}{inline === 0 ? rest.length : `+${rest.length}`}
          </button>
          {menu && <Menu label={t('pane.portsMore', { n: rest.length })} onClose={() => setMenu(false)} items={[...rest.map(p => {
            const url = `http://localhost:${p.port}`;
            return { key: `${p.pid}:${p.port}`, label: <><code>:{p.port}</code> <span className="muted small">{p.command || '?'}</span></>, onSelect: () => { setMenu(false); void open(url); } };
          }), ...(phoneLab ? [{ key: 'phone', label: <><Smartphone size={13} aria-hidden="true" /> {t('preview.menu')}</>, onSelect: () => { setMenu(false); setPhone(true); } }] : [])]} />}
        </span>
      )}
      {more === 0 && phoneLab && <button type="button" className="port-link" aria-haspopup="dialog" aria-label={t('preview.menu')} title={t('preview.menu')} onClick={() => setPhone(true)}>
        <Smartphone size={12} aria-hidden="true" />
      </button>}
      {phone && <PreviewDialog ports={numbers} onClose={() => setPhone(false)} />}
    </span>
  );
});
