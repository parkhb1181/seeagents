/**
 * Sign-in to the local API (src/security.rs, "Per-user API token").
 *
 * Every `/api` request carries `Authorization: Bearer <token>`. The token arrives once in
 * the page URL — `?token=` from the desktop shell, or `?ticket=` (single use, one minute)
 * from `seeagents open` — is kept in this origin's storage, and is removed from the
 * address bar right away.
 */
const KEY = 'seeagents.apiToken';

export function apiToken(): string | null {
  try {
    return localStorage.getItem(KEY);
  } catch {
    return null;
  }
}

// Keep the credential this window received even if another window changes the
// shared value, including across a WebView reload.
let memory: string | null = null;
const rejected = new Set<string | null>();
const changedEvent = 'seeagents:credentials-changed';

function windowToken(): string | null {
  if (memory) return memory;
  try { return sessionStorage.getItem(KEY); } catch { return null; }
}

function remember(token: string): void {
  memory = token;
  rejected.delete(token);
  try { sessionStorage.setItem(KEY, token); } catch { /* Memory covers this window. */ }
  try { localStorage.setItem(KEY, token); } catch { /* Storage can be unavailable. */ }
  window.dispatchEvent(new Event(changedEvent));
}

function candidates(): (string | null)[] {
  const values = [...new Set([windowToken(), apiToken()].filter((v): v is string => Boolean(v)))];
  return values.length ? values : [null];
}

export function currentToken(): string | null {
  return candidates().find(token => !rejected.has(token)) ?? null;
}

let requestedSignIn = false;
function restoreDesktopSignIn(): void {
  if (typeof window === 'undefined' || !(window as Window & { __seeagentsNativeSignIn?: boolean }).__seeagentsNativeSignIn || requestedSignIn) return;
  const cooldownKey = 'seeagents.lastNativeSignIn';
  try {
    if (Date.now() - Number(sessionStorage.getItem(cooldownKey)) < 60_000) return;
    sessionStorage.setItem(cooldownKey, String(Date.now()));
  } catch { /* The in-memory guard still prevents duplicate navigation. */ }
  requestedSignIn = true;
  location.assign('/__seeagents/reauth');
}

/** Only the local guard's explicit pre-dispatch denial permits another attempt.
 * Never repeat a request after a timeout, network loss or provider error. */
export async function fetchLocalApi(path: string, init: RequestInit): Promise<Response> {
  const attempted = new Set<string | null>();
  let last: Response | undefined;
  for (;;) {
    const token = candidates().find(value => !attempted.has(value) && !rejected.has(value));
    if (token === undefined) {
      restoreDesktopSignIn();
      return last ?? Response.json({ error: 'unauthorized' }, { status: 401 });
    }
    attempted.add(token);
    const headers = new Headers(init.headers);
    if (token) headers.set('Authorization', 'Bearer ' + token);
    const res = await fetch(path, { ...init, headers });
    if (res.status !== 401) return res;
    const body = await res.clone().json().catch(() => null);
    if (body?.error !== 'unauthorized' || res.headers.get('X-SeeAgents-Auth') !== 'rejected') return res;
    rejected.add(token);
    if (rejected.size > 12) rejected.delete(rejected.values().next().value ?? null);
    last = res;
  }
}

/** `?token=` / `?ticket=` taken out of a URL, and the URL without them. */
export function takeCredentials(href: string): { token: string | null; ticket: string | null; clean: string } {
  const url = new URL(href);
  const token = url.searchParams.get('token');
  const ticket = url.searchParams.get('ticket');
  url.searchParams.delete('token');
  url.searchParams.delete('ticket');
  return { token, ticket, clean: url.pathname + url.search + url.hash };
}

/** Run once before the app starts. */
export async function bootstrapAuth(): Promise<void> {
  if (typeof location === 'undefined') return;
  const { token, ticket, clean } = takeCredentials(location.href);
  if (!token && !ticket) return;
  history.replaceState(history.state, '', clean);
  if (token) {
    remember(token);
    return;
  }
  try {
    const res = await fetch('/api/auth/exchange', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-SeeAgents': '1' },
      body: JSON.stringify({ ticket }),
    });
    if (res.ok) {
      const body = (await res.json()) as { token?: string };
      if (body.token) remember(body.token);
    }
  } catch {
    // The server is not up; requests will report it.
  }
}


/** A newly opened desktop window or browser ticket signs this origin in again. */
export function onNewCredentials(wake: () => void): () => void {
  const changed = (event: StorageEvent) => {
    if (event.key === KEY && event.newValue) { rejected.delete(event.newValue); wake(); }
  };
  window.addEventListener('storage', changed);
  window.addEventListener(changedEvent, wake);
  return () => { window.removeEventListener('storage', changed); window.removeEventListener(changedEvent, wake); };
}
