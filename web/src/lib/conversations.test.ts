import { expect, it } from 'vitest';
import { conversationMap, isSeedMessage, type ConversationLink } from './conversations';

it('resolves every segment to one head and hides only the matching handoff prompt', () => {
  const a = { provider: 'codex', id: 'a' } as const;
  const b = { provider: 'claude', id: 'b' } as const;
  const c = { provider: 'codex', id: 'c' } as const;
  const ab: ConversationLink = { from: a, to: b, marker: 'one', title: 'Original chat', pending: false, started_at: 1 };
  const bc = { ...ab, from: b, to: c, marker: 'two' };
  const chats = conversationMap([bc, ab]);
  expect(chats.get('codex:a')?.head).toEqual(c);
  expect(chats.get('claude:b')).toBe(chats.get('codex:c'));
  expect(conversationMap([ab, { ...bc, pending: true }]).get('codex:a')?.head).toEqual(b);
  expect(isSeedMessage('[SeeAgents handoff one]\ncontext', 'one')).toBe(true);
  expect(isSeedMessage('[SeeAgents handoff one]\ncontext', 'two')).toBe(false);
});
