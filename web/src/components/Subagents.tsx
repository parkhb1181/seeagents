import { MaskedContent } from './MaskedContent';
import { InlineError, EmptyState } from './common';
import { memo, useMemo, useState } from 'react';
import { phoneMode } from '../lib/phone';
import { api } from '../api';
import { useT } from '../i18n';
import { firstLine } from '../lib/blocks';
import { fmtCompact, fmtDuration } from '../lib/format';
import { shareSnapshot } from '../lib/share';
import { usePoll } from '../lib/poll';
import { orderSubagents } from '../lib/status';
import type { BoardProvider, ChatEvent, SubagentSummary } from '../types';
import { SubagentTally } from './SubagentTally';
import { RichText, Skeleton, StatusDot } from './ui';

const EVENT_KINDS = ['user', 'assistant', 'command', 'tool', 'result', 'diff'] as const;
type EventKind = (typeof EVENT_KINDS)[number];
const isKind = (k: string): k is EventKind => (EVENT_KINDS as readonly string[]).includes(k);

function eventText(e: ChatEvent): string {
  if (e.kind === 'diff') return e.file || firstLine(e.text);
  if (e.kind === 'command' || e.kind === 'tool' || e.kind === 'result') return firstLine(e.text, 240);
  return e.text;
}

/** Read-only event list of one subagent, fetched only while its row is expanded. */
function SubagentDetails({ provider, sessionId, sub }: { provider: BoardProvider; sessionId: string; sub: SubagentSummary }) {
  const { t } = useT();
  const detail = usePoll(
    (signal) => api.getSubagent(provider, sessionId, sub.agent_id, signal),
    sub.status === 'running' ? (phoneMode() ? 6000 : 2000) : 15_000,
    { key: `${provider}:${sessionId}:${sub.agent_id}`, share: shareSnapshot },
  );
  const [showEarlier, setShowEarlier] = useState(false);
  const events = detail.data?.events ?? [];
  return (
    <div className="sub-details">
      <p className="sub-task">
        <b>{t('dock.task')}</b> · <RichText text={sub.description || '—'} />
      </p>
      {detail.loading && <Skeleton lines={3} />}
      {detail.error && !detail.data && (
        <InlineError>
          {t('dock.loadError')}
        </InlineError>
      )}
      {detail.data?.has_older && <p className="muted small">{t('dock.olderOmitted')}</p>}
      {detail.data && events.length === 0 && <EmptyState>{t('tx.empty')}</EmptyState>}
      {events.length > 60 && !showEarlier && (
        <button type="button" className="link-btn small" onClick={() => setShowEarlier(true)}>{t('tx.loadEarlier')}</button>
      )}
      {events.length > 0 && (
        <MaskedContent><ol className="sub-log">
          {(showEarlier ? events : events.slice(-60)).map((e) => (
            <li key={`${e.offset}:${e.index}`} className={`ev ev-${e.kind}${e.failed ? ' ev-failed' : ''}`}>
              <span className="ev-label">{e.failed ? t('ev.error') : isKind(e.kind) ? t(`ev.${e.kind}`) : e.kind}</span>
              <span className="ev-text">
                <RichText text={eventText(e)} />
              </span>
            </li>
          ))}
        </ol></MaskedContent>
      )}
      <p className="muted small">{t('dock.readOnly')}</p>
    </div>
  );
}

const SubagentRow = memo(function SubagentRow({ provider, sessionId, sub }: { provider: BoardProvider; sessionId: string; sub: SubagentSummary }) {
  const { t, lang } = useT();
  const [open, setOpen] = useState(false);
  const nested = sub.depth > 1;
  return (
    <li className={`sub-row${open ? ' open' : ''}`}>
      <button type="button" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <span className="sub-line">
          <StatusDot status={sub.status} size={8} />
          <span className="sub-title" style={{ paddingLeft: nested ? (sub.depth - 1) * 14 : 0 }}>
            {nested && <span aria-hidden="true">└ </span>}
            {sub.agent_type} · <RichText text={sub.description} />
          </span>
          <span className="sub-toggle">
            {open ? t('dock.hide') : t('dock.details')} <span aria-hidden="true">{open ? '⌄' : '›'}</span>
          </span>
        </span>
        <span className="sub-meta">
          <span className={`st-${sub.status}`}>
            {t(`status.${sub.status}`)} {fmtDuration(sub.elapsed_seconds, lang)}
          </span>
          <span>{t('dock.tools', { n: sub.tool_calls })}</span>
          <span>{t('dock.tokens', { n: fmtCompact(sub.tokens.total, lang) })}</span>
        </span>
        {sub.status === 'running' && sub.now_doing && (
          <span className="sub-now">
            {t('dock.now')} · <RichText text={sub.now_doing} />
          </span>
        )}
      </button>
      {open && <SubagentDetails provider={provider} sessionId={sessionId} sub={sub} />}
    </li>
  );
});

export function SubagentList({ provider, sessionId, subs }: { provider: BoardProvider; sessionId: string; subs: SubagentSummary[] }) {
  return (
    <ul className="sub-list">
      {subs.map((s) => (
        <SubagentRow key={s.agent_id} provider={provider} sessionId={sessionId} sub={s} />
      ))}
    </ul>
  );
}

/** One line pinned above the composer; expands into the scrollable subagent list. */
export function SubagentDock({ provider, sessionId, subs }: { provider: BoardProvider; sessionId: string; subs: SubagentSummary[] }) {
  const { t } = useT();
  const [open, setOpen] = useState(false);
  const ordered = useMemo(() => orderSubagents(subs), [subs]);
  const stopped = ordered.filter(s => s.status === 'stopped').length;
  const first = ordered.find(s => s.status === 'needs') ?? ordered.find(s => s.status === 'running')
    ?? ordered.find(s => s.status === 'failed') ?? ordered.find(s => s.status === 'stopped');
  return (
    <div className="dock">
      {open && (
        <div className="dock-list">
          <SubagentList provider={provider} sessionId={sessionId} subs={ordered} />
        </div>
      )}
      <button type="button" className="dock-bar subagent-summary" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <span className="subagent-summary-line">
          <span className="dock-count">
            <SubagentTally subs={stopped ? ordered.filter(s => s.status !== 'stopped') : ordered} />
            {stopped > 0 && <span className="tally-part"><StatusDot status="stopped" size={6} />{t('status.stopped')} · {stopped}</span>}
          </span>
          <span className="dock-now">
            {first ? (
              <RichText text={[t(`status.${first.status}`), first.agent_type, first.description, first.now_doing].filter(Boolean).join(' · ')} />
            ) : (
              t('dock.allDone')
            )}
          </span>
          <span className="dock-toggle">
            {open ? t('dock.collapse') : t('dock.expand')} <span aria-hidden="true">{open ? '⌄' : '˄'}</span>
          </span>
        </span>
      </button>
    </div>
  );
}
