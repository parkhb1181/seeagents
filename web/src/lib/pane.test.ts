import { describe, expect, it } from 'vitest';
import type { PaneRef, SendSessionPromptResp } from '../types';
import { canStopTurn, deliveredTo, handoffBlockReason, phoneHasTranscript } from './pane';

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
  expect(phoneHasTranscript('antigravity')).toBe(true);
});

it('shows what must finish before handoff, prioritizing user action', () => {
  const idle = { needsInput: false, pendingMessages: 0, childRunning: false, running: false };
  expect(handoffBlockReason(idle)).toBeNull();
  expect(handoffBlockReason({ ...idle, running: true })).toBe('handover.running');
  expect(handoffBlockReason({ ...idle, running: true, childRunning: true })).toBe('handover.child');
  expect(handoffBlockReason({ ...idle, pendingMessages: 1, running: true })).toBe('handover.messages');
  expect(handoffBlockReason({ ...idle, pendingMessages: 1, needsInput: true })).toBe('handover.input');
});

it('counts only in-flight sends as pending: a failed bubble does not block handoff or the queue', async () => {
  const { inFlightMessages } = await import('./pane');
  const list = [{ state: 'sending' }, { state: 'sent' }, { state: 'failed' }, { state: 'unconfirmed' }];
  expect(inFlightMessages(list)).toBe(2);
  const leftover = [{ state: 'failed' }, { state: 'unconfirmed' }];
  expect(inFlightMessages(leftover)).toBe(0);
  expect(handoffBlockReason({ needsInput: false, pendingMessages: inFlightMessages(leftover), childRunning: false, running: false })).toBeNull();
  expect(handoffBlockReason({ needsInput: false, pendingMessages: inFlightMessages([{ state: 'sent' }]), childRunning: false, running: false })).toBe('handover.messages');
});
