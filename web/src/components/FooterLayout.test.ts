import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';

const css = readFileSync(new URL('../index.css', import.meta.url), 'utf8');
const phone = readFileSync(new URL('../screens/phone.css', import.meta.url), 'utf8');
const agents = readFileSync(new URL('./agents.css', import.meta.url), 'utf8');

it('sizes the footer by its controls rather than reserved grid columns, including on phones', () => {
  const footer = css.match(/\.composer-foot\s*\{([^}]+)\}/)?.[1];
  expect(footer).toContain('display: flex;');
  expect(footer).toContain('justify-content: flex-end;');
  expect(footer).toContain('gap: var(--space-2) var(--space-4);');
  expect(footer).not.toContain('grid-template-columns');
  expect(css).toMatch(/\.composer-model, \.composer-permissions\s*\{ flex: 0 1 auto; min-width: 0; \}/);
  expect(css).toMatch(/\.composer-permissions:empty\s*\{ display: none; \}/);
  expect(css).toMatch(/\.ctx-wrap\s*\{ display: flex; flex: 0 0 auto; \}/);
  expect(css).toMatch(/\.composer-foot \.perm-compact\s*\{[^}]*min-width: 0; max-width: 100%;/);
  expect(css).toMatch(/\.model-card-wrap \.model-label\s*\{[^}]*text-overflow: ellipsis;/);
  expect(css).toMatch(/\.perm-compact \.foot-pick\s*\{[^}]*max-width: 100%; overflow-wrap: anywhere;/);
  expect(phone).toMatch(/\.phone-stack \.composer-foot\s*\{ gap: 0 var\(--space-2\); padding: 0; \}/);
  expect(phone).toMatch(/\.phone-stack \.composer-foot \.foot-pick, \.phone-stack \.composer-foot \.ctx-ring\s*\{ min-height: 44px; \}/);
});

it('opens the bottom control upward and accents only the running state', () => {
  expect(agents).toMatch(/\.agents-popover\s*\{[^}]*inset:\s*auto auto calc\(100% \+ var\(--space-2\)\) 0;/);
  expect(agents).toMatch(/\.agents-button\[data-running='true'\] svg\s*\{[^}]*color: var\(--accent-fg\);/);
  expect(agents).toMatch(/\.agents-count\s*\{[^}]*background: transparent;[^}]*color: var\(--text-2\);/);
  expect(agents).toMatch(/\.agents-button\[data-running='true'\] \.agents-count\s*\{[^}]*background: var\(--accent\);[^}]*color: var\(--on-accent\);/);
  expect(agents).toMatch(/\.icon-btn\.agents-button\s*\{[^}]*user-select: none;/);
  expect(agents).toMatch(/\.agents-count\s*\{[^}]*height: 16px;[^}]*min-width: 16px;[^}]*user-select: none;/);
});

it('reserves the action row plus 16px at the scroll end, including on phones and short desktop panes', () => {
  const tx = css.match(/\.tx\s*\{([^}]+)\}/)?.[1];
  expect(tx).toContain('--tx-end-space: calc(26px + var(--space-6));');
  // The working line (or its hidden placeholder) and its gap are part of that space.
  expect(tx).toContain('padding-block: var(--space-6) max(0px, calc(var(--tx-end-space) - var(--tx-live-h) - var(--space-6)));');
  expect(css).toMatch(/\.tx-live-idle\s*\{[^}]*flex: 0 0 var\(--tx-live-h\);[^}]*visibility: hidden;/);
  expect(css).toMatch(/\.tx-live\s*\{\s*height: var\(--tx-live-h\);/);
  expect(tx).toContain('scroll-padding-block-end: var(--tx-end-space);');
  expect(css).toMatch(/\.tx-inner > \.tx-msg:not\(\.tx-msg-user\):not\(:has\(~ \.tx-msg:not\(\.tx-msg-user\)\)\) > \.tx-acts\s*\{\s*opacity: 1;/);
  const phoneTx = phone.match(/\.phone-stack \.tx\s*\{([^}]+)\}/g)?.at(-1);
  expect(phoneTx).toContain('--tx-end-space: calc(44px + var(--space-6));');
  expect(phoneTx).not.toMatch(/\bpadding:/);
  expect(css).toContain('.pane:has(> .composer) > .tx-with-chapters { min-height: 160px; }');
  expect(css).toMatch(/\.composer-context\s*\{[^}]*min-height: 0;[^}]*overflow-y: auto;/);
});
