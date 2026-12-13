import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { ScheduleForm } from './ScheduledView';

vi.mock('../state/app', async () => {
  const { DEFAULT_SETTINGS } = await import('../state/defaults');
  return { useSettings: () => ({ settings: { ...DEFAULT_SETTINGS, providers: { codex: true, claude: false, antigravity: true } } }) };
});

it('offers only the agents turned on in Settings for a new schedule', () => {
  const html = renderToStaticMarkup(<ScheduleForm initial={null} folders={['/work']} onClose={vi.fn()} onSaved={vi.fn()} />);
  expect(html).toContain('Codex');
  expect(html).toContain('Antigravity');
  expect(html).not.toContain('Claude Code');
  // The first agent on is picked, not a turned-off Claude.
  expect(html).toMatch(/<label class="seg on"><input[^>]*checked=""\/><img class="prov-mark prov-codex"/);
});
