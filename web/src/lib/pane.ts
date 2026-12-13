import type { AgentStatus, BoardProvider, PaneRef, SendSessionPromptResp } from '../types';

/** The server can deliver to a new branch, or ask the user to finish delivery manually. */
export function deliveredTo(source: PaneRef, response: SendSessionPromptResp): PaneRef | null {
  if (!response.ok || !response.auto_sent || response.mode === 'native_app') return null;
  return { provider: source.provider, id: response.session_id || source.id };
}

/** The paired-phone API exposes transcript and diff routes for these providers. */
export function phoneHasTranscript(provider: BoardProvider): boolean {
  return provider === 'claude' || provider === 'codex' || provider === 'antigravity';
}

export function canStopTurn(managed: boolean, status: AgentStatus, liveRunning: boolean): boolean {
  return managed && (status === 'running' || liveRunning);
}

/** Sends still on their way (sending, or sent and not yet in the transcript). Failed and
 * unconfirmed bubbles offer their own Retry / Remove and do not hold handoff or the queue. */
export function inFlightMessages(pending: readonly { state: string }[]): number {
  return pending.filter(p => p.state === 'sending' || p.state === 'sent').length;
}

export function handoffBlockReason(state: { needsInput: boolean; pendingMessages: number; childRunning: boolean; running: boolean }) {
  if (state.needsInput) return 'handover.input';
  if (state.pendingMessages > 0) return 'handover.messages';
  if (state.childRunning) return 'handover.child';
  if (state.running) return 'handover.running';
  return null;
}
