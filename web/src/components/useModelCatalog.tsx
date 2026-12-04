import { useEffect, useState } from 'react';
import { api } from '../api';
import type { ModelsResp } from '../types';

let cached: Promise<ModelsResp> | null = null;

export function useModelCatalog(lifetime: 'shared' | 'mount', enabled = true): ModelsResp | null {
  const [models, setModels] = useState<ModelsResp | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let active = true;
    const request = lifetime === 'shared' ? (cached ??= api.getModels()) : api.getModels();
    request.then(
      (catalog) => { if (active) setModels(catalog); },
      () => { if (request === cached) cached = null; },
    );
    return () => { active = false; };
  }, [lifetime, enabled]);
  return models;
}
