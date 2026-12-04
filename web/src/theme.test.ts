import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';

const css = readFileSync(new URL('./index.css', import.meta.url), 'utf8');

type RGB = [number, number, number];

const dark = css.match(/:root\s*\{([^}]+)\}/)?.[1] ?? '';
const tokens = new Map(Array.from(dark.matchAll(/(--[\w-]+):\s*([^;]+);/g), m => [m[1], m[2]]));

function token(name: string): string {
  const value = tokens.get('--' + name);
  if (!value) throw new Error(`Missing dark theme token: ${name}`);
  return value;
}

function color(name: string): RGB {
  const value = token(name);
  const hex = value.match(/^#([\da-f]{6})$/i)?.[1];
  if (hex) return [0, 2, 4].map(i => parseInt(hex.slice(i, i + 2), 16)) as RGB;
  const mix = value.match(/^color-mix\(in srgb, var\(--([\w-]+)\) (\d+)%, var\(--([\w-]+)\)\)$/);
  if (mix) {
    const [a, b] = [color(mix[1]), color(mix[3])];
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

function contrast(fg: string, bg: string): number {
  const [a, b] = [luminance(color(fg)), luminance(color(bg))];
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
