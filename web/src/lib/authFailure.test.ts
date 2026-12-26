import { expect, it } from 'vitest';
import { isAuthFailure } from './authFailure';

it('recognizes Claude Code login failures regardless of case', () => {
  for (const text of [
    'Failed to authenticate: OAuth session expired and could not be refreshed',
    'failed to authenticate. API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"Invalid bearer token"}}',
    'OAuth token has expired. Please obtain a new token or refresh your existing token.',
    'OAuth token revoked · Please run /login',
    'API Error: 401 {"type":"error","error":{"type":"authentication_error"}}',
    'Invalid API key · Please run /login',
    'Not logged in · Please run /login',
    '  NOT LOGGED IN · please run /login  ',
    'Claude sign-in failed — run `claude auth login` in a terminal, then send the message again',
  ]) expect(isAuthFailure(text), text).toBe(true);
});

it('recognizes the login failures of Codex', () => {
  for (const text of [
    'unexpected status 401 Unauthorized: Missing bearer or basic authentication in header, url: https://api.openai.com/v1/responses',
    'Your access token could not be refreshed because your refresh token was revoked. Please log out and sign in again.',
    'Your authentication session could not be refreshed automatically. Please log out and sign in again.',
    'Not logged in. Run `codex login` or set CODEX_API_KEY.',
  ]) expect(isAuthFailure(text), text).toBe(true);
  expect(isAuthFailure('unexpected status 429 Too Many Requests')).toBe(false);
});

it('leaves ordinary replies and other failures alone', () => {
  for (const text of [
    '',
    null,
    undefined,
    'Done. The tests pass.',
    'API Error: 529 Overloaded',
    'You are not logged in to GitHub, so I could not push. Run `gh auth login`.',
    'The server returns 401 when the token is missing; I added a check.',
    'I fixed the bug.\nFailed to authenticate was the old message in the login form.',
    `Failed to authenticate: ${'x'.repeat(700)}`,
  ]) expect(isAuthFailure(text), String(text)).toBe(false);
});
