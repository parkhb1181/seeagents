import { sha256 } from '@noble/hashes/sha256';

export interface Checkpoint {
  n: number;
  kind: 'turn' | 'rewind';
  at: number;
  prompt_hash: string;
  partial: boolean;
  skipped: number;
}
export interface CheckpointListing {
  repo: boolean;
  conversation: boolean;
  checkpoints: Checkpoint[];
  /** Why the last checkpoint of this folder could not be saved, while that is still so. */
  unavailable?: string | null;
}
export interface CheckpointPreview {
  tree: string;
  files: { path: string; change: 'modify' | 'remove' | 'restore' }[];
  total: number;
}
export interface RewindInput {
  cwd?: string | null;
  checkpoint?: number;
  expected_tree?: string;
  conversation?: { offset: number; prompt: string; after?: boolean; model?: string; effort?: string; fast?: string };
}
export interface RewindResult {
  restored: { undo: number; written: number; removed: number; failed: string[] } | null;
  session_id: string | null;
  error: string | null;
}
export interface RewindTarget {
  offset: number;
  text: string;
  at?: string;
  editOnly?: boolean;
  /** Branch after an assistant record, without restoring files. */
  after?: boolean;
}

export function promptHash(text: string): string {
  return Array.from(sha256(text.trim()), (b) => b.toString(16).padStart(2, '0')).join('');
}

/** Don't use fuzzy/prefix matching. Match a unique complete checkpoint, and only
 * its first matching user event (never a later repeat of the same prompt). */
export function matchingCheckpoint(list: Checkpoint[], target: RewindTarget, messages: RewindTarget[] = [target]): Checkpoint | undefined {
  const at = Date.parse(target.at ?? '');
  if (!Number.isFinite(at) || target.editOnly || target.after) return;
  const hash = promptHash(target.text);
  const endOfTimestamp = (m: RewindTarget) => Date.parse(m.at ?? '') +
    (/T\d{2}:\d{2}:\d{2}(?:Z|[+-]\d{2}:\d{2})$/.test(m.at ?? '') ? 999 : 0);
  const matches = list.filter((c) => c.kind === 'turn' && !c.partial && !c.skipped &&
    c.prompt_hash === hash && c.at <= endOfTimestamp(target) && at - c.at <= 30_000 &&
    !messages.some((m) => m.offset < target.offset && endOfTimestamp(m) >= c.at && promptHash(m.text) === hash));
  return matches.length === 1 ? matches[0] : undefined;
}
