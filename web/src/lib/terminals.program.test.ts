import { expect, it } from 'vitest';
import { shellProgram } from './terminals';

it('types the program set in Settings, quoted for its shell', () => {
  expect(shellProgram(null, 'codex')).toBe('codex');
  expect(shellProgram("/opt/it's/my codex", 'codex')).toBe(`'/opt/it'\\''s/my codex'`);
  expect(shellProgram('~/.local/bin/codex', 'codex')).toBe(`~/'.local/bin/codex'`);
  expect(shellProgram('~\\bin\\claude.exe', 'claude')).toBe('"%USERPROFILE%\\bin\\claude.exe"');
  expect(shellProgram('~/bin/codex.exe', 'codex')).toBe('"%USERPROFILE%\\bin\\codex.exe"');
  expect(shellProgram('C:\\Program Files\\codex.exe', 'codex')).toBe('"C:\\Program Files\\codex.exe"');
});
