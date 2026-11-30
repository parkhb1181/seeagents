import { describe, expect, it } from 'vitest';
import { takeCredentials } from './auth';

describe('local API sign-in', () => {
  it('takes the token or ticket out of the URL and keeps the hash route', () => {
    expect(takeCredentials('http://127.0.0.1:4747/?token=abc#/tray')).toEqual({
      token: 'abc',
      ticket: null,
      clean: '/#/tray',
    });
    expect(takeCredentials('http://127.0.0.1:4747/?ticket=t1&mock=1#/?solo=x')).toEqual({
      token: null,
      ticket: 't1',
      clean: '/?mock=1#/?solo=x',
    });
    expect(takeCredentials('http://127.0.0.1:4747/#/')).toEqual({ token: null, ticket: null, clean: '/#/' });
  });
});
