/// When to look at the session list again so a "Closing soon" entry goes
/// away when its countdown ends, rather than at the next 5s poll.
///
/// Milliseconds from `now`, or null when there is nothing to wait for. Aimed
/// a little after the soonest deadline, since the daemon checks deadlines
/// once a second. A deadline already well past is left to the regular poll:
/// an older daemon checked only every 15s, and chasing it every quarter
/// second until it caught up would be a busy loop over IPC.
export const EXPIRY_SLACK_MS = 1500;
const STALE_MS = 3000;

export function nextExpiryRefresh(
  sessions: { expires_ms?: number | null }[],
  now: number,
): number | null {
  let soonest = Infinity;
  for (const s of sessions) {
    if (s.expires_ms && s.expires_ms > now - STALE_MS && s.expires_ms < soonest) soonest = s.expires_ms;
  }
  if (soonest === Infinity) return null;
  return Math.max(250, soonest - now + EXPIRY_SLACK_MS);
}
