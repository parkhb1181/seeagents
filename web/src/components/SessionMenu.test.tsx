import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import type { MouseEvent, KeyboardEvent, PointerEvent } from 'react';
import { LANGS, translate } from '../i18n';
import { api } from '../api';
import { sessionMenuItems } from './SessionMenu';
import { Menu } from './Menu';
import { useSessionContextMenu, type MenuAnchor } from './useSessionContextMenu';

const session = { provider: 'codex' as const, id: 'demo', title: 'Demo', updated_at: '2026-12-04T00:00:00Z' };

describe('shared session context actions', () => {
  it('renders localized menu semantics, and archives without trashing or losing a name', () => {
    for (const lang of LANGS) {
      const t = (key: Parameters<typeof translate>[1], params?: Parameters<typeof translate>[2]) => translate(lang, key, params);
      const update = vi.fn();
      const rename = vi.fn();
      const openFolder = vi.spyOn(api, 'openSessionFolder').mockResolvedValue({ ok: true });
      const items = sessionMenuItems(t, session, { pinned: true }, { update, rename, reportLocalError: vi.fn() });
      const html = renderToStaticMarkup(<Menu label={t('sidebar.rowMenu', { title: 'Demo' })} items={items} onClose={vi.fn()} />);
      expect(html).toContain('role="menu"');
      expect(html.match(/role="menuitem"/g)).toHaveLength(5);
      expect(html).toContain(t('sidebar.exportMarkdown'));
      expect(html).toContain(t('sidebar.archive'));
      expect(html).toContain(t('sidebar.unpin'));
      expect(html).toContain(t('sidebar.rename'));
      expect(html).toContain(t('sidebar.openFolder'));
      items.find(i => i.key === 'archive')!.onSelect();
      expect(update).toHaveBeenCalledWith(expect.objectContaining({ archived: true, pinned: false, archiveUpdatedAt: session.updated_at }));
      items.find(i => i.key === 'folder')!.onSelect();
      expect(openFolder).toHaveBeenCalledOnce();
      openFolder.mockRestore();
      items.find(i => i.key === 'rename')!.onSelect();
      expect(rename).toHaveBeenCalledOnce();
      const archived = sessionMenuItems(t, session, { archived: true }, { update, rename });
      expect(archived.find(i => i.key === 'folder')).toBeUndefined();
      expect(archived.find(i => i.key === 'export')).toBeUndefined();
      expect(archived.find(i => i.key === 'archive')?.label).toBe(t('sidebar.unarchive'));
      archived.find(i => i.key === 'archive')!.onSelect();
      expect(update).toHaveBeenLastCalledWith(expect.objectContaining({ archived: false }));
      archived.find(i => i.key === 'pin')!.onSelect();
      expect(update).toHaveBeenLastCalledWith(expect.objectContaining({ archived: false, pinned: true }));
    }
  });

  it('downloads authenticated Markdown and reports failed exports without a download', async () => {
    const t = (key: Parameters<typeof translate>[1]) => translate('en', key);
    const reportLocalError = vi.fn();
    const item = sessionMenuItems(t, session, {}, { update: vi.fn(), rename: vi.fn(), reportLocalError })
      .find(i => i.key === 'export')!;
    const anchor = { click: vi.fn(), download: '', href: '' };
    const fetch = vi.fn().mockResolvedValueOnce(new Response('# Title', {
      headers: { 'Content-Disposition': 'attachment; filename="seeagents-codex-demo.md"' },
    })).mockResolvedValueOnce(Response.json({ error: 'session_not_found' }, { status: 404 }));
    vi.stubGlobal('fetch', fetch);
    vi.stubGlobal('localStorage', { getItem: () => 'synthetic' });
    vi.stubGlobal('document', { createElement: () => anchor });
    try {
      await item.onSelect();
      const [path, init] = fetch.mock.calls[0];
      expect(path).toBe('/api/sessions/codex/demo/export');
      expect(init.headers.get('Authorization')).toBe('Bearer synthetic');
      expect(anchor.download).toBe('seeagents-codex-demo.md');
      expect(anchor.href).toMatch(/^blob:/);
      await item.onSelect();
      expect(reportLocalError).toHaveBeenCalledWith(t('apiError.notFound'));
      expect(anchor.click).toHaveBeenCalledOnce();
    } finally { vi.unstubAllGlobals(); }
  });
});

describe('session menu input triggers', () => {
  function setup() {
    const onOpen = vi.fn<(key: string, anchor: MenuAnchor) => void>();
    let value!: ReturnType<typeof useSessionContextMenu>;
    function Harness() { value = useSessionContextMenu(onOpen); return null; }
    renderToStaticMarkup(<Harness />);
    const element = {} as HTMLButtonElement;
    const preventDefault = vi.fn(), stopPropagation = vi.fn();
    const base = { currentTarget: element, clientX: 20, clientY: 30, nativeEvent: {}, preventDefault, stopPropagation };
    const mouse = (extra = {}) => ({ ...base, ...extra }) as unknown as MouseEvent<HTMLButtonElement>;
    const pointer = (extra = {}) => ({ ...base, pointerId: 1, pointerType: 'touch', isPrimary: true, button: 0, ...extra }) as unknown as PointerEvent<HTMLButtonElement>;
    const key = (extra = {}) => ({ ...base, ...extra }) as unknown as KeyboardEvent<HTMLButtonElement>;
    return { value, onOpen, element, mouse, pointer, key, preventDefault, stopPropagation };
  }

  it('uses pointer position for right-click and the focused row for keyboard invocation', () => {
    vi.stubGlobal('window', { dispatchEvent: vi.fn() });
    try {
      const { value, onOpen, element, mouse, key, preventDefault, stopPropagation } = setup();
      value.bindings('demo').onContextMenu(mouse());
      expect(onOpen).toHaveBeenLastCalledWith('demo', { element, point: { x: 20, y: 30 } });
      expect(value.onKeyDown('demo', key({ key: 'F10', shiftKey: true }))).toBe(true);
      expect(onOpen).toHaveBeenLastCalledWith('demo', { element });
      expect(value.onKeyDown('demo', key({ key: 'ContextMenu' }))).toBe(true);
      expect(value.onKeyDown('demo', key({ key: 'F10' }))).toBe(false);
      expect(preventDefault).toHaveBeenCalledTimes(3);
      expect(stopPropagation).toHaveBeenCalledTimes(3);
    } finally { vi.unstubAllGlobals(); }
  });

  it('long press opens without activating the session; dragging and ordinary taps cancel it', () => {
    vi.stubGlobal('window', { dispatchEvent: vi.fn() });
    vi.useFakeTimers();
    try {
      const { value, onOpen, pointer, mouse, element, preventDefault } = setup();
      const bindings = value.bindings('demo');
      bindings.onPointerDown(pointer());
      vi.advanceTimersByTime(499);
      expect(onOpen).not.toHaveBeenCalled();
      vi.advanceTimersByTime(1);
      expect(onOpen).toHaveBeenCalledWith('demo', { element, point: { x: 20, y: 30 } });
      bindings.onPointerUp(pointer());
      bindings.onClickCapture(mouse());
      expect(preventDefault).toHaveBeenCalledOnce();
      onOpen.mockClear();
      bindings.onPointerDown(pointer());
      bindings.onPointerMove(pointer({ clientX: 40 }));
      vi.advanceTimersByTime(600);
      expect(onOpen).not.toHaveBeenCalled();
      bindings.onPointerDown(pointer());
      bindings.onPointerUp(pointer());
      vi.advanceTimersByTime(600);
      expect(onOpen).not.toHaveBeenCalled();
      bindings.onClickCapture(mouse());
      expect(preventDefault).toHaveBeenCalledOnce();
    } finally { vi.useRealTimers(); vi.unstubAllGlobals(); }
  });
});
