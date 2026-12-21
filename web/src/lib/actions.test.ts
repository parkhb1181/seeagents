import { describe, expect, it } from 'vitest';
import { codeLanguage, recallStep, resumeCommand, sentHistory, shellQuote } from './actions';

describe('resumeCommand', () => {
  it('builds per-agent commands', () => {
    expect(resumeCommand('claude', 'abc')).toBe('claude --resume abc');
    expect(resumeCommand('codex', 'abc')).toBe('codex resume abc');
    expect(resumeCommand('antigravity', 'abc')).toBe('agy --conversation abc');
    expect(resumeCommand('other', 'abc')).toBeNull();
  });
  it('changes into the folder, quoted when needed', () => {
    expect(resumeCommand('claude', 'x', '/a/b')).toBe('cd /a/b && claude --resume x');
    expect(resumeCommand('claude', 'x', "/a b/it's")).toBe(`cd '/a b/it'\\''s' && claude --resume x`);
  });
  it('uses PowerShell syntax for a Windows folder', () => {
    expect(resumeCommand('claude', 'x', 'C:\\repo\\app')).toBe('Set-Location -LiteralPath C:\\repo\\app -ErrorAction Stop; claude --resume x');
    expect(resumeCommand('codex', 'x', "C:\\My Repo\\it's")).toBe(`Set-Location -LiteralPath 'C:\\My Repo\\it''s' -ErrorAction Stop; codex resume x`);
    expect(resumeCommand('claude', 'x', '\\\\server\\share')).toBe('Set-Location -LiteralPath \\\\server\\share -ErrorAction Stop; claude --resume x');
  });
  it('shellQuote leaves plain paths alone', () => {
    expect(shellQuote('/Users/me/repo')).toBe('/Users/me/repo');
  });
});

describe('codeLanguage', () => {
  it('reads the fence language', () => {
    expect(codeLanguage('language-ts')).toBe('ts');
    expect(codeLanguage('foo language-c++')).toBe('c++');
    expect(codeLanguage(undefined)).toBeNull();
  });
});

describe('recall', () => {
  const h = ['one', 'two', 'three'];
  it('goes back from the newest and stops at the oldest', () => {
    let s = recallStep(h, -1, 'back');
    expect(s).toEqual({ at: 2, text: 'three' });
    s = recallStep(h, s.at, 'back');
    s = recallStep(h, s.at, 'back');
    s = recallStep(h, s.at, 'back');
    expect(s).toEqual({ at: 0, text: 'one' });
  });
  it('forward past the newest clears', () => {
    expect(recallStep(h, 1, 'forward')).toEqual({ at: 2, text: 'three' });
    expect(recallStep(h, 2, 'forward')).toEqual({ at: -1, text: '' });
    expect(recallStep([], -1, 'back')).toEqual({ at: -1, text: '' });
  });
  it('sentHistory drops blanks and keeps the latest place of repeats', () => {
    expect(sentHistory(['a', ' ', 'b', 'a '])).toEqual(['b', 'a']);
  });
});
