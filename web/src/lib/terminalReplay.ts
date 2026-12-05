/** The server's text frame saying the next binary frame is replayed history. */
export const REPLAY_MARK = '{"t":"replay"}';

/**
 * Replies xterm.js types by itself when output asks for them: cursor position
 * reports, device attributes, status and mode reports, and focus in/out.
 */
const AUTO_REPLY = /\x1b\[(?:\??\d*(?:;\d*)*R|[?>=][\d;]*c|\??\d*n|\??[\d;]*\$y|[IO])/g;

/** `d` without xterm.js's automatic replies. */
export function stripAutoReplies(d: string): string {
  return d.replace(AUTO_REPLY, '');
}

/**
 * Passes terminal input on, except the automatic replies xterm.js makes while it
 * draws replayed history. Answering an old query would type into the shell:
 * Windows cmd reads the cursor report `ESC[1;1R` as F3 and retypes the last command.
 */
export function replayGate(send: (d: string) => void) {
  let replaying = 0;
  return {
    /** Writes a replay with `write`, holding back replies until it is drawn. */
    replay(write: (done: () => void) => void) {
      replaying++;
      write(() => { replaying = Math.max(0, replaying - 1); });
    },
    input(d: string) {
      const out = replaying ? stripAutoReplies(d) : d;
      if (out) send(out);
    },
  };
}
