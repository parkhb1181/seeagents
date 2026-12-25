import { expect, it } from 'vitest';
import type { ChatEvent } from '../types';
import { conversationMap, withoutHandoff, type ConversationLink } from './conversations';

const a = { provider: 'codex', id: 'a' } as const;
const b = { provider: 'claude', id: 'b' } as const;
const c = { provider: 'codex', id: 'c' } as const;
const ab: ConversationLink = { from: a, to: b, marker: 'one', title: 'Original chat', pending: false, started_at: 1 };
const bc: ConversationLink = { ...ab, from: b, to: c, marker: 'two' };

it('resolves every segment to one head', () => {
  const chats = conversationMap([bc, ab]);
  expect(chats.get('codex:a')?.head).toEqual(c);
  expect(chats.get('claude:b')).toBe(chats.get('codex:c'));
  expect(chats.get('codex:c')).toMatchObject({ root: a, links: [ab, bc] });
  expect(conversationMap([ab, { ...bc, pending: true }]).get('codex:a')?.head).toEqual(b);
  expect(conversationMap([ab, { ...bc, to: a }]).size).toBe(2);
});

it('shows a branch after the same earlier parts, beside the session it left', () => {
  const branch: ConversationLink = { ...bc, to: { provider: 'codex', id: 'branch' }, branch: true };
  for (const links of [[branch, bc, ab], [ab, bc, branch]]) {
    const chats = conversationMap(links);
    expect(chats.get('codex:a')?.head).toEqual(c);
    expect(chats.get('codex:c')?.links).toEqual([ab, bc]);
    expect(chats.get('codex:branch')).toEqual({ root: a, head: branch.to, links: [ab, branch] });
  }
  // Switched itself, it goes on as one conversation.
  const on: ConversationLink = { ...ab, from: branch.to, to: { provider: 'claude', id: 'd' } };
  const chats = conversationMap([branch, ab, bc, on]);
  expect(chats.get('codex:branch')).toBe(chats.get('claude:d'));
  expect(chats.get('claude:d')).toEqual({ root: a, head: on.to, links: [ab, branch, on] });
});

it('hides the summary of the known handoff and never shows a marker line', () => {
  const event = (kind: ChatEvent['kind'], text: string): ChatEvent => ({ offset: 0, index: 0, kind, text, file: '', failed: false, timestamp: '' });
  const seed = event('user', '[SeeAgents handoff one]\nContinue this work.');
  const rest = [event('user', 'Go on'), event('assistant', '[SeeAgents handoff one] is a marker')];
  expect(withoutHandoff([seed, ...rest], 'one')).toEqual(rest);
  expect(withoutHandoff([seed, ...rest])).toEqual([event('user', 'Continue this work.'), ...rest]);
  expect(withoutHandoff([seed], 'two')).toEqual([event('user', 'Continue this work.')]);
  expect(withoutHandoff(rest, 'one')).toBe(rest);
});
