import { describe, expect, it } from 'vitest';
import { commandCounts, commandKind, summaryStyle } from './commandSummary';

describe('commandSummary', () => {
  it('sorts tool calls into kinds the way blocks.ts writes them', () => {
    expect(commandKind('Read src/main.rs')).toBe('read');
    expect(commandKind('rg -n "x" src')).toBe('search');
    expect(commandKind('Edit src/a.rs')).toBe('edit');
    expect(commandKind('Task Explore: map it')).toBe('agent');
    expect(commandKind('cargo test')).toBe('run');
    expect(commandKind('Reading.md')).toBe('run');
  });
  it('counts each kind in a fixed order', () => {
    const items = ['cargo build', 'Read a.rs', 'rg x', 'Read b.rs', 'npm test'].map(cmd => ({ cmd }));
    expect(commandCounts(items)).toEqual([['run', 2], ['read', 2], ['search', 1]]);
  });
  it('words groups per provider', () => {
    expect(summaryStyle('claude')).toBe('counts');
    expect(summaryStyle('codex')).toBe('kinds');
    expect(summaryStyle('antigravity')).toBeNull();
    expect(summaryStyle(undefined)).toBeNull();
  });
});
