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

function remember(token: string): void {
  try {
    localStorage.setItem(KEY, token);
  } catch {
    // Private mode or blocked storage: this page still works until it is reloaded.
  }
  memory = token;
}

let memory: string | null = null;

/** The token to send: stored, or the one this page received when storage is blocked. */
export function currentToken(): string | null {
  return apiToken() ?? memory;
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
    if (event.key === KEY && event.newValue) wake();
  };
  window.addEventListener('storage', changed);
  return () => window.removeEventListener('storage', changed);
}
