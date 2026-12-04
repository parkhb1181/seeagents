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
  expect(agents).toMatch(/\.agents-button\[data-running='true'\] svg,[\s\S]*?color: var\(--accent-fg\);/);
  expect(agents).toMatch(/\.agents-count\s*\{[^}]*color: var\(--text-2\);/);
});
