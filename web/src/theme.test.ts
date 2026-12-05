import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';

const css = readFileSync(new URL('./index.css', import.meta.url), 'utf8');

type RGB = [number, number, number];

const dark = css.match(/:root\s*\{([^}]+)\}/)?.[1] ?? '';
const tokens = new Map(Array.from(dark.matchAll(/(--[\w-]+):\s*([^;]+);/g), m => [m[1], m[2]]));

const light = css.match(/:root\[data-theme='light'\]\s*\{([^}]+)\}/)?.[1] ?? '';
const lightTokens = new Map([...tokens, ...Array.from(light.matchAll(/(--[\w-]+):\s*([^;]+);/g), m => [m[1], m[2]] as const)]);

function token(name: string, palette = tokens): string {
  const value = palette.get('--' + name);
  if (!value) throw new Error(`Missing theme token: ${name}`);
  return value;
}

function color(name: string, palette = tokens): RGB {
  const value = token(name, palette);
  const hex = value.match(/^#([\da-f]{6})$/i)?.[1];
  if (hex) return [0, 2, 4].map(i => parseInt(hex.slice(i, i + 2), 16)) as RGB;
  const mix = value.match(/^color-mix\(in srgb, var\(--([\w-]+)\) (\d+)%, var\(--([\w-]+)\)\)$/);
  if (mix) {
    const [a, b] = [color(mix[1], palette), color(mix[3], palette)];
    const p = Number(mix[2]) / 100;
    return a.map((v, i) => v * p + b[i] * (1 - p)) as RGB;
  }
  throw new Error(`Unsupported color: ${name} = ${value}`);
}

function luminance(rgb: RGB): number {
  const [r, g, b] = rgb.map(v => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(fg: string, bg: string, palette = tokens): number {
  const [a, b] = [luminance(color(fg, palette)), luminance(color(bg, palette))];
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

const surfaces = ['bg', 'surface', 'surface-2', 'chrome', 'chrome-2', 'chrome-3', 'border'];
const syntax = ['syntax-keyword', 'syntax-string', 'syntax-number'];

describe('warm dark theme', () => {
  it('keeps neutral surfaces, borders and secondary marks free of a green cast', () => {
    for (const name of [...surfaces, 'border-strong', 'chrome-line', 'chrome-ink', 'on-accent',
      'text', 'text-2', 'text-reading', 'bar', 'status-inactive-mark',
      'switch-track', 'switch-knob', 'switch-checked-track']) {
      const [r, g, b] = color(name);
      expect(r, name).toBeGreaterThanOrEqual(g);
      expect(g, name).toBeGreaterThanOrEqual(b);
    }
  });

  it('meets WCAG AA for reading, secondary, accent, state and syntax text on dark surfaces', () => {
    const foregrounds = ['text', 'text-reading', 'text-2', 'accent-fg', 'running', 'needs',
      'failed', 'done-new', 'bash', 'provider-claude', 'provider-antigravity', ...syntax];
    for (const fg of foregrounds) {
      for (const bg of surfaces) {
        expect(contrast(fg, bg), `${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
      }
    }
    expect(contrast('on-accent', 'accent')).toBeGreaterThanOrEqual(4.5);
    expect(contrast('surface', 'chrome-ink')).toBeGreaterThanOrEqual(4.5);
  });

  it('keeps diff text, comments and syntax legible on semantic tints', () => {
    for (const fg of ['text', 'text-2', ...syntax]) {
      for (const bg of ['diff-added-bg', 'diff-deleted-bg']) {
        expect(contrast(fg, bg), `${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it('keeps the subdued non-text indicators visible on dark surfaces', () => {
    for (const fg of ['bar', 'status-inactive-mark']) {
      for (const bg of surfaces) {
        expect(contrast(fg, bg), `${fg} on ${bg}`).toBeGreaterThanOrEqual(3);
      }
    }
  });
});

describe('usage quota cards in both themes', () => {
  it.each([['dark', tokens], ['light', lightTokens]] as const)('keeps text, warning badges and remaining bars legible in %s mode', (_theme, palette) => {
    for (const fg of ['text', 'text-2', 'failed', 'needs']) {
      expect(contrast(fg, 'surface', palette), fg).toBeGreaterThanOrEqual(4.5);
    }
    expect(contrast('bar', 'border', palette)).toBeGreaterThanOrEqual(3);
    const usageWarning = /\.quota-pace-warning\s*\{([^}]+)\}/.exec(readFileSync(new URL('./components/quota.css', import.meta.url), 'utf8'))?.[1] ?? '';
    const tint = usageWarning.match(/background:\s*([^;]+);/)?.[1];
    if (!tint) throw new Error('Missing quota warning background');
    const tintedPalette = new Map(palette);
    tintedPalette.set('--usage-warning-test', tint);
    expect(contrast('needs', 'usage-warning-test', tintedPalette)).toBeGreaterThanOrEqual(4.5);
  });
});

it.each([['dark', tokens], ['light', lightTokens]] as const)('keeps the running-agent badge and neutral zero legible in %s mode', (_theme, palette) => {
  expect(contrast('on-accent', 'accent', palette)).toBeGreaterThanOrEqual(4.5);
  for (const bg of ['chrome', 'surface', 'chrome-3']) {
    expect(contrast('text-2', bg, palette)).toBeGreaterThanOrEqual(4.5);
  }
});

describe('provider tones', () => {
  const providers = ['claude', 'codex', 'antigravity'];
  it.each([['dark', tokens], ['light', lightTokens]] as const)('keeps provider text AA and rings/bars visible in %s mode', (_theme, palette) => {
    for (const p of providers) {
      for (const bg of ['bg', 'surface', 'surface-2', 'chrome']) {
        expect(contrast(`provider-${p}`, bg, palette), `provider-${p} on ${bg}`).toBeGreaterThanOrEqual(4.5);
        expect(contrast(`provider-${p}-fill`, bg, palette), `provider-${p}-fill on ${bg}`).toBeGreaterThanOrEqual(3);
      }
    }
  });

  it('keeps meters neutral and lets only warning and critical colours tint them', () => {
    const quota = readFileSync(new URL('./components/quota.css', import.meta.url), 'utf8');
    expect(quota).toMatch(/\.quota-ring-arc\s*\{[^}]*stroke:\s*var\(--quota-warning, var\(--quota-fill\)\)/);
    expect(quota).toMatch(/\.quota-detail-track > span\s*\{[^}]*background:\s*var\(--quota-warning, var\(--quota-fill\)\)/);
    expect(quota).not.toMatch(/(stroke|background):\s*var\(--quota-warning, var\(--prov-fill/);
    for (const p of providers) expect(quota).toContain(`.prov-tone-${p} { --prov-fill: var(--provider-${p}-fill); --prov-fg: var(--provider-${p});`);
  });
});
