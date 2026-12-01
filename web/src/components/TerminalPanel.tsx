import { useEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { api } from '../api';
import { useT } from '../i18n';
import type { PaneRef } from '../types';

/** Session ids are plain tokens; anything else is never typed into a shell. */
const SAFE_ID = /^[A-Za-z0-9_-]{1,128}$/;

/** A real terminal in the session's folder (desktop only). */
export function TerminalPanel({ pane }: { pane: PaneRef }) {
  const { t } = useT();
  const host = useRef<HTMLDivElement>(null);
  const sock = useRef<WebSocket | null>(null);
  const [state, setState] = useState<'connecting' | 'open' | 'closed' | 'error'>('connecting');
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const css = getComputedStyle(document.documentElement);
    const term = new Terminal({
      fontFamily: css.getPropertyValue('--mono').trim() || 'ui-monospace, Menlo, monospace',
      fontSize: 12,
      cursorBlink: true,
      scrollback: 5000,
      theme: {
        background: css.getPropertyValue('--surface').trim() || '#111',
        foreground: css.getPropertyValue('--text').trim() || '#ddd',
        cursor: css.getPropertyValue('--accent').trim() || '#b6ff00',
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);
    fit.fit();
    let ws: WebSocket | null = null;
    let live = true;
    setState('connecting');
    const send = (msg: object) => ws?.readyState === WebSocket.OPEN && ws.send(JSON.stringify(msg));
    const resize = () => {
      fit.fit();
      send({ t: 'resize', cols: term.cols, rows: term.rows });
    };
    api.terminalTicket(pane.provider, pane.id).then(
      ({ ticket }) => {
        if (!live) return;
        const proto = location.protocol === 'https:' ? 'wss' : 'ws';
        ws = new WebSocket(`${proto}://${location.host}/api/terminal/ws?ticket=${encodeURIComponent(ticket)}`);
        ws.binaryType = 'arraybuffer';
        sock.current = ws;
        ws.onopen = () => {
          setState('open');
          resize();
          term.focus();
        };
        ws.onmessage = (m) => term.write(typeof m.data === 'string' ? m.data : new Uint8Array(m.data as ArrayBuffer));
        ws.onclose = () => live && setState('closed');
        ws.onerror = () => live && setState('error');
      },
      () => live && setState('error'),
    );
    const typed = term.onData((d) => send({ t: 'in', d }));
    const ro = new ResizeObserver(() => resize());
    ro.observe(el);
    return () => {
      live = false;
      ro.disconnect();
      typed.dispose();
      ws?.close();
      sock.current = null;
      term.dispose();
    };
  }, [pane.provider, pane.id, attempt]);

  const resumeHere = () => {
    if (!SAFE_ID.test(pane.id)) return;
    const cmd =
      pane.provider === 'codex' ? `codex resume ${pane.id}` : pane.provider === 'antigravity' ? `agy --conversation ${pane.id}` : `claude --resume ${pane.id}`;
    sock.current?.readyState === WebSocket.OPEN && sock.current.send(JSON.stringify({ t: 'in', d: `${cmd}\r` }));
  };

  return (
    <section className="terminal-panel" aria-label={t('terminal.title')}>
      <header className="review-head">
        <span className="review-sum">
          {state === 'open' ? t('terminal.open') : state === 'connecting' ? t('terminal.connecting') : t('terminal.closed')}
        </span>
        <span className="grow" />
        <button type="button" className="btn" disabled={state !== 'open'} onClick={resumeHere}>
          {t('terminal.resume')}
        </button>
        {(state === 'closed' || state === 'error') && (
          <button type="button" className="btn btn-primary" onClick={() => setAttempt((n) => n + 1)}>
            {t('terminal.reopen')}
          </button>
        )}
      </header>
      <div ref={host} className="terminal-host" />
    </section>
  );
}
