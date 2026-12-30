/**
 * Claude Code's and Codex's own messages when their login on this computer no longer
 * works (expired or revoked OAuth session, rejected key, signed out). They reach the
 * transcript as a short assistant message or a failed result line.
 */
const SPECIFIC = [
  /failed to authenticate/i,
  /oauth (?:session|token)\b[^\n]*\b(?:expired|revoked)/i,
  /authentication_error/i,
  /claude sign-in failed/i,
  /please run \/login/i,
];

/** Only when the message itself starts with them (a reply may mention these words). */
const LEADING = [
  /^api error:?\s*40[13]\b/i,
  /^invalid api key\b/i,
  /^not logged in\b/i,
  /^unexpected status 401\b/i,
  /^your (?:access token|authentication session) could not be refreshed\b/i,
  /^(?:401|403)\b[^\n]*\b(?:unauthorized|forbidden|login|log in|sign in)/i,
];

/** Longer text is a real reply that happens to talk about logins. */
const MAX_LENGTH = 600;

/** Claude Code's word, as a reply, that a turn ended on an error of the service or the login. */
export function isTurnFailure(text: string | null | undefined): boolean {
  const body = text?.trim();
  return Boolean(body && body.length <= MAX_LENGTH && /^api error\b/i.test(body)) || isAuthFailure(text);
}

export function isAuthFailure(text: string | null | undefined): boolean {
  const body = text?.trim();
  if (!body || body.length > MAX_LENGTH) return false;
  const first = body.split('\n', 1)[0].trim();
  return SPECIFIC.some((re) => re.test(first)) || LEADING.some((re) => re.test(first));
}
