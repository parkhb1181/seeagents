import { renderToStaticMarkup } from 'react-dom/server';
import { expect, it, vi } from 'vitest';
import { ConfirmDialog } from './ui';

const dialog = (busy?: boolean) => renderToStaticMarkup(
  <ConfirmDialog title="Move?" onClose={vi.fn()} confirmLabel="Move to Trash" onConfirm={vi.fn()}
    busy={busy} busyLabel="Moving to Trash…">
    <p>body</p>
  </ConfirmDialog>,
);

it('shows progress and locks both buttons while the confirmed action runs', () => {
  const html = dialog(true);
  expect(html).toMatch(/<button[^>]*btn-danger[^>]* disabled=""[^>]* aria-busy="true"[^>]*>.*Moving to Trash…<\/button>/);
  expect(html).toContain('class="lucide lucide-loader-circle spin"');
  expect(html).toMatch(/<button[^>]* disabled=""[^>]*>Cancel<\/button>/);
  expect(html).toContain('role="status"');
});

it('is an ordinary confirmation when idle', () => {
  const html = dialog();
  expect(html).toContain('>Move to Trash</button>');
  expect(html).not.toContain('disabled=""');
  expect(html).not.toContain('aria-busy');
  expect(html).not.toContain('Moving to Trash…');
});
