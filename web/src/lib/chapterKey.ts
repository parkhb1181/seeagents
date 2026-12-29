import type { Block } from './blocks';

const step = (block: Block) => 'step_index' in block ? block.step_index : undefined;
const index = (key: string) => key.split(':')[1];

/** What a bookmark on `block` is saved under: its place in the log, and the agent's own
 * step number where there is one. Antigravity rewrites its log, which moves the places. */
export function chapterKey(block: Block): string {
  const n = step(block);
  return n === undefined ? block.key : `${block.key}:${n}`;
}

/** The key of the block that the bookmark `saved` is on now. */
export function bookmarkedBlock(saved: string, blocks: Block[]): string {
  const [offset, at, n] = saved.split(':');
  const found = n === undefined ? undefined
    : blocks.find(b => (b.kind === 'user' || b.kind === 'say') && String(step(b)) === n && index(b.key) === at);
  return found?.key ?? `${offset}:${at}`;
}
