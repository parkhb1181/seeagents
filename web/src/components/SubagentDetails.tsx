import { MaskedContent } from './MaskedContent';
import { InlineError, EmptyState } from './common';
import { useState } from 'react';
import { fmtCompact, maskEmails } from '../lib/format';
import { useSettings } from '../state/app';
import { api } from '../api';
import { useT } from '../i18n';
import { firstLine } from '../lib/blocks';
import { shareSnapshot } from '../lib/share';
import { usePoll } from '../lib/poll';
import type { BoardProvider, ChatEvent, SubagentSummary } from '../types';
import { RichText, Skeleton } from './ui';

const EVENT_KINDS = ['user', 'assistant', 'command', 'tool', 'result', 'diff'] as const;
type EventKind = (typeof EVENT_KINDS)[number];
const isKind = (k: string): k is EventKind => (EVENT_KINDS as readonly string[]).includes(k);

function eventText(e: ChatEvent): string {
  if (e.kind === 'diff') return e.file || firstLine(e.text);
  if (e.kind === 'command' || e.kind === 'tool' || e.kind === 'result') return firstLine(e.text, 240);
  return e.text;
}

/** Fetch only the agent open in the inspector, including after its parent leaves the board. */
export function SubagentDetails({ provider, sessionId, agentId, sub }: {
  provider: BoardProvider; sessionId: string; agentId: string; sub?: SubagentSummary;
}) {
  const { t, lang } = useT();
  const { settings, redactApplied } = useSettings();
  const mask = settings.privacy.mask || settings.privacy.redactSecrets;
  const detail = usePoll(
    (signal) => api.getSubagent(provider, sessionId, agentId, signal),
    sub?.status === 'running' ? 2000 : 15_000,
    { key: `${provider}:${sessionId}:${agentId}:${redactApplied ?? settings.privacy.redactSecrets}`, share: shareSnapshot, pauseWhenHidden: true },
  );
  const [showEarlier, setShowEarlier] = useState(false);
  const events = detail.data?.events ?? [];
  const summary = detail.data?.summary ?? sub;
  return (
    <div className="sub-details">
      {summary && <section className="sub-summary">
        {summary.description && <div className="sub-task">
          <span className="sub-task-label">{t('dock.task')}</span>
          <RichText text={maskEmails(summary.description, mask)} />
        </div>}
        {summary.status === 'running' && summary.now_doing && <div className="sub-task sub-now">
          <span className="sub-task-label">{t('dock.now')}</span>
          <RichText text={maskEmails(summary.now_doing, mask)} />
        </div>}
        <div className="sub-stats">
          <span>{t('dock.tools', { n: summary.tool_calls })}</span>
          <span>{t('dock.tokens', { n: fmtCompact(summary.tokens.total, lang) })}</span>
        </div>
      </section>}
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
      <p className="sub-footnote">{t('dock.readOnly')}</p>
    </div>
  );
}
