import { useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { ChevronDown, FileDiff, Plus, SquareTerminal, X } from 'lucide-react';
import { api } from '../api';
import { useT, type TKey } from '../i18n';
import { fmtDuration, fmtPercent, quotaLevel } from '../lib/format';
import { folderOf, sessionKey } from '../lib/status';
import type { BoardSession, PaneRef } from '../types';
import { Menu } from './Menu';
import { SubagentDock } from './Subagents';
import { Transcript, useSessionEvents } from './Transcript';
import { RichText, StateCard, StatusDot } from './ui';

export interface PaneAccount {
  name: string;
  five: number | null;
}

/** Where a dragged session lands: over the whole pane, or as a new pane on its left/right. */
export type DropZone = 'replace' | 'left' | 'right';

/** Share of the pane width, at each edge, that means "split" rather than "open here". */
const EDGE = 0.25;

/**
 * Drop target shown while a session is dragged from the sidebar. Nothing is drawn until
 * the pointer is over the pane; then only the area the session would take is tinted,
 * with one label: the centre replaces this pane, the outer quarter on either side splits.
 */
export function DropTarget({
  canSplit,
  hover,
  onHover,
}: {
  canSplit: boolean;
  hover: DropZone | null;
  onHover: (zone: DropZone | null) => void;
}) {
  const { t } = useT();
  const pick = (e: { clientX: number; currentTarget: HTMLElement }) => {
    const r = e.currentTarget.getBoundingClientRect();
    const fx = r.width > 0 ? (e.clientX - r.left) / r.width : 0.5;
    const zone: DropZone = canSplit && fx < EDGE ? 'left' : canSplit && fx > 1 - EDGE ? 'right' : 'replace';
    if (zone !== hover) onHover(zone);
  };
  return (
    <div className="drop-overlay" onMouseEnter={pick} onMouseMove={pick} onMouseLeave={() => onHover(null)}>
      {hover && (
        <div className={`drop-preview drop-${hover}`}>
          <span className="drop-pill">{hover === 'replace' ? t('pane.dropOpen') : t('pane.dropSplit')}</span>
        </div>
      )}
    </div>
  );
}

/** Sessions this window has sent to — their writer is our own runner, not an external process. */
const sentFromHere = new Set<string>();

type Notice = { tone: 'ok' | 'error'; text: string } | null;

function useFocusWindow(session: BoardSession, setNotice: (n: Notice) => void) {
  const { t } = useT();
  return () => {
    api.focusWindow(session.provider, session.id).then(
      (r) => setNotice(r.ok ? { tone: 'ok', text: t('composer.focusOk') } : { tone: 'error', text: t('composer.focusFail') }),
      () => setNotice({ tone: 'error', text: t('composer.focusFail') }),
    );
  };
}

function writerLabelKey(app: string | null | undefined): TKey | null {
  if (!app) return 'composer.appOther';
  if (/term|cli|shell|console/i.test(app)) return 'composer.appTerminal';
  if (/desktop|app/i.test(app)) return 'composer.appDesktop';
  return null;
}

function Composer({
  session,
  account,
  activeRun,
  title,
  onSent,
}: {
  session: BoardSession;
  account: PaneAccount | null;
  activeRun: boolean;
  title: string;
  onSent: () => void;
}) {
  const { t } = useT();
  const [text, setText] = useState('');
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const key = sessionKey(session);
  const goWindow = useFocusWindow(session, setNotice);

  const managed = session.managed ?? (activeRun || sentFromHere.has(key));
  const needs = session.status === 'needs';
  // Another process is writing this transcript: sending from here would fork the conversation.
  const external = session.writer === 'alive' && !managed;
  const locked = external || needs;
  const appKey = writerLabelKey(session.writer_app);
  const app = appKey ? t(appKey) : (session.writer_app as string);

  useEffect(() => {
    const el = input.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, 132)}px`;
  }, [text]);

  const fail = (e: unknown) =>
    setNotice({ tone: 'error', text: t('composer.sendError', { msg: e instanceof Error ? e.message : String(e) }) });

  const send = () => {
    const prompt = text.trim();
    if (!prompt || busy || locked) return;
    setBusy(true);
    setNotice(null);
    api
      .sendPrompt({ provider: session.provider, session_id: session.id, cwd: session.cwd, prompt })
      .then((r) => {
        sentFromHere.add(key);
        setText('');
        setNotice({ tone: 'ok', text: r.mode === 'native_cli_queued' ? t('composer.queued') : t('composer.sent') });
        onSent();
      }, fail)
      .finally(() => setBusy(false));
  };

  const startNew = () => {
    const prompt = text.trim();
    if (!prompt) {
      setNotice({ tone: 'ok', text: t('composer.newHint') });
      input.current?.focus();
      return;
    }
    if (busy) return;
    setBusy(true);
    api
      .newSession({ provider: session.provider, cwd: session.cwd, prompt })
      .then(() => {
        setText('');
        setNotice({ tone: 'ok', text: t('composer.newStarted') });
      }, fail)
      .finally(() => setBusy(false));
  };

  const stop = () => {
    api.stopRun(session.provider, session.id).then(
      (r) => setNotice({ tone: 'ok', text: r.stopped ? t('composer.stopped') : t('composer.notRunning') }),
      fail,
    );
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // Never send while an IME composition (Korean/Japanese/Chinese) is in progress.
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      send();
    }
  };

  const level = quotaLevel(account?.five);
  return (
    <div className="composer">
      {needs && (
        <div className="needs-card" role="group" aria-label={t('composer.needsTitle')}>
          <span className="needs-title">
            <StatusDot status="needs" /> {t('composer.needsTitle')}
          </span>
          {session.doing && (
            <code className="needs-ask">
              <RichText text={session.doing} />
            </code>
          )}
          <div className="needs-foot">
            <span>{t('composer.needsHelp')}</span>
            <button type="button" className="btn btn-primary" onClick={goWindow}>
              {t('composer.goWindow')}
            </button>
          </div>
        </div>
      )}
      {external && !needs && (
        <div className="external-card">
          <span>{t('composer.external', { app })}</span>
          <button type="button" className="btn btn-primary" onClick={goWindow}>
            {t('composer.goWindow')}
          </button>
        </div>
      )}
      <div className={`composer-box${locked ? ' locked' : ''}`}>
        <button type="button" className="icon-btn" aria-label={t('composer.new')} title={t('composer.new')} onClick={startNew} disabled={busy}>
          <Plus size={16} aria-hidden="true" />
        </button>
        <textarea
          ref={input}
          rows={1}
          value={text}
          disabled={locked}
          aria-label={t('composer.label', { title })}
          placeholder={locked ? t('composer.phLocked') : session.status === 'running' ? t('composer.phQueue') : t('composer.phIdle')}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={onKeyDown}
        />
        <button type="button" className="btn btn-primary btn-send" disabled={locked || busy || !text.trim()} onClick={send}>
          {t('composer.send')}
        </button>
      </div>
      <div className="composer-foot">
        {session.model && <span>{session.model}</span>}
        {session.effort && <span>{session.effort}</span>}
        {managed && session.status === 'running' && (
          <button type="button" className="link-btn" onClick={stop}>
            {t('composer.stop')}
          </button>
        )}
        <span className="grow" />
        {account && (
          <span className={`lv-${level}`}>
            {account.name} · {t('acct.fiveShort')}{' '}
            <b>
              {level === 'critical' ? '▲ ' : level === 'low' ? '◆ ' : ''}
              {fmtPercent(account.five)}
            </b>
          </span>
        )}
      </div>
      <p className={`composer-notice${notice?.tone === 'error' ? ' inline-error' : ''}`} role="status" aria-live="polite">
        {notice?.text}
      </p>
    </div>
  );
}

export function Pane({
  paneRef,
  session,
  sessions,
  index,
  count,
  focused,
  showDock,
  showClose,
  account,
  boardReady,
  drag,
  onFocus,
  onClose,
  onSwitch,
}: {
  paneRef: PaneRef;
  session: BoardSession | undefined;
  sessions: BoardSession[];
  index: number;
  count: number;
  focused: boolean;
  /** Subagents are shown in the one-line dock above the composer. */
  showDock: boolean;
  showClose: boolean;
  account: PaneAccount | null;
  boardReady: boolean;
  drag: { canSplit: boolean; hover: DropZone | null; onHover: (zone: DropZone | null) => void } | null;
  onFocus: () => void;
  onClose: () => void;
  onSwitch: (ref: PaneRef) => void;
}) {
  const { t, lang } = useT();
  const [menu, setMenu] = useState(false);
  const [changesOnly, setChangesOnly] = useState(false);
  const [notice, setNotice] = useState<Notice>(null);
  const state = useSessionEvents(paneRef, focused, Boolean(session));
  const n = index + 1;
  const title = session ? `${folderOf(session)} · ${session.title || t('sidebar.untitled')}` : paneRef.id;

  useEffect(() => {
    if (!notice) return;
    const id = setTimeout(() => setNotice(null), 4000);
    return () => clearTimeout(id);
  }, [notice]);

  const focusWindow = () => {
    if (!session) return;
    api.focusWindow(session.provider, session.id).then(
      (r) => setNotice(r.ok ? { tone: 'ok', text: t('composer.focusOk') } : { tone: 'error', text: t('composer.focusFail') }),
      () => setNotice({ tone: 'error', text: t('composer.focusFail') }),
    );
  };

  return (
    <section
      className={`pane${focused ? ' focused' : ''}`}
      aria-label={t('pane.label', { n })}
      aria-current={focused && count > 1 ? 'true' : undefined}
      data-pane={index}
      tabIndex={-1}
      onMouseDownCapture={focused ? undefined : onFocus}
      onFocusCapture={focused ? undefined : onFocus}
    >
      {drag && <DropTarget canSplit={drag.canSplit} hover={drag.hover} onHover={drag.onHover} />}

      <header className="pane-head">
        <div className="pane-title-wrap">
          <button
            type="button"
            className="pane-title"
            aria-haspopup="menu"
            aria-expanded={menu}
            title={title}
            onClick={() => setMenu((v) => !v)}
          >
            {session && <StatusDot status={session.status} />}
            <span className="pane-title-text">{title}</span>
            {session && <span className="sr-only">{t(`status.${session.status}`)}</span>}
            <ChevronDown size={14} aria-hidden="true" />
            <span className="sr-only">{t('pane.switch')}</span>
          </button>
          {menu && (
            <Menu
              label={t('pane.switch')}
              onClose={() => setMenu(false)}
              items={sessions.map((s) => ({
                key: sessionKey(s),
                current: sessionKey(s) === sessionKey(paneRef),
                onSelect: () => onSwitch({ provider: s.provider, id: s.id }),
                label: (
                  <>
                    <StatusDot status={s.status} />
                    <span className="menu-text">
                      {folderOf(s)} · {s.title || t('sidebar.untitled')}
                    </span>
                    <span className="muted small">{t(`status.${s.status}`)}</span>
                  </>
                ),
              }))}
            />
          )}
        </div>
        {session && (
          <span className={`pane-status st-${session.status}`}>
            {t(`status.${session.status}`)}
            {session.status === 'running' && ` · ${fmtDuration(session.elapsed_seconds, lang)}`}
          </span>
        )}
        <button
          type="button"
          className="icon-btn"
          aria-label={t('pane.changes')}
          title={t('pane.changes')}
          aria-pressed={changesOnly}
          disabled={!session}
          onClick={() => setChangesOnly((v) => !v)}
        >
          <FileDiff size={16} aria-hidden="true" />
        </button>
        <button type="button" className="icon-btn" aria-label={t('pane.goWindow')} title={t('pane.goWindow')} disabled={!session} onClick={focusWindow}>
          <SquareTerminal size={16} aria-hidden="true" />
        </button>
        {showClose && (
          <button type="button" className="icon-btn" aria-label={t('pane.close', { n })} title={t('pane.close', { n })} onClick={onClose}>
            <X size={16} aria-hidden="true" />
          </button>
        )}
      </header>
      {notice && (
        <p className={`pane-notice${notice.tone === 'error' ? ' inline-error' : ''}`} role="status">
          {notice.text}
        </p>
      )}

      {session ? (
        <>
          <Transcript state={state} live={session.status === 'running'} changesOnly={changesOnly} />
          {showDock && session.subagents.length > 0 && (
            <SubagentDock provider={session.provider} sessionId={session.id} subs={session.subagents} />
          )}
          <Composer session={session} account={account} activeRun={state.activeRun} title={title} onSent={state.refresh} />
        </>
      ) : (
        <div className="pane-missing">
          {boardReady ? (
            <StateCard title={t('pane.missingTitle')} body={t('pane.missingBody')} action={{ label: t('pane.close', { n }), onClick: onClose }} />
          ) : (
            <StateCard title={t('common.loading')} />
          )}
        </div>
      )}
    </section>
  );
}
