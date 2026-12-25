import { useContext, useEffect, useMemo, useRef, useState } from 'react';
import { api } from '../api';
import { useT } from '../i18n';
import { buildBlocks, earlierCursor, mergeEvents } from '../lib/blocks';
import { agentNames, withoutHandoff, type Conversation } from '../lib/conversations';
import { sessionKey } from '../lib/status';
import type { ChatEvent, PaneRef, MessageTarget } from '../types';
import { ShowMessageContext } from './Transcript';
import { ActivityGroup, BlockView, OpenActivities, OpenActivitiesContext, TranscriptProviderContext, transcriptRows } from './TranscriptBlocks';
import { ImageSessionContext } from './MessageImages';
import { ProviderMark } from './ui';

function PastSegment({ segment, seed, changesOnly, jumpTo, onJumped }: {
  segment: PaneRef; seed?: string; changesOnly: boolean; jumpTo?: string; onJumped?: () => void;
}) {
  const { t } = useT();
  const [events, setEvents] = useState<ChatEvent[]>([]);
  const [before, setBefore] = useState<number>();
  const [request, setRequest] = useState<{ before?: number }>({});
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState(false);
  const [openActivities] = useState(() => new OpenActivities());
  const requests = useRef(new Set<AbortController>());
  useEffect(() => {
    const active = requests.current;
    return () => { for (const ctl of active) ctl.abort(); };
  }, []);
  useEffect(() => {
    const ctl = new AbortController();
    setLoading(true);
    setError(false);
    api.getSessionEvents(segment.provider, segment.id, request.before, ctl.signal).then(page => {
      if (ctl.signal.aborted) return;
      setEvents(prev => request.before === undefined ? page.events : mergeEvents(page.events, prev));
      const next = earlierCursor(page);
      setBefore(request.before !== undefined && next !== undefined && next >= request.before ? undefined : next);
    }, () => { if (!ctl.signal.aborted) setError(true); }).finally(() => {
      if (!ctl.signal.aborted) setLoading(false);
    });
    return () => ctl.abort();
  }, [segment.provider, segment.id, request]);
  const section = useRef<HTMLElement>(null);
  const showMessage = useContext(ShowMessageContext);
  useEffect(() => {
    if (!jumpTo || loading) return;
    const message = section.current?.querySelectorAll<HTMLElement>(`[data-message-key="${CSS.escape(jumpTo)}"]`)[0];
    if (message) showMessage(message);
    else if (!error && before !== undefined && before > Number(jumpTo.split(':')[0])) {
      setRequest({ before });
      return;
    }
    onJumped?.();
  }, [jumpTo, onJumped, showMessage, loading, error, before]);
  const readMore = (key: string) => {
    const event = events.find(e => key === e.offset + ':' + e.index);
    if (!event?.body_hash) return;
    const ctl = new AbortController();
    requests.current.add(ctl);
    api.readReply(segment.provider, segment.id, event, ctl.signal).then(text => {
      if (!ctl.signal.aborted) setEvents(prev => prev.map(e => e === event ? { ...e, text, truncated: false } : e));
    }).catch(() => { if (!ctl.signal.aborted) setError(true); }).finally(() => requests.current.delete(ctl));
  };
  const rows = useMemo(() => {
    const blocks = buildBlocks(withoutHandoff(events, seed));
    return changesOnly ? blocks.filter(b => b.kind === 'files') : transcriptRows(blocks);
  }, [events, seed, changesOnly]);
  return <section ref={section} className="tx-past-segment" aria-label={agentNames[segment.provider]}>
    <span className="tx-provider-boundary"><ProviderMark provider={segment.provider} size={14} /> {agentNames[segment.provider]}</span>
    {loading && <small className="muted">{t('common.loading')}</small>}
    {error && <button className="link-btn" type="button" onClick={() => setRequest({ ...request })}>{t('tx.earlierError')} · {t('common.retry')}</button>}
    {!error && !loading && before !== undefined && <button className="link-btn" type="button" onClick={() => setRequest({ before })}>{t('tx.loadEarlier')}</button>}
    <TranscriptProviderContext.Provider value={segment.provider}>
      <ImageSessionContext.Provider value={{ session: segment }}>
        <OpenActivitiesContext.Provider value={openActivities}>
          {rows.map(b => Array.isArray(b) ? <ActivityGroup key={b[0].key} blocks={b} active={false} /> : <BlockView key={b.key} block={b} readMore={readMore} />)}
        </OpenActivitiesContext.Provider>
      </ImageSessionContext.Provider>
    </TranscriptProviderContext.Provider>
  </section>;
}

/** Historical segments use their own read cursors; active send/rewind/live cursors
 * always address exactly one provider record. */
export function ConversationHistory({ chat, changesOnly, redact, jumpTo, onJumped }: {
  chat: Conversation; changesOnly: boolean; redact: boolean;
  /** A message a search found in one of these parts. */
  jumpTo?: MessageTarget | null; onJumped?: () => void;
}) {
  const { t } = useT();
  const [visible, setVisible] = useState(1);
  const part = jumpTo ? chat.links.findIndex(link => sessionKey(link.from) === jumpTo.session) : -1;
  useEffect(() => { if (part >= 0) setVisible(n => Math.max(n, chat.links.length - part)); }, [part, chat.links.length]);
  const first = Math.max(0, chat.links.length - visible);
  return <>
    {first > 0 && <button type="button" className="link-btn" onClick={() => setVisible(n => n + 1)}>{t('tx.loadEarlier')}</button>}
    {chat.links.slice(first).map((link, i) => <PastSegment key={sessionKey(link.from) + redact} segment={link.from}
      seed={chat.links[first + i - 1]?.marker} changesOnly={changesOnly}
      jumpTo={first + i === part ? jumpTo?.message : undefined} onJumped={onJumped} />)}
    <span className="tx-provider-boundary"><ProviderMark provider={chat.head.provider} size={14} />
      {t('handover.continues', { name: agentNames[chat.head.provider] })}</span>
  </>;
}
