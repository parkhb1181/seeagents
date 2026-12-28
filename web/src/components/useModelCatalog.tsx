import { useEffect, useState } from 'react';
import { api } from '../api';
import type { ModelsResp } from '../types';

/** An agent may be updated while the page stays open; the server answers from its own cache. */
const FRESH_FOR = 5 * 60_000;
let cached: { at: number; answer: Promise<ModelsResp> } | null = null;

export function useModelCatalog(lifetime: 'shared' | 'mount', enabled = true): ModelsResp | null {
  const [models, setModels] = useState<ModelsResp | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    const load = () => {
      if (cached && Date.now() - cached.at >= FRESH_FOR) cached = null;
      const shared = lifetime === 'shared' ? (cached ??= { at: Date.now(), answer: api.getModels() }) : null;
      (shared?.answer ?? api.getModels()).then(
        (catalog) => { if (active) setModels(catalog); },
        () => { if (shared && shared === cached) cached = null; },
      );
    };
    load();
    const timer = lifetime === 'shared' ? setInterval(load, FRESH_FOR) : undefined;
    return () => { active = false; clearInterval(timer); };
  }, [lifetime, enabled]);
  return models;
}
