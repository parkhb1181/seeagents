import { api, ApiError } from '../api';
import { newReceiptId, savedValue, saveValue } from './recoveryStorage';

type NewSession = Parameters<typeof api.newSession>[0];

const ids = new Map<string, string>();

/** Of those, what does not end a request: it is still being worked on, or the phone's desktop
 * checked the folder before looking at the request at all. */
const OPEN = ['start_pending', 'folder_missing'];

/** What the start itself answers with (`POST /api/sessions/new`). Any other refusal, such
 * as a rate limit or a login check in front of it, says nothing about an earlier request. */
const REFUSALS = [400, 409, 413, 422];

/**
 * Start a session once. When the answer is lost, starting again from the same place
 * (`from`: the draft or composer) repeats the same request, and the server answers with
 * the session it already started. An answer, also a refusal, ends that, except
 * those in `OPEN` and one without its reason. `unsaved`: what to fail with, before anything
 * is sent, when the request cannot be remembered (nobody is there to see a warning).
 */
export async function startSession(from: string, payload: NewSession, unsaved?: string) {
  const slot = 'start:' + from;
  const receipt = ids.get(slot) ?? savedValue<string>(slot) ?? newReceiptId();
  ids.set(slot, receipt);
  if (!saveValue(slot, receipt) && unsaved) { ids.delete(slot); throw new Error(unsaved); }
  const answered = () => { ids.delete(slot); saveValue(slot); };
  try {
    const started = await api.newSession({ ...payload, receipt });
    // Cut off or garbled on the way: that is no answer either.
    if (typeof started?.ok !== 'boolean') throw new ApiError(0, 'network error');
    answered();
    return started;
  } catch (e) {
    if (e instanceof ApiError && !e.undelivered && REFUSALS.includes(e.status) && !OPEN.includes(e.message) && !/^HTTP \d+$/.test(e.message)) answered();
    throw e;
  }
}
