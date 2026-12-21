import { buildBlocks } from './blocks';
import type { ChatEvent } from '../types';

export type VisitCursor = Pick<ChatEvent, 'offset' | 'index' | 'timestamp' | 'step_index'>;
export interface RecapTarget {
  block: string;
  item?: string;
  file?: string;
}
export interface ReturnSummary {
  files: number;
  fileTarget?: RecapTarget;
  failures: number;
  failureTarget?: RecapTarget;
  partial: boolean;
}

export const visitCursor = (e: ChatEvent | undefined): VisitCursor =>
  e ? { offset: e.offset, index: e.index, timestamp: e.timestamp, step_index: e.step_index } :
    { offset: -1, index: -1, timestamp: '' };

function position(e: VisitCursor, cursor: VisitCursor) {
  // Antigravity rewrites byte offsets when an earlier step grows.
  const distance = e.step_index !== undefined && cursor.step_index !== undefined ?
    e.step_index - cursor.step_index : e.offset - cursor.offset;
  return distance || e.index - cursor.index;
}

/** Derive the recap from the same grouping as the transcript, including late tool results. */
export function summarizeReturn(events: ChatEvent[], cursor: VisitCursor, hasOlder: boolean): ReturnSummary {
  const summary: ReturnSummary = { files: 0, failures: 0, partial: false };
  if (!events.length || position(events[events.length - 1], cursor) <= 0) return summary;
  const anchor = events.find(e => position(e, cursor) === 0);
  if (anchor && anchor.timestamp !== cursor.timestamp) return summary;
  summary.partial = hasOlder && position(events[0], cursor) > 0;
  const files = new Set<string>();
  const failures = new Set<string>();
  const blocks = buildBlocks(events, (event, key) => {
    if (position(event, cursor) <= 0) return;
    if (event.kind === 'diff') {
      if (event.file) {
        files.add(event.file);
        summary.fileTarget ??= { block: key, file: event.file };
      }
    } else failures.add(key);
  });
  // A command the user stopped is recorded as a failed result first.
  for (const b of blocks) if (b.kind === 'commands') for (const item of b.items) if (item.stopped) failures.delete(item.key);
  summary.files = files.size;
  summary.failures = failures.size;
  const first = failures.values().next().value;
  if (first) {
    // The result can arrive after the group containing the original call has closed.
    for (const b of blocks) {
      if ((b.kind === 'commands' || b.kind === 'web') && b.items.some(item => item.key === first)) {
        summary.failureTarget = { block: b.key, item: first };
        break;
      }
      if (b.key === first) {
        summary.failureTarget = { block: b.key };
        break;
      }
    }
  }
  return summary;
}
