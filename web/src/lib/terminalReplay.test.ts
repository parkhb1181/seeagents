import { expect, it } from 'vitest';
import { replayGate, stripAutoReplies } from './terminalReplay';

it('strips the replies xterm.js makes by itself and keeps keystrokes', () => {
  expect(stripAutoReplies('\x1b[1;1R')).toBe('');
  expect(stripAutoReplies('\x1b[?12;40R\x1b[?1;2c\x1b[>0;276;0c\x1b[0n\x1b[?2004;2$y\x1b[I\x1b[O')).toBe('');
  expect(stripAutoReplies('dir\r')).toBe('dir\r');
  expect(stripAutoReplies('\x1b[A\x1b[3~\x1bOR\x03')).toBe('\x1b[A\x1b[3~\x1bOR\x03');
  expect(stripAutoReplies('a\x1b[1;1Rb')).toBe('ab');
});

it('holds back automatic replies only while replayed history is drawn', () => {
  const sent: string[] = [];
  const gate = replayGate((d) => sent.push(d));
  let finish = () => {};
  gate.replay((done) => {
    // xterm.js answers the replayed ESC[6n and focus mode while parsing.
    gate.input('\x1b[1;1R');
    gate.input('\x1b[O');
    finish = done;
  });
  gate.input('x');
  expect(sent).toEqual(['x']);
  finish();
  gate.input('\x1b[5;3R');
  gate.input('\x1b[I');
  expect(sent).toEqual(['x', '\x1b[5;3R', '\x1b[I']);
});
