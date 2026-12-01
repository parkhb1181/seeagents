// Small helpers that keep object identity stable across polls, so memoized
// components skip rendering when nothing they show has changed.

const isPlain = (v: unknown): v is Record<string, unknown> =>
  typeof v === 'object' && v !== null && !Array.isArray(v) && Object.getPrototypeOf(v) === Object.prototype;

/**
 * `next`, with every part that equals the same part of `prev` replaced by `prev`'s
 * copy. Returns `prev` itself when the two are deeply equal. Plain objects and
 * arrays only; anything else is compared with `Object.is`.
 */
export function structuralShare<T>(prev: T, next: T): T {
  if (Object.is(prev, next)) return prev;
  if (Array.isArray(prev) && Array.isArray(next)) {
    let same = prev.length === next.length;
    const out = next.map((v, i) => {
      const s = i < prev.length ? structuralShare(prev[i], v) : v;
      if (s !== prev[i]) same = false;
      return s;
    });
    return (same ? prev : out) as T;
  }
  if (isPlain(prev) && isPlain(next)) {
    const keys = Object.keys(next);
    let same = keys.length === Object.keys(prev).length;
    const out: Record<string, unknown> = {};
    for (const k of keys) {
      const s = k in prev ? structuralShare(prev[k], next[k]) : next[k];
      if (s !== prev[k] || !(k in prev)) same = false;
      out[k] = s;
    }
    return (same ? prev : out) as T;
  }
  return next;
}

/**
 * Structural sharing for a polled snapshot; when the only difference is in the
 * `ignore` keys (a timestamp the server stamps on every answer), `prev` is kept.
 */
export function shareSnapshot<T>(prev: T | undefined, next: T, ignore: string[] = []): T {
  if (prev === undefined) return next;
  const shared = structuralShare(prev, next);
  if (shared === prev || !isPlain(prev) || !isPlain(shared)) return shared;
  const a = prev as Record<string, unknown>;
  const b = shared as Record<string, unknown>;
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  for (const k of keys) if (!ignore.includes(k) && a[k] !== b[k]) return shared;
  return prev;
}

/** Shallow prop equality; keys in `oneLevel` (style objects) are compared one level deeper. */
export function shallowEqualProps(a: Record<string, unknown>, b: Record<string, unknown>, oneLevel: string[] = []): boolean {
  const ka = Object.keys(a);
  if (ka.length !== Object.keys(b).length) return false;
  for (const k of ka) {
    if (Object.is(a[k], b[k])) continue;
    if (!oneLevel.includes(k)) return false;
    const x = a[k];
    const y = b[k];
    if (!isPlain(x) || !isPlain(y)) return false;
    if (!shallowEqualProps(x, y)) return false;
  }
  return true;
}

/** A small least-recently-used map. */
export class Lru<K, V> {
  private map = new Map<K, V>();
  constructor(private readonly max: number) {}
  get(key: K): V | undefined {
    const v = this.map.get(key);
    if (v === undefined) return undefined;
    this.map.delete(key);
    this.map.set(key, v);
    return v;
  }
  has(key: K): boolean {
    return this.map.has(key);
  }
  set(key: K, value: V): void {
    this.map.delete(key);
    this.map.set(key, value);
    while (this.map.size > this.max) {
      const oldest = this.map.keys().next().value as K;
      this.map.delete(oldest);
    }
  }
  delete(key: K): void {
    this.map.delete(key);
  }
  clear(): void {
    this.map.clear();
  }
  get size(): number {
    return this.map.size;
  }
}
