/** Whether nothing on the page has the focus: what had it is gone. */
export function focusIsLost(): boolean {
  if (typeof document === "undefined") return false;
  const active = document.activeElement;
  return !active || active === document.body || active.isConnected === false;
}
