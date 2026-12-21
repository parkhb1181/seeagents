import { api, ApiError } from '../api';
import { newReceiptId, savedValue, saveValue } from './recoveryStorage';

type NewSession = Parameters<typeof api.newSession>[0];

const ids = new Map<string, string>();

/**
 * Start a session once. When the answer is lost, starting again from the same place
 * (`from`: the draft or composer) repeats the same request, and the server answers with
 * the session it already started. An answer, also a refusal, ends that.
 */
export async function startSession(from: string, payload: NewSession) {
  const slot = 'start:' + from;
  const receipt = ids.get(slot) ?? savedValue<string>(slot) ?? newReceiptId();
  ids.set(slot, receipt);
  saveValue(slot, receipt);
  const answered = () => { ids.delete(slot); saveValue(slot); };
  try {
    const started = await api.newSession({ ...payload, receipt });
    answered();
    return started;
  } catch (e) {
    if (e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 408) answered();
    throw e;
  }
}
