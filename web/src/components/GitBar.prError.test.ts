import { expect, it } from 'vitest';
import { ApiError } from '../api';
import { translate } from '../i18n';
import { prError } from './GitBar';

it('says that the branch was pushed when only the pull request failed', () => {
  const t = ((key: string, values?: Record<string, string>) => translate('en', key as never, values)) as never;
  const said = prError(t, new ApiError(400, 'push_changed')).message;
  expect(said).toContain('was pushed');
  expect(said).not.toContain('Nothing was pushed');
  expect(prError(t, new Error('gh: no access')).message).toContain('gh: no access');
  // Without an answer the pull request may be there.
  expect(prError(t, new ApiError(0, 'network error')).message).toContain('Check GitHub');
  expect(prError(t, new ApiError(400, 'gh_timeout')).message).toContain('Check GitHub');
});
