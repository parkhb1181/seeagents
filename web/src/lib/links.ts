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
/** Where a sentence may go on: bold or struck text closes, or such a letter or mark follows. */
const JOINT_RE = new RegExp(`(?:\\*+|__|~~)(?=${LETTER}|${WIDE})|(?<=[A-Za-z0-9)])(?=${LETTER})|(?<=[A-Za-z0-9/)])(?=${WIDE})`, 'gu');
const LETTER_RE = new RegExp(LETTER, 'u');
/** The letters are a part of the path: `/2024년/보고서`, `/12장.pdf`. */
const PATH_GOES_ON_RE = new RegExp(`^${LETTER}+(?:[/?#&=%_-]|\\.[a-z0-9])`, 'iu');
/** Behind a query or `#…` only a particle ends it: `?q=react한글` is what is looked for. */
const PARTICLE_RE = /^(?:에서|에|으로|로|을|를|은|는|이|가|와|과|의|도|입니다|を|で|に|は|が|へ|から)[^\p{L}\p{N}]*$/u;
/** `test한국.kr` is a host name of its own. */
const HOST_GOES_ON_RE = new RegExp(`^${LETTER}+[^/?#:]*\\.[\\p{L}]`, 'u');

const count = (text: string, mark: string) => text.split(mark).length - 1;

/** The address at the start of `raw` (no spaces), without what belongs to the sentence:
 * punctuation, closing emphasis, and letters such as the Korean `에서` right behind it. */
export function trimAddress(raw: string): string {
  let u = raw;
  const host = /^https?:\/\//i.exec(raw)?.[0].length ?? 0;
  for (const m of raw.matchAll(JOINT_RE)) {
    const head = raw.slice(0, m.index);
    const rest = raw.slice(m.index);
    // Emphasis and punctuation end it anywhere; letters only where they do not read as its own.
    if (LETTER_RE.test(rest[0])) {
      const place = head.slice(host);
      if (count(head, '(') > count(head, ')')) continue;
      if (/[?#]/.test(place)) { if (!PARTICLE_RE.test(rest)) continue; }
      else if (place.includes('/')) { if (LETTER_RE.test(place.slice(place.lastIndexOf('/'))) || PATH_GOES_ON_RE.test(rest)) continue; }
      else if (!/:\d+$/.test(place) && HOST_GOES_ON_RE.test(rest)) continue;
    }
    u = head;
    break;
  }
  for (;;) {
    const before = u;
    u = u.replace(/[.,;:!?…*_~。、，．！？：；」』】》〉”’]+$/u, '');
    // Unbalanced closing parenthesis from "(see https://x.y/z)".
    for (const [open, close] of ['()', '（）']) if (u.endsWith(close) && count(u, open) < count(u, close)) u = u.slice(0, -1);
    if (u === before) break;
  }
  // "put http://를 in front": only a word follows the scheme.
  const name = u.slice(host).split(/[/?#:]/)[0];
  return LETTER_RE.test(name[0] ?? '') && !name.includes('.') ? '' : u;
}

/** Links in `text`, in order, without duplicates; at most `max`. */
export function findLinks(text: string, max = 4): FoundLink[] {
  const out: FoundLink[] = [];
  const seen = new Set<string>();
  const add = (raw: string) => {
    const candidate = trimAddress(raw);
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
  const hits: { at: number; raw: string }[] = [];
  for (const m of text.matchAll(URL_RE)) hits.push({ at: m.index ?? 0, raw: m[0] });
  for (const m of text.matchAll(BARE_LOCAL_RE)) hits.push({ at: m.index ?? 0, raw: `http://${m[0]}` });
  hits.sort((a, b) => a.at - b.at);
  for (const h of hits) {
    if (out.length >= max) break;
    add(h.raw);
  }
  return out;
}
