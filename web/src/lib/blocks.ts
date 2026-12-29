import type { ChatEvent, SessionEvents } from '../types';
import { structuralShare } from './share';

export interface CommandItem {
  key: string;
  cmd: string;
  /** What the agent says it does. */
  note?: string;
  result: string | null;
  failed: boolean;
  /** Stopped by the person (or a restart) before it finished: neither failed nor done. */
  stopped?: boolean;
}

export interface FileItem {
  name: string;
  added: number;
  removed: number;
}

export type CommandsBlock = { kind: 'commands'; key: string; step_index?: number; items: CommandItem[] };
export type FilesBlock = { kind: 'files'; key: string; step_index?: number; items: FileItem[] };
export type DelegatedBlock = { kind: 'delegated'; key: string; step_index?: number; count: number };
export type WebItem = { key: string; kind: 'search' | 'fetch'; text: string; status: 'running' | 'done' | 'failed' };
export type WebBlock = { kind: 'web'; key: string; step_index?: number; items: WebItem[] };

export type Block =
  | { kind: 'user'; key: string; text: string; at?: string; editOnly?: boolean; step_index?: number }
  | { kind: 'interrupted'; key: string; step_index?: number; turn_id?: string }
  | { kind: 'say'; key: string; text: string; at?: string; message_id?: string; step_index?: number; turn_id?: string; truncated?: boolean; body_hash?: string }
  | { kind: 'error' | 'tool'; key: string; step_index?: number; text: string }
  | CommandsBlock
  | FilesBlock
  | DelegatedBlock
  | WebBlock;

export const eventKey = (e: Pick<ChatEvent, 'offset' | 'index'>) => `${e.offset}:${e.index}`;

/** Same content (a re-read transcript builds new objects for unchanged blocks). */
export function sameBlock(a: Block, b: Block): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind || a.key !== b.key || a.step_index !== b.step_index) return false;
  if (a.kind === 'interrupted' && b.kind === 'interrupted') return a.turn_id === b.turn_id;
  if (a.kind === 'user' && b.kind === 'user') return a.text === b.text && a.at === b.at && a.editOnly === b.editOnly;
  if (a.kind === 'say' && b.kind === 'say') return a.text === b.text && a.at === b.at && a.message_id === b.message_id && a.turn_id === b.turn_id && a.truncated === b.truncated && a.body_hash === b.body_hash;
  if ((a.kind === 'error' || a.kind === 'tool') && b.kind === a.kind) return a.text === b.text;
  if (a.kind === 'delegated' && b.kind === 'delegated') return a.count === b.count;
  if (a.kind === 'web' && b.kind === 'web') return a.items.length === b.items.length &&
    a.items.every((x, i) => {
      const y = b.items[i];
      return x.key === y.key && x.kind === y.kind && x.text === y.text && x.status === y.status;
    });
  if (a.kind === 'commands' && b.kind === 'commands') return a.items.length === b.items.length &&
    a.items.every((x, i) => {
      const y = b.items[i];
      return x.key === y.key && x.cmd === y.cmd && x.note === y.note && x.result === y.result && x.failed === y.failed;
    });
  if (a.kind === 'files' && b.kind === 'files') return a.items.length === b.items.length &&
    a.items.every((x, i) => {
      const y = b.items[i];
      return x.name === y.name && x.added === y.added && x.removed === y.removed;
    });
  return false;
}

/** Merge two pages of events: de-duplicated by key (newer copy wins), ordered by file position. */
export function mergeEvents(prev: ChatEvent[], next: ChatEvent[]): ChatEvent[] {
  if (prev.length === 0) return next;
  if (next.length === 0) return prev;
  const cmp = (a: ChatEvent, b: ChatEvent) => a.offset - b.offset || a.index - b.index;
  const ordered = (events: ChatEvent[]) => events.every((e, i) => i === 0 || cmp(events[i - 1], e) < 0);
  // Polls return ordered pages. Merge overlapping pages in linear time and keep
  // unchanged event objects (including the whole array on an unchanged poll).
  if (ordered(prev) && ordered(next)) {
    if (cmp(prev.at(-1)!, next[0]) < 0) return [...prev, ...next];
    const out: ChatEvent[] = [];
    let i = 0, j = 0;
    while (i < prev.length && j < next.length) {
      const order = cmp(prev[i], next[j]);
      if (order < 0) out.push(prev[i++]);
      else if (order > 0) out.push(next[j++]);
      else out.push(structuralShare(prev[i++], next[j++]));
    }
    while (i < prev.length) out.push(prev[i++]);
    while (j < next.length) out.push(next[j++]);
    return out.length === prev.length && out.every((e, k) => e === prev[k]) ? prev : out;
  }
  const map = new Map<string, ChatEvent>();
  for (const e of prev) map.set(eventKey(e), e);
  for (const e of next) map.set(eventKey(e), e);
  return [...map.values()].sort(cmp);
}

export function earlierCursor(page: SessionEvents): number | undefined {
  if (!page.has_older) return undefined;
  return page.next_before === undefined ? page.events[0]?.offset : page.next_before ?? undefined;
}

/** One contiguous loaded window. The cursor is independent of visible events
 * (empty scans through metadata/large records can still have older history). */
export interface HistoryWindow {
  events: ChatEvent[];
  cursor?: number;
  /** `plan_marks` of the pages read. */
  marks?: ChatEvent[];
}

/** agy can rewrite records before the newest page. If an overlapping provider
 * step moved to another byte offset, the two sets of file cursors are from
 * different layouts. Merging by byte key would duplicate or overwrite messages. */
function movedAgyStep(prior: ChatEvent[], next: ChatEvent[]): boolean {
  const offsets = new Map<number, number>();
  for (const e of next) if (e.step_index !== undefined) offsets.set(e.step_index, e.offset);
  return offsets.size > 0 && prior.some(e => e.step_index !== undefined &&
    offsets.has(e.step_index) && offsets.get(e.step_index) !== e.offset);
}

/** The nearest marks above the first loaded event. */
function joinMarks(prior: ChatEvent[] = [], next: ChatEvent[] = [], first = Infinity): ChatEvent[] | undefined {
  const all = mergeEvents(prior, next).filter(e => e.offset < first);
  let from = all.length;
  while (from > 0 && !all[--from].plan);
  const marks = all.slice(from);
  return structuralShare(prior, marks);
}

/** A poll can extend either end of the window, or replace it if the file was
 * shortened or a gap couldn't be bridged. Never leave an unpageable hole. */
export function applyNewestPage(prior: HistoryWindow, page: SessionEvents, replaceCached = false): HistoryWindow {
  const cursor = earlierCursor(page);
  const last = prior.events.at(-1);
  const end = page.events.at(-1);
  if (!replaceCached && !end && page.has_older && (last || prior.cursor !== undefined)) return prior;
  // A phone's first verified page supersedes its possibly rewound disk cache.
  if (replaceCached || !last || cursor === undefined || cursor > last.offset || (end && end.offset < last.offset) || movedAgyStep(prior.events, page.events)) {
    const events = structuralShare(prior.events, page.events);
    const marks = structuralShare(prior.marks, page.plan_marks);
    return events === prior.events && cursor === prior.cursor && marks === prior.marks ? prior : { events, cursor, marks };
  }
  const events = mergeEvents(prior.events, page.events);
  const next = prior.cursor === undefined ? undefined : Math.min(prior.cursor, cursor);
  const marks = joinMarks(prior.marks, page.plan_marks, events[0]?.offset);
  return events === prior.events && next === prior.cursor && marks === prior.marks ? prior : { events, cursor: next, marks };
}

/** An in-flight earlier read may have been overtaken by a poll/reset. */
export function prependEarlierPage(prior: HistoryWindow, before: number, page: SessionEvents): HistoryWindow {
  if (prior.cursor !== before) return prior;
  const cursor = earlierCursor(page);
  if ((page.has_older && cursor === undefined) || (cursor !== undefined && cursor >= before) ||
      page.events.some(e => e.offset >= before) || movedAgyStep(prior.events, page.events)) throw new Error('Invalid earlier page cursor');
  const events = mergeEvents(page.events, prior.events);
  return { events, cursor, marks: joinMarks(prior.marks, page.plan_marks, events[0]?.offset) };
}

/** Bridge pages missed between polls. After a long absence leave older history
 * to the pager instead of downloading the entire transcript in one request cycle. */
export async function fillEventGap(
  newest: SessionEvents,
  lastOffset: number | undefined,
  readBefore: (offset: number) => Promise<SessionEvents>,
): Promise<SessionEvents> {
  let page = newest;
  const pages = [newest.events];
  let marks = newest.plan_marks;
  let before = earlierCursor(page);
  while (lastOffset !== undefined && before !== undefined && before > lastOffset && pages.length < 5) {
    let older: SessionEvents;
    try {
      older = await readBefore(before);
    } catch {
      // We already have the latest events; the pager can retry this gap later.
      break;
    }
    const cursor = earlierCursor(older);
    if ((cursor !== undefined && cursor >= before) || (older.events.at(-1)?.offset ?? -1) >= before ||
        pages.some(events => movedAgyStep(events, older.events))) break;
    pages.push(older.events);
    marks = joinMarks(marks, older.plan_marks, older.events[0]?.offset);
    page = older;
    before = cursor;
  }
  return page === newest ? newest : { ...newest, events: pages.reverse().flat(), plan_marks: marks, has_older: page.has_older, next_before: before ?? null };
}

/** A command event that spawns a subagent (Claude `Task`/`Agent` tool, Codex `spawn_agent`). */
export function isDelegation(text: string): boolean {
  return /^(Task|Agent|spawn_agent|Subagent)\b/i.test(text.trim());
}

export function firstLine(text: string, max = 160): string {
  const line = text.split('\n').find((l) => l.trim()) ?? '';
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

export function diffCounts(text: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  const lines = text.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    // Only a file header pair: `+++i` and `---` are changed lines too.
    if (/^--- \S/.test(line) && /^\+\+\+ \S/.test(lines[i + 1] ?? '')) { i++; continue; }
    if (line.startsWith('+')) added += 1;
    else if (line.startsWith('-')) removed += 1;
  }
  return { added, removed };
}

/** Fold a flat event list into transcript blocks (collapsed command runs, file-change cards, …). */
export function buildBlocks(events: ChatEvent[], record?: (event: ChatEvent, targetKey: string) => void): Block[] {
  const blocks: Block[] = [];
  let cmds: CommandsBlock | null = null;
  let files: FilesBlock | null = null;
  let delegated: DelegatedBlock | null = null;
  let web: WebBlock | null = null;
  const commandIds = new Map<string, CommandItem>();
  // Keep web ids across interleaved commands and messages: the completion
  // can arrive after another block has already been opened. A code-mode call
  // can contain multiple web actions with the same result id.
  const webIds = new Map<string, Map<number | undefined, WebItem>>();
  const pendingWeb = new Map<WebItem, number | undefined>();

  const closeCommands = () => {
    if (!cmds) return;
    const lastItem = cmds.items[cmds.items.length - 1];
    const { key, step_index } = cmds;
    cmds = null;
    if (lastItem?.failed && lastItem.result) {
      blocks.push({ kind: 'error', key: `${key}:err`, step_index, text: firstLine(lastItem.result) });
    }
  };
  const closeAll = () => {
    closeCommands();
    files = null;
    delegated = null;
    web = null;
  };

  for (const e of events) {
    const key = eventKey(e);
    if (e.step_index !== undefined && e.kind !== 'result') {
      // A GENERIC result can belong to one call in a still-running batch.
      // Agy can omit result ids. Once the next planner step is recorded,
      // the earlier step's tool batch has returned to the planner.
      for (const [item, step] of pendingWeb) {
        if (step !== undefined && step < e.step_index) {
          item.status = 'done';
          pendingWeb.delete(item);
        }
      }
    }
    if (e.web) {
      let parts = e.tool_use_id ? webIds.get(e.tool_use_id) : undefined;
      const existing = parts?.get(e.web.part);
      if (existing) {
        if (e.web.status === 'failed' && existing.status !== 'failed') record?.(e, existing.key);
        // A repeated start or progress snapshot must not undo a terminal result.
        const terminal = existing.status !== 'running' && e.web.status === 'running';
        if (!terminal || !existing.text) {
          if (e.text.trim() || !existing.text) {
            existing.text = e.text;
            existing.kind = e.web.kind;
          }
        }
        if (!terminal) existing.status = e.web.status;
        if (existing.status !== 'running') pendingWeb.delete(existing);
        continue;
      }
      if (!web) {
        closeAll();
        web = { kind: 'web', key, step_index: e.step_index, items: [] };
        blocks.push(web);
      }
      const item: WebItem = { key, text: e.text, kind: e.web.kind, status: e.web.status };
      web.items.push(item);
      if (item.status === 'failed') record?.(e, item.key);
      if (e.tool_use_id) {
        if (!parts) webIds.set(e.tool_use_id, parts = new Map());
        parts.set(e.web.part, item);
      }
      if (item.status === 'running') pendingWeb.set(item, e.step_index);
    } else if (e.kind === 'user' || e.kind === 'assistant') {
      if (!e.text.trim()) continue;
      closeAll();
      // A new prompt ends any unreported calls from the previous turn.
      // Assistant commentary alone does not mean parallel calls finished.
      if (e.kind === 'user') {
        commandIds.clear();
        for (const item of pendingWeb.keys()) item.status = 'done';
        pendingWeb.clear();
      }
      const message = { key, text: e.text, at: e.timestamp || undefined };
      if (e.kind === 'user') {
        const editOnly = e.truncated || /\[REDACTED\]|\[가림\]/.test(e.text);
        blocks.push({ kind: 'user', ...message, editOnly, step_index: e.step_index });
      } else {
        blocks.push({ kind: 'say', ...message, message_id: e.message_id, step_index: e.step_index, turn_id: e.turn_id, truncated: e.truncated, body_hash: e.body_hash });
      }
    } else if (e.kind === 'interrupted') {
      // Calls cut off by the stop: a refused or aborted call comes back as an empty
      // failure (the agent's note to the model is hidden), an unanswered one not at all.
      const cut = new Set<CommandItem>([...commandIds.values(), ...(cmds?.items ?? [])]);
      for (const item of cut) {
        if (item.result === null || (item.failed && !item.result.trim())) {
          item.stopped = true;
          item.failed = false;
          item.result ??= '';
        }
      }
      closeAll();
      commandIds.clear();
      for (const item of pendingWeb.keys()) item.status = 'failed';
      pendingWeb.clear();
      blocks.push({ kind: 'interrupted', key, turn_id: e.turn_id });
    } else if (e.kind === 'tool') {
      // Non-shell tool calls are visible too; their results are not always recorded.
      closeAll();
      if (e.text.trim()) blocks.push({ kind: 'tool', key, step_index: e.step_index, text: e.text });
    } else if (e.kind === 'command') {
      web = null;
      files = null;
      if (isDelegation(e.text)) {
        closeCommands();
        if (delegated) {
          delegated.count += 1;
        } else {
          delegated = { kind: 'delegated', key, step_index: e.step_index, count: 1 };
          blocks.push(delegated);
        }
        continue;
      }
      delegated = null;
      if (!cmds) {
        cmds = { kind: 'commands', key, step_index: e.step_index, items: [] };
        blocks.push(cmds);
      }
      const item: CommandItem = { key, cmd: e.text, note: e.note, result: null, failed: false };
      cmds.items.push(item);
      if (e.tool_use_id) commandIds.set(e.tool_use_id, item);
    } else if (e.kind === 'result') {
      const webItems = e.tool_use_id ? webIds.get(e.tool_use_id) : undefined;
      if (webItems) {
        for (const item of webItems.values()) {
          if (e.failed && item.status !== 'failed') record?.(e, item.key);
          item.status = e.failed ? 'failed' : 'done';
          pendingWeb.delete(item);
        }
      }
      // Results of a delegation or an edit are noise unless they failed.
      const open: CommandsBlock | null = cmds;
      const target = e.tool_use_id ? commandIds.get(e.tool_use_id) : open?.items.slice().reverse().find(item => item.result === null);
      if (target && target.result === null) {
        target.result = e.text;
        target.failed = e.failed;
        if (e.failed) record?.(e, target.key);
      } else if (e.failed && !webItems && e.text.trim()) {
        closeAll();
        blocks.push({ kind: 'error', key, step_index: e.step_index,
          // Why a whole turn failed is shown in full.
          text: e.tool_use_id?.startsWith('turn:') ? e.text.trim() : firstLine(e.text) });
        record?.(e, key);
      }
    } else if (e.kind === 'diff') {
      web = null;
      closeCommands();
      delegated = null;
      if (!files) {
        files = { kind: 'files', key, step_index: e.step_index, items: [] };
        blocks.push(files);
      }
      record?.(e, files.key);
      const name = e.file || '—';
      const { added, removed } = diffCounts(e.text);
      const existing = files.items.find((f) => f.name === name);
      if (existing) {
        existing.added += added;
        existing.removed += removed;
      } else {
        files.items.push({ name, added, removed });
      }
    }
  }
  closeCommands();
  return blocks;
}

/** Keep the immutable prefix of a transcript. A visible user/assistant event
 * closes every open command/file/delegation block, so it is a safe rebuild
 * boundary even if the next poll adds results to an unfinished command. */
export function buildBlocksIncremental(previous: { events: ChatEvent[]; blocks: Block[] }, events: ChatEvent[]): Block[] {
  if (previous.events === events) return previous.blocks;
  let shared = 0;
  while (shared < previous.events.length && shared < events.length && previous.events[shared] === events[shared]) shared++;
  if (shared === previous.events.length && shared === events.length) return previous.blocks;
  // Command/file blocks can resume at the last visible message. Web ids may
  // cross assistant commentary, so rebuild from the prompt in such a turn.
  let boundary = -1;
  let webInTurn = false;
  for (let i = shared - 1; i >= 0; i--) {
    const event = events[i];
    if (event.web) webInTurn = true;
    if ((event.kind !== 'user' && event.kind !== 'assistant') || !event.text.trim()) continue;
    if (boundary < 0) boundary = i;
    if (event.kind === 'user') {
      if (webInTurn) boundary = i;
      break;
    }
  }
  if (webInTurn && boundary >= 0 && events[boundary].kind !== 'user') boundary = -1;
  if (boundary >= 0) {
    // A queued prompt can arrive before a prior call finishes. If a suffix
    // update references a web call in the immutable prefix, rebuild from
    // scratch rather than making a second row for the completion.
    // The same goes for a command whose result comes after the agent's comment.
    const suffix = events.slice(boundary);
    if (suffix.some(e => e.kind === 'interrupted') && events[boundary].kind !== 'user') return buildBlocks(events);
    const ids = new Set(suffix.filter(e => e.tool_use_id && (e.web || e.kind === 'result')).map(e => e.tool_use_id));
    if (ids.size && events.slice(0, boundary).some(e => (e.web || e.kind === 'command') && e.tool_use_id && ids.has(e.tool_use_id))) {
      return buildBlocks(events);
    }
    const at = previous.blocks.findIndex(block => block.key === eventKey(events[boundary]));
    if (at >= 0) return [...previous.blocks.slice(0, at), ...buildBlocks(events.slice(boundary))];
  }
  return buildBlocks(events);
}

export const REDACTION = /\[REDACTED\]|\[가림\]/g;

/** Split text around redaction markers: odd entries are markers. */
export function splitRedacted(text: string): string[] {
  if (!text.includes('[')) return [text];
  const out: string[] = [];
  let last = 0;
  for (const m of text.matchAll(REDACTION)) {
    const at = m.index ?? 0;
    out.push(text.slice(last, at), m[0]);
    last = at + m[0].length;
  }
  out.push(text.slice(last));
  return out;
}

/** Completed Markdown chunks and scan positions in the visible streaming response. */
export interface StreamBlocks {
  text: string;
  visible: number;
  done: string[];
  fence: string | null;
  lineStart: number;
  chunkStart: number;
}

/** A Markdown heading line (`# ` … `###### `). Only unindented, so list items keep theirs. */
export const ATX_HEADING = /^#{1,6}(?:[ \t]|$)/;

export function streamBlocks(text: string, previous?: StreamBlocks, visible = text.length): StreamBlocks {
  const base = previous && visible >= previous.visible &&
    (text === previous.text || text.startsWith(previous.text.slice(0, previous.visible))) ? previous : undefined;
  let lineStart = base?.lineStart ?? 0;
  let chunkStart = base?.chunkStart ?? 0;
  let fence = base?.fence ?? null;
  const added: string[] = [];
  const start = base?.visible ?? 0;
  const delta = text.slice(start, visible);
  for (let i = delta.indexOf('\n'); i >= 0; i = delta.indexOf('\n', i + 1)) {
    const end = start + i;
    const line = text.slice(lineStart, end);
    const mark = /^\s{0,3}(`{3,}|~{3,})/.exec(line)?.[1];
    if (mark) {
      if (!fence) fence = mark;
      else if (mark[0] === fence[0] && mark.length >= fence.length) fence = null;
    } else if (!fence && !line.trim()) {
      if (lineStart > chunkStart) added.push(text.slice(chunkStart, lineStart - 1));
      chunkStart = end + 1;
    } else if (!fence && ATX_HEADING.test(line)) {
      // A heading is a block of its own: render it as soon as its line ends.
      if (lineStart > chunkStart) added.push(text.slice(chunkStart, lineStart - 1));
      added.push(line);
      chunkStart = end + 1;
    }
    lineStart = end + 1;
  }
  const done = base?.done ?? [];
  return { text, visible, done: added.length ? [...done, ...added] : done, fence, lineStart, chunkStart };
}
