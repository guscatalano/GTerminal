/// How many WebGL contexts the window keeps alive at once.
///
/// Chromium allows a page 16. Past that it silently takes the context of
/// the oldest canvas, and a terminal whose context is taken shows a white
/// box with a small sad face until something re-creates it. When every tab
/// owned one, opening a 17th started a ring that never stopped: a tab lost
/// its context, recovery gave it a new one, that pushed the page past 16
/// again and Chromium took the next oldest - one tab every five seconds,
/// forever, and the white box every time the ring reached the tab on
/// screen.
///
/// Half the limit, because the windows of one app can share a renderer
/// process and with it the count, and because only the panes on screen
/// draw anything: a hidden tab does nothing with a context but hold it.
export const WEBGL_MAX_LIVE = 8;

/// Which tabs give their WebGL context up so the rest fit the budget.
///
/// What is on screen is never chosen, even if it alone is over budget -
/// a visible pane going white is the bug, not the remedy. Among the rest
/// the least recently shown goes first; a tab never shown at all counts
/// as oldest. Ties fall to the lower id so the answer does not depend on
/// map order.
export function webglEvictions(
  live: number[],
  visible: Set<number>,
  lastShown: Map<number, number>,
  max: number = WEBGL_MAX_LIVE
): number[] {
  const excess = live.length - max;
  if (excess <= 0) return [];
  return live
    .filter((id) => !visible.has(id))
    .sort((a, b) => (lastShown.get(a) ?? -1) - (lastShown.get(b) ?? -1) || a - b)
    .slice(0, excess);
}
