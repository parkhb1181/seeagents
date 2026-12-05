import type { CommandItem } from './blocks';
import type { ProviderKind } from '../types';

export type CommandKind = 'run' | 'read' | 'search' | 'edit' | 'agent';
const ORDER: CommandKind[] = ['run', 'read', 'search', 'edit', 'agent'];

/** What a recorded tool call did, from the way blocks.ts writes it ("Read src/x.rs", "rg …"). */
export function commandKind(cmd: string): CommandKind {
  const head = cmd.trimStart();
  if (/^Read\s/.test(head)) return 'read';
  if (/^(Edit|Write|MultiEdit|apply_patch)\b/.test(head)) return 'edit';
  if (/^Task\b/.test(head)) return 'agent';
  if (/^(Grep|Glob|Search|rg|grep|find|ls)\b/.test(head)) return 'search';
  return 'run';
}

/** Counts per kind, in a fixed order, kinds with none left out. */
export function commandCounts(items: Pick<CommandItem, 'cmd'>[]): [CommandKind, number][] {
  const n = new Map<CommandKind, number>();
  for (const i of items) {
    const k = commandKind(i.cmd);
    n.set(k, (n.get(k) ?? 0) + 1);
  }
  return ORDER.filter(k => n.has(k)).map(k => [k, n.get(k)!]);
}

/** The group's heading the way the provider's own app words it: Claude counts each
 * kind ("Ran 2 commands · Read a file"), Codex names the kinds ("Ran commands, read
 * files"); others keep the plain count. `null` means use the plain count. */
export function summaryStyle(provider: ProviderKind | undefined): 'counts' | 'kinds' | null {
  return provider === 'claude' ? 'counts' : provider === 'codex' ? 'kinds' : null;
}
