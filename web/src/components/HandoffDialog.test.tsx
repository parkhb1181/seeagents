import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import type { BoardSession } from '../types';
import { HandoffDialog } from './HandoffDialog';

const session = { provider: 'claude', id: 'a', cwd: '/work/app' } as BoardSession;
const html = (props: { waiting: number; later?: boolean }) => renderToStaticMarkup(
  <HandoffDialog session={session} target="codex" busy={false} onConfirm={vi.fn()} onClose={vi.fn()} {...props} />,
);

it('says what goes to the other provider, with the messages that wait', () => {
  expect(html({ waiting: 0 })).toContain('/work/app');
  expect(html({ waiting: 0 })).not.toContain('as you wrote them');
  expect(html({ waiting: 2 })).toMatch(/2 .*as you wrote them/);
  // Behind other work, those are sent to this session first.
  expect(html({ waiting: 2, later: true })).not.toMatch(/2 waiting/);
  expect(html({ waiting: 2, later: true })).toContain('after the current work');
});
