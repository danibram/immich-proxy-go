import { api, ApiError, PasswordRequiredError } from './client';
import type { SharedLink } from './types';

const interval = 5 * 60_000;
const retryDelay = 15_000;

function nextCheck(expiresAt: string | null) {
  const expiry = expiresAt ? Date.parse(expiresAt) - Date.now() : NaN;
  return expiry > 0 ? Math.min(interval, expiry) : interval;
}

export function watchShareAccess(
  link: Pick<SharedLink, 'id' | 'expiresAt'>,
  onDenied: (needsPassword: boolean) => void,
) {
  const client = api;
  let stopped = false;
  let pending: AbortController | undefined;
  let due = Date.now() + nextCheck(link.expiresAt);
  let timer = window.setTimeout(check, due - Date.now());

  function schedule(delay: number) {
    due = Date.now() + delay;
    window.clearTimeout(timer);
    timer = window.setTimeout(check, delay);
  }

  async function check() {
    if (pending || stopped || document.hidden) return;
    if (Date.now() < due) {
      schedule(due - Date.now());
      return;
    }
    pending = new AbortController();
    const timeout = window.setTimeout(() => pending?.abort(), retryDelay);
    try {
      const current = await client.checkShareAccess(pending.signal);
      if (stopped) return;
      if (current.id !== link.id) {
        onDenied(false);
      } else {
        schedule(nextCheck(current.expiresAt));
      }
    } catch (error) {
      if (stopped) return;
      if (error instanceof PasswordRequiredError) {
        onDenied(true);
      } else if (error instanceof ApiError && [401, 403, 404, 410].includes(error.status)) {
        onDenied(error.status === 401);
      } else {
        schedule(retryDelay);
      }
    } finally {
      window.clearTimeout(timeout);
      pending = undefined;
    }
  }

  document.addEventListener('visibilitychange', check);
  window.addEventListener('pageshow', check);
  return () => {
    stopped = true;
    pending?.abort();
    window.clearTimeout(timer);
    document.removeEventListener('visibilitychange', check);
    window.removeEventListener('pageshow', check);
  };
}
