import { UserMessageContent } from './MessageImages';
import { MaskedContent } from './MaskedContent';
import { useSettings } from '../state/app';
import { chapterKey } from '../lib/chapterKey';
import { previewTarget } from '../lib/previews';
import { IconButton, InlineError } from './common';
import { RewindAction } from './RewindDialog';
import type { RewindTarget } from '../lib/checkpoints';
import { createContext, memo, useContext, useLayoutEffect, useMemo, useState, type ReactNode } from 'react';
import type { RecapTarget } from '../lib/returnSummary';
import { AuthHelpContext, AuthNotice, hasAuthNotice } from './AuthNotice';
import { isAuthFailure } from '../lib/authFailure';
import { Bookmark, Check, GitFork, ChevronDown, ChevronRight, ExternalLink, Globe, LoaderCircle, Monitor, Pencil, RotateCcw, TriangleAlert } from 'lucide-react';
import { phoneMode } from '../lib/phone';
import { openWebLink } from '../lib/recentPrs';
import { useT } from '../i18n';
import { firstLine, sameBlock, type Block, type CommandItem, type WebItem } from '../lib/blocks';
import { findLinks, type FoundLink } from '../lib/links';
import { dateFormat, fmtMessageTime } from '../lib/format';
import { useClock } from '../state/app';
import { CopyButton, RichText } from './ui';
import { Markdown } from './Markdown';
import { PhonePreviewDialog } from './Previews';
import { commandCounts, summaryStyle } from '../lib/commandSummary';
import type { ProviderKind } from '../types';

/** Whose transcript this is, so tool groups can be worded the way that app words them. */
export const TranscriptProviderContext = createContext<ProviderKind | undefined>(undefined);

export const RecapTargetContext = createContext<RecapTarget | null>(null);

/** What is open in one transcript. A row that earlier activities join gets another key
 * and is mounted again, so its state is also kept here, by the keys of its events. */
export class OpenActivities {
  readonly keys = new Set<string>();
  /** The jump whose destination the reader closed again. */
  dismissed: RecapTarget | null = null;
}
export const OpenActivitiesContext = createContext<OpenActivities | null>(null);

/** From the inside out: one command, one block of commands or searches, a group of blocks. */
const LEVELS = ['item', 'block', 'group'] as const;

const activityKeys = (block: Block) =>
  block.kind === 'commands' || block.kind === 'web' ? block.items.map(i => i.key) : [block.key];

/** Open for each requested destination, preserving a subsequent manual collapse. */
function useReveal(wanted: RecapTarget | null, level: typeof LEVELS[number], keys: () => string[]) {
  const saved = useContext(OpenActivitiesContext);
  const [handled, setHandled] = useState(wanted);
  const isSaved = (at: string) => Boolean(saved?.keys.size) && keys().some(key => saved!.keys.has(`${at}:${key}`));
  const [open, setOpen] = useState(() => isSaved(level) || Boolean(wanted) && saved?.dismissed !== wanted);
  if (handled !== wanted) {
    setHandled(wanted);
    if (wanted && saved?.dismissed !== wanted) setOpen(true);
  }
  useLayoutEffect(() => {
    if (open) for (const key of keys()) saved?.keys.add(`${level}:${key}`);
    // Only what opened it: the keys that join later are found through the first ones.
  }, [open]);
  const toggle = () => {
    if (open && saved) {
      // Closing also forgets what was open inside.
      for (const inner of LEVELS.slice(0, LEVELS.indexOf(level) + 1)) for (const key of keys()) saved.keys.delete(`${inner}:${key}`);
      saved.dismissed = wanted ?? saved.dismissed;
    }
    setOpen(!open);
  };
  return { open, setOpen, toggle, isSaved };
}

/** One command in an expanded group: status shape, first line, and the full command and output on demand. */
function CommandRow({ item }: { item: CommandItem }) {
  const { t } = useT();
  const target = useContext(RecapTargetContext);
  const { open, toggle } = useReveal(target?.item === item.key ? target : null, 'item', () => [item.key]);
  const shape = item.stopped ? '■' : item.result === null ? '…' : item.failed ? '▲' : '✓';
  const state = item.stopped ? t('tx.cmdStopped') : item.result === null ? t('tx.cmdRunning') : item.failed ? t('status.failed') : t('tx.cmdOk');
  return (
    <li data-recap-item={item.key} className={item.failed ? 'ev-failed' : item.stopped ? 'ev-stopped' : undefined}>
      <div className="tx-cmd-line">
        <button type="button" className="tx-cmd-toggle" aria-expanded={open} onClick={toggle}>
          {open ? <ChevronDown size={12} aria-hidden="true" /> : <ChevronRight size={12} aria-hidden="true" />}
          <span className="tx-cmd-shape" aria-hidden="true">
            {shape}
          </span>
          <span className="sr-only">{state}: </span>
          {item.note ? <span title={firstLine(item.cmd, 300)}>{item.note}</span> : <span className="cmd">{firstLine(item.cmd, 80)}</span>}
        </button>
        <CopyButton text={item.cmd} label={t('act.copyCommand')} />
      </div>
      {open && (
        <div className="tx-cmd-detail">
          <pre className="tx-cmd-out"><RichText text={item.cmd} /></pre>
          {item.result !== null ? (
            <>
              <pre className="tx-cmd-out">
                <RichText text={item.result || t('tx.noOutput')} />
              </pre>
              {item.result && (
                <span className="tx-cmd-acts">
                  <CopyButton text={item.result} label={t('act.copyOutput')} />
                </span>
              )}
            </>
          ) : (
            <p className="muted small">{t('tx.cmdRunning')}</p>
          )}
        </div>
      )}
    </li>
  );
}

/** A folded run of work is named after its latest command, as the agent describes it. */
const moreThan = (t: ReturnType<typeof useT>['t'], what: string, n: number) => n > 0 ? t('tx.andMore', { what, n }) : what;

/** Kept out of the heading while private details are hidden: only the list below is blurred. */
function useSaid(items: CommandItem[]) {
  const { settings } = useSettings();
  return settings.privacy.mask ? undefined : items.at(-1)?.note;
}

const CommandGroup = memo(function CommandGroup({ block, expanded = false }: { block: Extract<Block, { kind: 'commands' }>; expanded?: boolean }) {
  const { t } = useT();
  const target = useContext(RecapTargetContext);
  const { open, toggle } = useReveal(target?.block === block.key ? target : null, 'block', () => activityKeys(block));
  const failed = block.items.some((i) => i.failed);
  const stopped = !failed && block.items.some((i) => i.stopped);
  const style = summaryStyle(useContext(TranscriptProviderContext));
  const counts = commandCounts(block.items);
  const kinds = counts.map(([k]) => t(`tx.cmdKind_${k}`)).join(', ');
  const said = useSaid(block.items);
  const label = said ? moreThan(t, said, block.items.length - 1) : style === 'counts'
    ? counts.map(([k, n]) => t(`tx.cmdCount_${k}`, { n })).join(' · ')
    : style === 'kinds'
      ? kinds.charAt(0).toUpperCase() + kinds.slice(1)
      : t('tx.ranCommands', { n: block.items.length });
  return (
    <div className="tx-cmds" data-block-key={block.key}>
      {!expanded && <button type="button" className="tx-cmds-toggle" aria-expanded={open} onClick={toggle}>
        {label}
        {failed && <span className="st-failed"> ▲ {t('status.failed')}</span>}
        {stopped && <span className="st-stopped"> ■ {t('tx.cmdStopped')}</span>} <span aria-hidden="true">{open ? '⌄' : '›'}</span>
      </button>}
      {(expanded || open) && (
        <MaskedContent><ul className="tx-cmd-list">
          {block.items.map((item) => (
            <CommandRow key={item.key} item={item} />
          ))}
        </ul></MaskedContent>
      )}
    </div>
  );
});

function WebStatus({ status }: { status: WebItem['status'] }) {
  const { t } = useT();
  const label = t(status === 'running' ? 'tx.cmdRunning' : status === 'failed' ? 'status.failed' : 'tx.cmdOk');
  return <span className={`tx-web-status${status === 'failed' ? ' st-failed' : ''}`} title={label}>
    {status === 'running' ? <LoaderCircle size={13} className="spin" aria-hidden="true" /> :
      status === 'failed' ? <TriangleAlert size={13} aria-hidden="true" /> : <Check size={13} aria-hidden="true" />}
    <span className="sr-only">{label}</span>
  </span>;
}

const WebGroup = memo(function WebGroup({ block, active, expanded = false }: { block: Extract<Block, { kind: 'web' }>; active: boolean; expanded?: boolean }) {
  const { t } = useT();
  const target = useContext(RecapTargetContext);
  const { open, toggle } = useReveal(target?.block === block.key ? target : null, 'block', () => activityKeys(block));
  const searches = block.items.filter(item => item.kind === 'search').length;
  const pages = block.items.length - searches;
  const label = [
    searches > 0 && t('tx.webSearchCount', { n: searches }),
    pages > 0 && t('tx.webPageCount', { n: pages }),
  ].filter(Boolean).join(' · ');
  const statusOf = (item: WebItem) => !active && item.status === 'running' ? 'done' : item.status;
  const status = block.items.some(item => statusOf(item) === 'running') ? 'running' :
    block.items.some(item => item.status === 'failed') ? 'failed' : 'done';
  return <div className="tx-cmds tx-web" data-block-key={block.key}>
    {!expanded && <button type="button" className="tx-cmds-toggle tx-web-toggle" aria-expanded={open} onClick={toggle}>
      {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
      <Globe size={14} aria-hidden="true" />
      <span className="tx-web-label">{label}</span>
      <WebStatus status={status} />
    </button>}
    {(expanded || open) && <MaskedContent><ul className="tx-cmd-list tx-web-list">
      {block.items.map(item => <li key={item.key} data-recap-item={item.key}>
        <WebStatus status={statusOf(item)} />
        <div className="tx-web-detail">
          <span className="muted">{t(item.kind === 'search' ? 'tx.webSearch' : 'tx.webPage')}</span>
          {item.text && <span className="tx-web-text"><RichText text={item.text} /></span>}
        </div>
      </li>)}
    </ul></MaskedContent>}
  </div>;
});

/** Keep message and error boundaries visible while folding consecutive activity rows.
 * A single activity is a list too, so that it stays the same row when others join it. */
export function transcriptRows(blocks: Block[]): (Block | Block[])[] {
  const rows: (Block | Block[])[] = [];
  let activity: Block[] = [];
  const flush = () => {
    if (activity.length) rows.push(activity);
    activity = [];
  };
  for (const block of blocks) {
    if (block.kind === 'user' || block.kind === 'say' || block.kind === 'error' || block.kind === 'interrupted') {
      flush();
      rows.push(block);
    } else activity.push(block);
  }
  flush();
  return rows;
}

/** Consecutive activities: one is shown as it is, more are folded under a heading. */
export const ActivityGroup = memo(function ActivityGroup({ blocks, active }: { blocks: Block[]; active: boolean }) {
  const { t } = useT();
  const target = useContext(RecapTargetContext);
  const grouped = blocks.length > 1;
  const { open, setOpen, toggle, isSaved } = useReveal(grouped && target && blocks.some(b => b.key === target.block) ? target : null,
    'group', () => blocks.flatMap(activityKeys));
  const [wasGrouped, setWasGrouped] = useState(false);
  if (grouped !== wasGrouped) {
    setWasGrouped(grouped);
    // An activity that was open on its own stays open under the new heading.
    if (grouped && !open && isSaved('block')) setOpen(true);
  }
  const count = blocks.reduce((n, b) => n + ('items' in b ? b.items.length : b.kind === 'delegated' ? b.count : 1), 0);
  const said = useSaid(blocks.flatMap(b => b.kind === 'commands' ? b.items : []));
  const details = useMemo(() => {
    const rows: { block: Block; count: number }[] = [];
    for (const block of blocks) {
      const previous = rows.at(-1);
      if (block.kind === 'tool' && previous?.block.kind === 'tool' && block.text === previous.block.text) previous.count++;
      else rows.push({ block, count: 1 });
    }
    return rows;
  }, [blocks]);
  const failed = blocks.some(b => b.kind === 'commands' && b.items.some(i => i.failed) ||
    b.kind === 'web' && b.items.some(i => i.status === 'failed'));
  const stopped = !failed && blocks.some(b => b.kind === 'commands' && b.items.some(i => i.stopped));
  return <div className={grouped ? 'tx-cmds tx-activity' : 'tx-activity-one'} data-block-key={blocks[0].key}>
    {grouped && <button type="button" className="tx-cmds-toggle" aria-expanded={open} onClick={toggle}>
      {open ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />}
      <span>{said ? moreThan(t, said, count - 1) : t('tx.activityCount', { n: count })}</span>
      {failed && <span className="st-failed"> ▲ {t('status.failed')}</span>}
      {stopped && <span className="st-stopped"> ■ {t('tx.cmdStopped')}</span>}
    </button>}
    {(open || !grouped) && <div className={grouped ? 'tx-activity-items' : undefined}>{details.map(({ block: b, count }) =>
      b.kind === 'tool' && count > 1 ? <p key={b.key} className="muted small tx-tool"><RichText text={b.text} /> × {count}</p> :
      <BlockView key={b.key} block={b} webActive={b.kind === 'web' && active} />)}</div>}
  </div>;
  // Rows are listed anew on each read; only searches look different while a turn runs.
}, (a, b) => a.blocks.length === b.blocks.length && a.blocks.every((x, i) => sameBlock(x, b.blocks[i])) &&
  (a.active === b.active || !a.blocks.some(x => x.kind === 'web')));

const FULL_DATE: Intl.DateTimeFormatOptions = { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric' };

/** Copy, time and (for the last prompt) edit / send again: shown under a message on hover or focus. */
function MsgActions({ text, at, children, end }: { text: string; at?: string; children?: ReactNode; end?: boolean }) {
  const { t, lang } = useT();
  const clock = useClock();
  const time = at ? Date.parse(at) : NaN;
  return (
    <div className={`tx-acts${end ? ' tx-acts-end' : ''}`}>
      <CopyButton text={text} label={t('act.copyMessage')} />
      {children}
      {Number.isFinite(time) && (
        <time className="tx-time" dateTime={at} title={dateFormat(lang, FULL_DATE).format(time)}>
          {fmtMessageTime(time, lang, clock)}
        </time>
      )}
    </div>
  );
}

/** Long prompts (pasted specs, scheduled-task instructions) are clipped to this many lines until expanded. */
const USER_CLIP_LINES = 12;
const USER_CLIP_CHARS = 1200;

/** What a user message can do from its action row (only the last prompt gets these). */
export interface PromptActions {
  onEdit: (text: string) => void;
  onResend: (text: string) => void;
}

/** Whether a prompt is clipped until expanded (shared with the bubble shown before it is recorded). */
export function isLongUserText(text: string) {
  return text.length > USER_CLIP_CHARS || text.split('\n').length > USER_CLIP_LINES;
}

function UserBubble({ text, at, actions, editOnly, rewind, chapter, messageKey }: { text: string; at?: string; actions?: PromptActions; editOnly?: boolean; rewind?: () => void; chapter?: ReactNode; messageKey?: string }) {
  const { t } = useT();
  const long = isLongUserText(text);
  const [open, setOpen] = useState(false);
  const clipped = long && !open;
  return (
    <div className="tx-msg tx-msg-user" tabIndex={-1} data-message-key={messageKey} data-block-key={messageKey}>
      <MaskedContent><div className={clipped ? 'tx-user tx-user-clipped' : 'tx-user'}>
        <span className="sr-only">{t('ev.user')}: </span>
        <UserMessageContent text={text} />
        {long && (
          <button type="button" className="link-btn tx-user-more" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
            {open ? t('tx.showLess') : t('tx.showMore')}
          </button>
        )}
      </div></MaskedContent>
      <MsgActions text={text} at={at} end>
        {rewind && <RewindAction onClick={rewind} />}
        {chapter}
        {actions && (
          <>
            <IconButton className="icon-sm" label={t('act.edit')} onClick={() => actions.onEdit(text)}>
              <Pencil size={14} aria-hidden="true" />
            </IconButton>
            {!editOnly && (
              <IconButton className="icon-sm" label={t('act.resend')} onClick={() => actions.onResend(text)}>
                <RotateCcw size={14} aria-hidden="true" />
              </IconButton>
            )}
          </>
        )}
      </MsgActions>
    </div>
  );
}

/** Keep the meaningful tail of a long path: `…/repo/src/file.rs`. */
export function shortPath(path: string, keep = 3): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts.length <= keep ? path : `…/${parts.slice(-keep).join('/')}`;
}

/** "Open" buttons for web addresses in an agent's message (dev servers first-class). */
export function LinkButtons({ text }: { text: string }) {
  const { t } = useT();
  const onPhone = phoneMode();
  // A phone reaches only plain `http:` servers of the computer.
  const links = useMemo(() => findLinks(text).filter(l => !onPhone || !l.local || previewTarget(l.url)), [text, onPhone]);
  const [preview, setPreview] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  if (links.length === 0) return null;
  const open = ({ url, local }: FoundLink) => {
    setFailed(null);
    if (onPhone && local) return setPreview(url);
    if (onPhone) {
      window.open(url, '_blank', 'noopener,noreferrer');
      return;
    }
    openWebLink(url).catch(() => {
      // Plain browsers can still open it themselves.
      if (!window.open(url, '_blank', 'noopener,noreferrer')) setFailed(url);
    });
  };
  return (
    <div className="link-buttons">
      {links.map((l) => (
        <button key={l.url} type="button" className="link-card" title={l.url} onClick={() => open(l)}>
          {l.local ? <Monitor size={14} aria-hidden="true" /> : <Globe size={14} aria-hidden="true" />}
          <span className="link-card-label">{l.label}</span>
          <span className="link-card-open">
            {t('tx.openLink')}
            <ExternalLink size={12} aria-hidden="true" />
          </span>
        </button>
      ))}
      {failed && <InlineError as="span" className="small" announce={false}>{t('tx.openLinkFailed')}</InlineError>}
      {preview && <PhonePreviewDialog url={preview} onClose={() => setPreview(null)} />}
    </div>
  );
}

export const BlockView = memo(function BlockView({ block, readMore, actions, rewind, fork, chapterName, chapterSaved, onChapter, webActive = false }: { block: Block; readMore?: (key: string) => void; actions?: PromptActions; rewind?: (target: RewindTarget) => void; fork?: (target: RewindTarget) => void; chapterName?: string | null; chapterSaved?: string; onChapter?: (key: string, name: string | null) => void; webActive?: boolean }) {
  const { t } = useT();
  const authHelp = useContext(AuthHelpContext);
  const chapterLabel =t(chapterName ? 'chapter.remove' : 'chapter.pin');
  const chapter = onChapter && (block.kind === 'user' || block.kind === 'say') && (
    <IconButton className={`icon-sm${chapterName ? ' chapter-pinned' : ''}`} label={chapterLabel}
      aria-pressed={Boolean(chapterName)} onClick={() => onChapter(chapterSaved ?? chapterKey(block), chapterName ? null : firstLine(block.text))}>
      <Bookmark size={14} fill={chapterName ? 'currentColor' : 'none'} aria-hidden="true" />
    </IconButton>
  );
  switch (block.kind) {
    case 'user':
      return <UserBubble chapter={chapter} messageKey={block.key} text={block.text} at={block.at} actions={actions} editOnly={block.editOnly} rewind={rewind && (() => rewind({ offset: Number(block.key.split(':')[0]), text: block.text, at: block.at, editOnly: block.editOnly }))} />;
    case 'say':
      if (authHelp?.provider === 'claude' && isAuthFailure(block.text)) {
        return <AuthNotice raw={block.text.trim()} blockKey={block.key} />;
      }
      return (
        <div className="tx-msg" tabIndex={-1} data-message-key={block.key} data-block-key={block.key}>
          <MaskedContent><Markdown text={block.text} blockKey={block.key} /></MaskedContent>
          {block.truncated && block.body_hash && readMore && <button type="button" className="link-btn small" onClick={() => readMore(block.key)}>{t('tx.readMore')}</button>}
          <LinkButtons text={block.text} />
          <MsgActions text={block.text} at={block.at}>
            {fork && <IconButton className="icon-sm" label={t('chapter.fork')}
              onClick={() => fork({ offset: Number(block.key.split(':')[0]), text: block.text, at: block.at, after: true })}><GitFork size={14} aria-hidden="true" /></IconButton>}
            {chapter}
          </MsgActions>
        </div>
      );
    case 'interrupted':
      return <p className="small muted" data-block-key={block.key}>{t('tx.interrupted')}</p>;
    case 'error':
      if (hasAuthNotice(authHelp) && isAuthFailure(block.text)) {
        return <AuthNotice raw={block.text} blockKey={block.key} />;
      }
      return (
        <p className="tx-error" data-block-key={block.key}>
          <span aria-hidden="true">▲ </span>
          <span className="sr-only">{t('ev.error')}: </span>
          <RichText text={block.text} />
        </p>
      );
    case 'tool':
      return <p className="muted small tx-tool" data-block-key={block.key}><span className="sr-only">{t('ev.tool')}: </span><RichText text={block.text} /></p>;
    case 'commands':
      return <CommandGroup block={block} />;
    case 'web':
      return <WebGroup block={block} active={webActive} />;
    case 'files':
      return (
        <div className="tx-files" data-block-key={block.key}>
          <span className="tx-files-head">{t('tx.filesChanged', { n: block.items.length })}</span>
          <ul>
            {block.items.map((f) => (
              <li key={f.name} data-recap-file={f.name}>
                <span className="file-name" title={f.name}>
                  {shortPath(f.name)}
                </span>
                <span className="file-diff">
                  {f.added > 0 && <span className="add">+{f.added}</span>}
                  {f.removed > 0 && <span className="del">−{f.removed}</span>}
                </span>
              </li>
            ))}
          </ul>
        </div>
      );
    case 'delegated':
      return (
        <p className="tx-note" data-block-key={block.key}>
          <span aria-hidden="true">⑂ </span>
          {t('tx.delegated', { n: block.count })}
        </p>
      );
  }
  // A transcript re-read builds new block objects: unchanged ones skip rendering.
}, (a, b) => sameBlock(a.block, b.block) && a.actions === b.actions && a.rewind === b.rewind && a.fork === b.fork && a.chapterName === b.chapterName && a.onChapter === b.onChapter && a.webActive === b.webActive);
