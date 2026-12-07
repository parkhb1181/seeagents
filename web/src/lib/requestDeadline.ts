/** A cancellable request timeout usable on macOS 13 WebKit. */
export function requestDeadline(parent: AbortSignal, ms: number) {
  const ctl = new AbortController();
  const abort = () => ctl.abort();
  let timer: ReturnType<typeof setTimeout>;
  const renew = () => {
    clearTimeout(timer);
    timer = setTimeout(abort, ms);
  };
  if (parent.aborted) abort();
  else parent.addEventListener('abort', abort, { once: true });
  renew();
  return {
    signal: ctl.signal,
    renew,
    close() {
      clearTimeout(timer);
      parent.removeEventListener('abort', abort);
      abort();
    },
  };
}
