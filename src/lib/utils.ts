import { clsx, type ClassValue } from "clsx";
import { twMerge } from "tailwind-merge";
export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs));
}

/**
 * Whether the page runs under a content security policy that refuses inline styles: the phone's
 * page (phone.html marks its root element `data-strict-styles`, and the engine sends that policy).
 * A component that would add a `<style>` element (Radix's scroll area and select do) draws a plain
 * one there instead.
 */
export function strictStyles(): boolean {
  return (
    typeof document !== "undefined" &&
    document.documentElement?.hasAttribute?.("data-strict-styles") === true
  );
}
