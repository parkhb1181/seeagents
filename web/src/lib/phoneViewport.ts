import { useLayoutEffect, useState } from 'react';

export function useNarrowScreen(): boolean {
  const [narrow, setNarrow] = useState(() => typeof matchMedia !== 'undefined' && matchMedia('(max-width: 760px)').matches);
  useLayoutEffect(() => {
    const query = matchMedia('(max-width: 760px)');
    const sync = () => setNarrow(query.matches);
    sync();
    query.addEventListener('change', sync);
    return () => query.removeEventListener('change', sync);
  }, []);
  return narrow;
}

export function viewportBox(innerHeight: number, viewport?: Pick<VisualViewport, 'height' | 'offsetTop' | 'scale'> | null) {
  // Do not re-layout the app during intentional pinch-to-zoom.
  if (!viewport || Math.abs(viewport.scale - 1) > 0.01) return null;
  return { height: Math.round(viewport.height), top: Math.round(viewport.offsetTop),
    keyboard: innerHeight - viewport.height > 100 };
}

/** WKWebView/Safari resize the visual viewport rather than the layout viewport
 * when the keyboard appears. The flex composer tracks the former. */
export function usePhoneViewport(enabled: boolean) {
  useLayoutEffect(() => {
    if (!enabled) return;
    const root = document.documentElement;
    root.classList.add('phone-viewport');
    const viewport = window.visualViewport;
    let frame = 0;
    const update = () => {
      const box = viewportBox(window.innerHeight, viewport);
      if (box) {
        root.style.setProperty('--phone-height', `${box.height}px`);
        root.style.setProperty('--phone-top', `${box.top}px`);
        root.classList.toggle('phone-keyboard', box.keyboard);
      }
    };
    const resize = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(update); };
    update();
    viewport?.addEventListener('resize', resize);
    viewport?.addEventListener('scroll', resize);
    window.addEventListener('resize', resize);
    return () => {
      cancelAnimationFrame(frame);
      viewport?.removeEventListener('resize', resize);
      viewport?.removeEventListener('scroll', resize);
      window.removeEventListener('resize', resize);
      root.classList.remove('phone-viewport', 'phone-keyboard');
      root.style.removeProperty('--phone-height');
      root.style.removeProperty('--phone-top');
    };
  }, [enabled]);
}
