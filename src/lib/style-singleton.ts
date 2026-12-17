// Stands in for the `react-style-singleton` package (vite.config.ts aliases it here), with the
// same three functions. Radix's scroll lock (react-remove-scroll) adds its rules through it while
// a dialog, sheet or menu is open. The package writes them into a `<style>` element, which a
// policy without 'unsafe-inline' styles refuses (the phone page's, crates/relay-agents/src/http.rs
// `PAGE_POLICY`); a constructed style sheet adopted by the document is not markup, so the same
// rules apply under that policy. Where constructed sheets are missing, the element is made as
// before.

import { useEffect, type FC } from "react";

interface Sheet {
  add(style: string): void;
  remove(): void;
}

/** Whether this document takes constructed style sheets. */
function constructable(): boolean {
  return (
    typeof document !== "undefined" &&
    typeof CSSStyleSheet !== "undefined" &&
    Array.isArray(document.adoptedStyleSheets) &&
    typeof CSSStyleSheet.prototype.replaceSync === "function"
  );
}

/** The package's way: a `<style>` element in the head. */
function styleElement(css: string): (() => void) | null {
  if (typeof document === "undefined") return null;
  const tag = document.createElement("style");
  tag.appendChild(document.createTextNode(css));
  (document.head ?? document.getElementsByTagName("head")[0]).appendChild(tag);
  return () => tag.parentNode?.removeChild(tag);
}

/** The rules as a sheet adopted by the document, taken out again by the returned call. */
function adoptedSheet(css: string): () => void {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(css);
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
  return () => {
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter(
      (adopted) => adopted !== sheet,
    );
  };
}

/** One set of rules shared by every user: added by the first, taken out after the last. */
export const stylesheetSingleton = (): Sheet => {
  let counter = 0;
  let takeOut: (() => void) | null = null;
  return {
    add(style: string) {
      if (counter === 0)
        takeOut = constructable() ? adoptedSheet(style) : styleElement(style);
      counter += 1;
    },
    remove() {
      counter -= 1;
      if (counter === 0 && takeOut) {
        takeOut();
        takeOut = null;
      }
    },
  };
};

/** A hook that holds the rules while its component is mounted. */
export const styleHookSingleton = () => {
  const sheet = stylesheetSingleton();
  return function useStyle(styles: string, isDynamic?: boolean) {
    useEffect(
      () => {
        sheet.add(styles);
        return () => sheet.remove();
      },
      // As the package does: the rules are read again only when they are dynamic.
      // eslint-disable-next-line react-hooks/exhaustive-deps
      [styles && isDynamic],
    );
  };
};

/** A component that holds the rules while it is mounted. */
export const styleSingleton = (): FC<{ styles: string; dynamic?: boolean }> => {
  const useStyle = styleHookSingleton();
  const Sheet: FC<{ styles: string; dynamic?: boolean }> = ({
    styles,
    dynamic,
  }) => {
    useStyle(styles, dynamic);
    return null;
  };
  return Sheet;
};
