// How every search on the Sessions page compares text: the engine's rule, so the page and the
// engine find the same rows. Lowercase without a locale (a locale's rule turns the "I" of
// "Image" into a dotless "ı" in Turkish), then drop the combining dot above (U+0307, which "İ"
// leaves), then write the dotless "ı" (U+0131) as "i".

const COMBINING_DOT_ABOVE = /\u0307/g;
const DOTLESS_I = /\u0131/g;

/** `text` as searches compare it: "Image", "IMAGE", "ımage" and "İmage" all read "image". */
export function foldForSearch(text: string): string {
  return text
    .toLowerCase()
    .replace(COMBINING_DOT_ABOVE, "")
    .replace(DOTLESS_I, "i");
}

/** Whether `text` holds `needle`, both folded as `foldForSearch` does; an empty needle matches. */
export function searchMatches(text: string, needle: string): boolean {
  return foldForSearch(text).includes(foldForSearch(needle));
}
