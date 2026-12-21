import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it } from 'vitest';
import type { Approval } from '../types';
import { ApprovalsBar } from './Approvals';

const ask = (more: Partial<Approval>) => ({
  id: 'a', source: 'owned', provider: 'claude', session_id: 's', tool: 'Bash', detail: 'ls', project: 'app', created_at: '',
  allow_always: true, ...more,
}) as Approval;
const buttons = (a: Approval) => [...renderToStaticMarkup(<ApprovalsBar initial={[a]} />).matchAll(/<button[^>]*>([^<]*)</g)].map(m => m[1]);

it('lets a request that is not shown in full only be denied', () => {
  expect(buttons(ask({}))).toEqual(['Deny', 'Always allow in this session', 'Allow']);
  expect(buttons(ask({ truncated: true }))).toEqual(['Deny']);
  const questions = [{ question: 'Which?', options: [{ label: 'A' }], multiSelect: false }] as unknown as Approval['questions'];
  expect(buttons(ask({ truncated: true, questions }))).toEqual(['Deny']);
});
