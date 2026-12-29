import { Button, InlineError } from './common';
import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { useReducedMotion } from '../lib/useLive';
import { api, MOCK } from '../api';
import { useT } from '../i18n';
import { useSettings } from '../state/app';
import { shellProgram } from '../lib/terminals';
import type { PaneRef } from '../types';
import type { TerminalState } from '../lib/terminals';
import { REPLAY_MARK, replayGate } from '../lib/terminalReplay';

/** The server's close code for a page that fell behind the output (`terminal::LAGGED_CLOSE`). */
const LAGGED_CLOSE = 4000;
/** Its close code when as many terminals run as may (`terminal::FULL_CLOSE`). */
const FULL_CLOSE = 4001;
/** Session ids are plain tokens; anything else is never typed into a shell. */
const SAFE_ID = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * A real terminal (desktop only). The shell lives on the server under its terminal id:
 * unmounting this only detaches, and attaching again replays the recent output.
 */
export function TerminalPanel({
  connect,
  connKey,
  resume, nativeCommand, queued, onNativeSent,
  actions,
  label,
  onState,
}: {
  /** A single-use ticket for the terminal's WebSocket. */
  connect: (reopen: boolean) => Promise<{ ticket: string }>;
  /** Attach again when this changes. */
  connKey: string;
  /** The session whose CLI "Resume here" types in. */
  resume?: PaneRef;
  nativeCommand?: string;
  queued?: boolean;
  onNativeSent?: () => void;
  /** Extra header buttons (collapse, close). */
  actions?: ReactNode;
  /** Shown before the connection state. */
  label?: ReactNode;
  onState?: (state: TerminalState) => void;
}) {
  const { t } = useT();
  const { settings } = useSettings();
  const hintId = useId();
  const header = useRef<HTMLElement>(null);
  const terminal = useRef<Terminal | null>(null);
  const reduce = useReducedMotion();
  const host = useRef<HTMLDivElement>(null);
  const sock = useRef<WebSocket | null>(null);
  const connectRef = useRef(connect);
  connectRef.current = connect;
  const [state, setState] = useState<TerminalState>('connecting');
  const [full, setFull] = useState(false);
  const [attempt, setAttempt] = useState({ reopen: false });
  useEffect(() => onState?.(state), [state, onState]);

  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const root = document.documentElement;
    const theme = () => {
      const css = getComputedStyle(root);
      return {
        background: css.getPropertyValue('--surface').trim(),
        foreground: css.getPropertyValue('--text').trim(),
        cursor: css.getPropertyValue('--terminal-cursor').trim(),
      };
    };
    const term = new Terminal({
      fontFamily: getComputedStyle(root).getPropertyValue('--mono').trim() || 'ui-monospace, Menlo, monospace',
      fontSize: 12,
      screenReaderMode: true,
      scrollback: 5000,
      theme: theme(),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);
    terminal.current = term;
    term.textarea?.setAttribute('aria-describedby', hintId);
    const themeObserver = new MutationObserver(() => { term.options.theme = theme(); });
    themeObserver.observe(root, { attributes: true, attributeFilter: ['data-theme'] });
    const safeFit = () => {
      // A collapsed or hidden host has no size; fitting it would throw away the rows.
      if (el.clientWidth > 0 && el.clientHeight > 0) fit.fit();
    };
    safeFit();
    let ws: WebSocket | null = null;
    let live = true;
    setState('connecting');
    setFull(false);
    const send = (msg: object) => ws?.readyState === WebSocket.OPEN && ws.send(JSON.stringify(msg));
    let lastSize = '';
    const resize = () => {
      if (el.clientWidth <= 0 || el.clientHeight <= 0) return;
      safeFit();
      const size = `${term.cols}:${term.rows}`;
      if (ws?.readyState === WebSocket.OPEN && size !== lastSize) {
        lastSize = size;
        send({ t: 'resize', cols: term.cols, rows: term.rows });
      }
    };
    let typed: { dispose(): void };
    if (MOCK) {
      // The mock has no server shell: a local echo so the panel can be looked at.
      setState('open');
      term.write('\x1b[2mmock terminal — no shell in the mock\x1b[0m\r\n$ ');
      typed = term.onData((d) => term.write(d === '\r' ? '\r\n$ ' : d));
    } else {
      const gate = replayGate((d) => send({ t: 'in', d }));
      connectRef.current(attempt.reopen).then(
        ({ ticket }) => {
          if (!live) return;
          const proto = location.protocol === 'https:' ? 'wss' : 'ws';
          ws = new WebSocket(`${proto}://${location.host}/api/terminal/ws?ticket=${encodeURIComponent(ticket)}`);
          ws.binaryType = 'arraybuffer';
          sock.current = ws;
          ws.onopen = () => {
            if (!live) return;
            setState('open');
            resize();
          };
          let nextIsReplay = false;
          ws.onmessage = (m) => {
            if (!live) return;
            if (typeof m.data === 'string') {
              if (m.data === REPLAY_MARK) nextIsReplay = true;
              else term.write(m.data);
              return;
            }
            const bytes = new Uint8Array(m.data as ArrayBuffer);
            if (nextIsReplay) {
              nextIsReplay = false;
              gate.replay((done) => term.write(bytes, done));
            } else {
              term.write(bytes);
            }
          };
          ws.onclose = (e) => {
            if (!live) return;
            setFull(e.code === FULL_CLOSE);
            // Fell behind a burst of output: the shell is still running, attach again
            // and get its scrollback instead of showing "closed".
            if (e.code === LAGGED_CLOSE) setAttempt({ reopen: false });
            else setState(cur => cur === 'error' ? cur : 'closed');
          };
          ws.onerror = () => live && setState('error');
        },
        () => live && setState('error'),
      );
      typed = term.onData(gate.input);
    }
    let resizeFrame = 0;
    const ro = new ResizeObserver(() => {
      if (!resizeFrame) resizeFrame = requestAnimationFrame(() => { resizeFrame = 0; resize(); });
    });
    ro.observe(el);
    return () => {
      live = false;
      themeObserver.disconnect();
      ro.disconnect();
      cancelAnimationFrame(resizeFrame);
      typed.dispose();
      ws?.close();
      sock.current = null;
      terminal.current = null;
      term.dispose();
    };
  }, [connKey, attempt, hintId]);
  useEffect(() => {
    if (terminal.current) terminal.current.options.cursorBlink = !reduce;
  }, [reduce, connKey, attempt]);

  const resumeHere = async () => {
    if (!resume || !SAFE_ID.test(resume.id)) return;
    const open = sock.current;
    // A path set in Settings may be gone since (an update moved it).
    const missing = (await api.getMeta().catch(() => null))?.cliPathsMissing ?? [];
    if (sock.current !== open) return;
    const codexPath = missing.includes('codex') ? null : settings.sessions.codexPath;
    const claudePath = missing.includes('claude') ? null : settings.sessions.claudePath;
    const cmd =
      resume.provider === 'codex'
        ? `${shellProgram(codexPath, 'codex')} resume ${resume.id}`
        : resume.provider === 'antigravity'
          ? `agy --conversation ${resume.id}`
          : `${shellProgram(claudePath, 'claude')} --resume ${resume.id}`;
    sock.current?.readyState === WebSocket.OPEN && sock.current.send(JSON.stringify({ t: 'in', d: `${cmd}\r` }));
  };

  return (
    <section className="terminal-panel" aria-label={t('terminal.title')} aria-keyshortcuts="F6"
      onKeyDownCapture={e => {
        if (e.key !== 'F6' || e.altKey || e.ctrlKey || e.metaKey) return;
        e.preventDefault();
        e.stopPropagation();
        if (host.current?.contains(e.target as Node)) header.current?.focus();
        else terminal.current?.focus();
      }}>
      <header ref={header} tabIndex={-1} className="terminal-bar">
        {label}
        <span className="terminal-state" role="status">
          {state === 'open' ? t('terminal.open') : state === 'connecting' ? t('terminal.connecting') : state === 'error' ? t('terminal.error') : t('terminal.closed')}
        </span>
        <span id={hintId} className="small muted">{t('a11y.terminalFocus')}</span>
        <span className="grow" />
        {nativeCommand && <Button type="button" small disabled={state !== 'open'} onClick={() => {
          // A line break would run half of it: the command goes in as one line.
          const line = nativeCommand.replace(/[\x00-\x1f\x7f]+/g, ' ').trim();
          if (!/^\/[a-z0-9:_-]+(?: [^\x00-\x1f\x7f]*)?$/i.test(line) || sock.current?.readyState !== WebSocket.OPEN) return;
          sock.current.send(JSON.stringify({ t: 'in', d: line + (queued ? '\r' : '') }));
          onNativeSent?.();
          terminal.current?.focus();
        }}>{nativeCommand}</Button>}
        {resume && (
          <Button type="button" small disabled={state !== 'open'} onClick={() => void resumeHere()}>
            {t('terminal.resume')}
          </Button>
        )}
        {(state === 'closed' || state === 'error') && (
          <Button type="button" small variant="primary" onClick={() => setAttempt({ reopen: true })}>
            {t('terminal.reopen')}
          </Button>
        )}
        {actions}
      </header>
      {full && <InlineError>{t('terminal.tooMany')}</InlineError>}
      <div ref={host} className="terminal-host" />
    </section>
  );
}
