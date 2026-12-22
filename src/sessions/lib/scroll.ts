/** Distance from the bottom (in px) that still counts as sticking to the bottom. */
export const BOTTOM_THRESHOLD = 32;

export interface ScrollMetrics {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

export function isNearBottom(
  metrics: ScrollMetrics,
  threshold = BOTTOM_THRESHOLD,
): boolean {
  return (
    metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight <= threshold
  );
}
