import { useSyncExternalStore } from 'react';
import { isUnsaved, watchUnsaved } from './recoveryStorage';

/** Whether the value stored under `name` could not be saved and is lost on closing. */
export function useUnsaved(name: string): boolean {
  const get = () => isUnsaved(name);
  return useSyncExternalStore(watchUnsaved, get, get);
}
