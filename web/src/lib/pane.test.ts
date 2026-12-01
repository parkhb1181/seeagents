import { describe, expect, it } from 'vitest';
import type { PaneRef, SendSessionPromptResp } from '../types';
import { canStopTurn, deliveredTo, phoneHasTranscript } from './pane';

const source: PaneRef = { provider: 'claude', id: 'original' };
const delivered: SendSessionPromptResp = { ok: true, mode: 'owned', target: 'agent', auto_sent: true, hint: null };

describe('composer delivery', () => {
  it('follows the returned branch without claiming the original', () => {
    expect(deliveredTo(source, { ...delivered, session_id: 'branch' })).toEqual({ provider: 'claude', id: 'branch' });
    expect(deliveredTo(source, delivered)).toEqual(source);
  });

  it('leaves a clipboard handoff pending manual delivery', () => {
    const handoff = { ...delivered, mode: 'native_app' as const, auto_sent: false };
    expect(deliveredTo({ provider: 'antigravity', id: 'conversation' }, handoff)).toBeNull();
    expect(deliveredTo(source, { ...delivered, auto_sent: false })).toBeNull();
  });

  it('keeps Stop available for an owned live turn even when the board has aged out', () => {
    expect(canStopTurn(true, 'done', true)).toBe(true);
    expect(canStopTurn(true, 'done', false)).toBe(false);
    expect(canStopTurn(false, 'running', true)).toBe(false);
  });
});

it('only reads transcripts allowed by the paired-phone API', () => {
  expect(phoneHasTranscript('claude')).toBe(true);
  expect(phoneHasTranscript('codex')).toBe(true);
  expect(phoneHasTranscript('antigravity')).toBe(false);
});
