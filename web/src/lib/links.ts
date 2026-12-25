/** Web addresses an agent mentions in a message, for the "open" buttons under it. */

export interface FoundLink {
  url: string;
  /** Short label: `localhost:3000`, `example.com/docs`. */
  label: string;
  /** Points at this computer (`localhost`, `127.0.0.1`, `0.0.0.0`, `[::1]`). */
  local: boolean;
}

const URL_RE = /(?<![a-z0-9])https?:\/\/(?:\[[0-9a-f:.]+\])?(?:[^\s<>"'`()\]]|\([^\s<>"'`()]*\))*/gi;
// A bare `localhost:3000/path` (no scheme), common in dev-server output.
const BARE_LOCAL_RE = /(?<![\w/.:-])(?:localhost|127\.0\.0\.1|0\.0\.0\.0):\d{2,5}(?:\/[^\s<>"'`)\]]*)?/gi;
const LOCAL_HOSTS = new Set(['localhost', '127.0.0.1', '0.0.0.0', '[::1]', '::1']);
/** Placeholders in docs and examples, never worth a button. */
const SKIP_HOSTS = /(^|\.)(example\.(com|org|net)|example)$/i;

/** Letters of languages that write on right behind an address, and full-width punctuation. */
const LETTER = '[\\p{Script=Hangul}\\p{Script=Han}\\p{Script=Hiragana}\\p{Script=Katakana}ー]';
const WIDE = '[\\u3001-\\u3003\\u3008-\\u3011\\u3014-\\u301b\\uff01-\\uff0f\\uff1a-\\uff20\\uff3b-\\uff3d\\uff5b-\\uff65·…“”‘’]';
/** Full-width brackets and quotes, each opening one before its closing one. */
const PAIRS = '（）「」『』【】《》〈〉“”‘’';
/** Where a sentence may go on: bold or struck text closes, or such a letter or mark follows. */
const JOINT_RE = new RegExp(`[*_~]+(?=${LETTER}|${WIDE})|(?<=[A-Za-z0-9)]|__)(?=${LETTER})|(?<=[A-Za-z0-9/)]|__)(?=${WIDE})|(?<=${LETTER}|[）」』】》〉”’])(?=[、。，；）」』】》〉”’])`, 'gu');
const LETTER_RE = new RegExp(LETTER, 'u');
/** In a path, a query or behind `#…` only a particle ends it: `/wiki/C언어` and `?q=react한글` are what is looked for. */
const PARTICLE_RE = new RegExp(`^(?:에서(?:는|도)?|에(?:는|도)?|으?로(?:는|도)?|까지|부터|을|를|은|는|이|가|와|과|의|도|입니다|이고|이며|を|で|では|です|に|には|は|が|へ|の|と|も|から|まで)(?:[^\\p{L}\\p{N}]*$|${WIDE})`, 'u');
/** `test한국.kr` is a host name of its own. */
const HOST_GOES_ON_RE = new RegExp(`^${LETTER}+[^/?#:]*\\.[\\p{L}]`, 'u');

const count = (text: string, mark: string) => text.split(mark).length - 1;

/** The address at the start of `raw` (no spaces), without what belongs to the sentence:
 * punctuation, closing emphasis, and letters such as the Korean `에서` right behind it.
 * `before` is the text in front of it: closing marks go only when the same ones stand there. */
export function trimAddress(raw: string, before = ''): string {
  let u = raw;
  const host = /^https?:\/\//i.exec(raw)?.[0].length ?? 0;
  const inPath = (head: string) => /[/?#]/.test(head.slice(host));
  let closing = [.../[*_~]*$/.exec(before)![0]].reverse().join('');
  for (const m of raw.matchAll(JOINT_RE)) {
    let head = raw.slice(0, m.index);
    const rest = raw.slice(m.index);
    if (m[0]) {
      // No mark is a part of a host or a port; in a path it is, unless it closes one before the address.
      if (inPath(head)) {
        if (!closing || !m[0].endsWith(closing)) continue;
        head += m[0].slice(0, -closing.length);
        closing = '';
      } else if (/^_(?!_)/.test(m[0]) && m[0] !== closing) continue;
    } else if (LETTER_RE.test(rest[0])) {
      if (count(head, '(') > count(head, ')')) continue;
      if (inPath(head) ? !PARTICLE_RE.test(rest) : !/:\d+$/.test(head) && HOST_GOES_ON_RE.test(rest)) continue;
    } else {
      const pair = PAIRS.indexOf(rest[0]);
      if (pair % 2 === 1 && count(head, PAIRS[pair - 1]) > count(head, rest[0])) continue;
    }
    u = head;
    break;
  }
  for (;;) {
    const last = u;
    u = u.replace(inPath(u) ? /[.,;:!?…。、，．！？：；」』】》〉”’]+$/u : /[.,;:!?…*_~。、，．！？：；」』】》〉”’]+$/u, '');
    if (closing && u.endsWith(closing)) {
      u = u.slice(0, -closing.length);
      closing = '';
    }
    // Unbalanced closing parenthesis from "(see https://x.y/z)".
    for (const [open, close] of ['()', '（）']) if (u.endsWith(close) && count(u, open) < count(u, close)) u = u.slice(0, -1);
    if (u === last) break;
  }
  // "put http://를 in front": only a word follows the scheme.
  const name = u.slice(host).split(/[/?#:]/)[0];
  return LETTER_RE.test(name[0] ?? '') && !name.includes('.') ? '' : u;
}

/** Links in `text`, in order, without duplicates; at most `max`. */
export function findLinks(text: string, max = 4): FoundLink[] {
  const out: FoundLink[] = [];
  const seen = new Set<string>();
  const add = (raw: string, at: number, end: number) => {
    const before = text.slice(Math.max(0, at - 8), at);
    // `[text](address)` and `<address>` say where it ends.
    const written = /\]\($/.test(before) ? /[)\s]/.test(text[end] ?? '') : before.endsWith('<') && text[end] === '>';
    const candidate = written ? raw : trimAddress(raw, before);
    let parsed: URL;
    try {
      parsed = new URL(candidate);
    } catch {
      return;
    }
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return;
    const host = parsed.hostname.toLowerCase();
    if (!host || SKIP_HOSTS.test(host)) return;
    const local = LOCAL_HOSTS.has(host);
    // `0.0.0.0` is where a server listens, not an address a browser can open.
    if (host === '0.0.0.0') parsed.hostname = 'localhost';
    const url = parsed.toString();
    const key = url.replace(/\/$/, '');
    if (seen.has(key)) return;
    seen.add(key);
    const path = parsed.pathname === '/' ? '' : parsed.pathname;
    const label = `${parsed.host}${path}`.replace(/\/$/, '');
    out.push({ url, label: label.length > 48 ? `${label.slice(0, 47)}…` : label, local });
  };
  // Skip fenced code blocks' contents? No: dev servers print their address inside them.
  const hits: { at: number; end: number; raw: string }[] = [];
  for (const m of text.matchAll(URL_RE)) hits.push({ at: m.index, end: m.index + m[0].length, raw: m[0] });
  for (const m of text.matchAll(BARE_LOCAL_RE)) hits.push({ at: m.index, end: m.index + m[0].length, raw: `http://${m[0]}` });
  hits.sort((a, b) => a.at - b.at);
  for (const h of hits) {
    if (out.length >= max) break;
    add(h.raw, h.at, h.end);
  }
  return out;
}
