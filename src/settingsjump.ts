/// Where the gear opens Settings. While the "an update is available" dot is
/// on it, at Updates: that is what the dot is about, and where it is cleared.
/// Opened at the top instead, the Updates section sat at the far end of a
/// long page, and clearing the dot meant hunting for it.
export function gearTarget(hasUpdate: boolean): string | undefined {
  return hasUpdate ? "Updates" : undefined;
}

/// Run `act` on what `find` returns, as soon as it returns something:
/// at once if it is already there, otherwise checked again every `stepMs`
/// for up to `limitMs`, then given up quietly. For a settings section that
/// is built after an async call - Updates waits on update_status - so a jump
/// made the moment the page opens would otherwise find no heading yet.
export function whenPresent<T>(
  find: () => T | null | undefined,
  act: (found: T) => void,
  schedule: (fn: () => void, ms: number) => void,
  stepMs = 50,
  limitMs = 3000
): void {
  let waited = 0;
  const attempt = () => {
    const found = find();
    if (found) {
      act(found);
      return;
    }
    if (waited >= limitMs) return;
    waited += stepMs;
    schedule(attempt, stepMs);
  };
  attempt();
}
