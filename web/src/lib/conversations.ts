import type { BoardProvider, ChatEvent, PaneRef } from '../types';
import { sessionKey } from './status';

export interface ConversationLink {
  from: PaneRef;
  to: PaneRef;
  title: string;
  marker: string;
  pending: boolean;
  started_at: number;
  /** `to` is a rewind or branch of the session `from` was switched to. */
  branch?: boolean;
}

export interface Conversation {
  root: PaneRef;
  head: PaneRef;
  links: ConversationLink[];
}

export const agentNames: Record<BoardProvider, string> = { codex: 'Codex', claude: 'Claude', antigravity: 'Antigravity' };

/** Agents a conversation can move to: only those turned on in Settings (a turned-off one is not on the board). */
export function handoffTargets(current: BoardProvider, enabled: Partial<Record<BoardProvider, boolean>>): BoardProvider[] {
  return (Object.keys(agentNames) as BoardProvider[]).filter(p => p !== current && enabled[p]);
}

/** The links from `start` on, one after the other; a damaged list may lead back to itself. */
function follow(start: PaneRef, links: Map<string, ConversationLink>, side: 'from' | 'to'): ConversationLink[] {
  const seen = new Set([sessionKey(start)]);
  const found: ConversationLink[] = [];
  let link = links.get(sessionKey(start));
  while (link && !seen.has(sessionKey(link[side]))) {
    found.push(link);
    seen.add(sessionKey(link[side]));
    link = links.get(sessionKey(link[side]));
  }
  return found;
}

/** Resolve any historical segment to its chat, including links returned out of order.
 * A branch is a chat of its own, after the same earlier segments. */
export function conversationMap(links: readonly ConversationLink[]): Map<string, Conversation> {
  const known = links.filter(link => !link.pending);
  const next = new Map(known.filter(l => !l.branch).map(l => [sessionKey(l.from), l]));
  const previous = new Map(known.map(l => [sessionKey(l.to), l]));
  const chats = new Map<string, Conversation>();
  const result = new Map<string, Conversation>();
  for (const start of known.flatMap(l => [l.from, l.to])) {
    const head = follow(start, next, 'to').at(-1)?.to ?? start;
    let chat = chats.get(sessionKey(head));
    if (!chat) {
      const chain = follow(head, previous, 'from').reverse();
      chat = { root: chain[0]?.from ?? head, head, links: chain };
      chats.set(sessionKey(head), chat);
    }
    result.set(sessionKey(start), chat);
  }
  return result;
}

/** The sessions without the earlier parts of a conversation: only the one it goes on in is listed. */
export function headsOnly<T extends PaneRef>(sessions: T[], chats: Map<string, Conversation>): T[] {
  return sessions.filter(s => {
    const chat = chats.get(sessionKey(s));
    return !chat || sessionKey(chat.head) === sessionKey(s);
  });
}

const MARKER = /^\s*\[SeeAgents handoff ([\w-]+)\]\s*/;

/** The events without the summary the known handoff `marker` started the session with.
 * Of one whose link is missing only the marker line goes. */
export function withoutHandoff(events: ChatEvent[], marker?: string): ChatEvent[] {
  if (!events.some(e => e.kind === 'user' && MARKER.test(e.text))) return events;
  return events.flatMap(e => {
    const found = e.kind === 'user' && MARKER.exec(e.text);
    if (!found) return [e];
    return found[1] === marker ? [] : [{ ...e, text: e.text.slice(found[0].length) }];
  });
}
