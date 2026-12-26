/**
 * Leaves the field being typed in, before the page or section it is on is taken off the screen. A
 * field saves when it is left, and React says nothing of one that is only taken away: what was
 * typed would go with it.
 */
export function leaveField() {
  if (typeof document === "undefined") return;
  const field = document.activeElement as HTMLElement | null;
  if (field?.matches?.("input, textarea")) field.blur();
}
