import type { BoardProvider, PaneRef } from '../types';
import { sessionKey } from './status';

export interface ConversationLink {
  from: PaneRef;
  to: PaneRef;
  title: string;
  marker: string;
  pending: boolean;
  started_at: number;
}

export interface Conversation {
  root: PaneRef;
  head: PaneRef;
  title: string;
  links: ConversationLink[];
}

export const agentNames: Record<BoardProvider, string> = { codex: 'Codex', claude: 'Claude', antigravity: 'Antigravity' };

/** Agents a conversation can move to: only those turned on in Settings (a turned-off one is not on the board). */
export function handoffTargets(current: BoardProvider, enabled: Partial<Record<BoardProvider, boolean>>): BoardProvider[] {
  return (Object.keys(agentNames) as BoardProvider[]).filter(p => p !== current && enabled[p]);
}

/** Resolve any historical segment to its chat, including links returned out of order. */
export function conversationMap(links: readonly ConversationLink[]): Map<string, Conversation> {
  const next = new Map(links.filter(link => !link.pending).map(l => [sessionKey(l.from), l]));
  const targets = new Set([...next.values()].map(l => sessionKey(l.to)));
  const result = new Map<string, Conversation>();
  for (const [key, first] of next) {
    if (targets.has(key)) continue;
    const chain: ConversationLink[] = [];
    const chat: Conversation = { root: first.from, title: first.title, head: first.from, links: chain };
    let link: ConversationLink | undefined = first;
    result.set(key, chat);
    while (link && !result.has(sessionKey(link.to))) {
      chain.push(link);
      chat.head = link.to;
      result.set(sessionKey(link.to), chat);
      link = next.get(sessionKey(link.to));
    }
  }
  return result;
}

export function isSeedMessage(text: string, marker?: string): boolean {
  return Boolean(marker && text.startsWith(`[SeeAgents handoff ${marker}]\n`));
}
