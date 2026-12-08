import type { ToolKind } from "../../../shared/sessions";

export const DEFAULT_MAX_PATH_LEN = 56;

export interface FormattedPath {
  /** Text shown inline (relative inside project; real path with `~` and middle shortening outside). */
  display: string;
  /** Full resolved path (relative inside project; real absolute path outside). */
  full: string;
  /** True when the path resolves outside the project folder. */
  outside: boolean;
  /** Tooltip text when the full path differs from the display text. */
  tooltip?: string;
}

export interface FormattedStepTitle {
  text: string;
  tooltip?: string;
}

const WIN_DRIVE_RE = /^[A-Za-z]:[\\/]/;
const URL_SCHEME_RE = /^[A-Za-z][A-Za-z0-9+.-]*:\/\//;
const LABELED_PATH_RE =
  /^([A-Za-z][A-Za-z0-9 _-]{0,30}(?::|\s))\s*((?:\/|~[\\/]|\.\.?[\\/]|[A-Za-z]:[\\/]).+)$/;
const EMBEDDED_PATH_RE =
  /(^|[\s:(])((?:\.\.[\\/])+[^\s),;]+|(?:~[\\/]|\/|[A-Za-z]:[\\/])[^\s),;]+)/g;

function isWindowsAbsolute(value: string): boolean {
  return WIN_DRIVE_RE.test(value);
}

function isPosixAbsolute(value: string): boolean {
  return value.startsWith("/") && !value.startsWith("//");
}

function isHomeRelative(value: string): boolean {
  return value === "~" || value.startsWith("~/") || value.startsWith("~\\");
}

function normalizePosixAbsolute(raw: string): string {
  const stack: string[] = [];
  for (const part of raw.split("/")) {
    if (!part || part === ".") continue;
    if (part === "..") {
      stack.pop();
    } else {
      stack.push(part);
    }
  }
  return `/${stack.join("/")}`;
}

function normalizeWinAbsolute(raw: string): string {
  const drive = raw.slice(0, 2);
  const rest = raw.slice(2);
  const stack: string[] = [];
  for (const part of rest.split(/[\\/]+/)) {
    if (!part || part === ".") continue;
    if (part === "..") {
      stack.pop();
    } else {
      stack.push(part);
    }
  }
  return `${drive}\\${stack.join("\\")}`;
}

function normalizeRelativeSegments(raw: string): {
  up: number;
  parts: string[];
} {
  let up = 0;
  const parts: string[] = [];
  for (const part of raw.split(/[\\/]+/)) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (parts.length > 0) parts.pop();
      else up += 1;
    } else {
      parts.push(part);
    }
  }
  return { up, parts };
}

function normalizeAbsolute(raw: string): string | undefined {
  if (isWindowsAbsolute(raw)) return normalizeWinAbsolute(raw);
  if (isPosixAbsolute(raw)) return normalizePosixAbsolute(raw);
  return undefined;
}

function resolveAgainstProject(
  rawPath: string,
  projectNorm: string | undefined,
  homeNorm: string | undefined,
): { abs?: string; relOnly?: string; outside: boolean } {
  if (isHomeRelative(rawPath)) {
    const tail = rawPath.slice(1).replace(/^[\\/]+/, "");
    if (homeNorm) {
      const joined = isWindowsAbsolute(homeNorm)
        ? normalizeWinAbsolute(`${homeNorm}\\${tail}`)
        : normalizePosixAbsolute(`${homeNorm}/${tail}`);
      return classifyAbsolute(joined, projectNorm);
    }
    const norm = normalizeRelativeSegments(tail);
    const full = norm.parts.length > 0 ? `~/${norm.parts.join("/")}` : "~";
    return { abs: full, outside: true };
  }

  const directAbs = normalizeAbsolute(rawPath);
  if (directAbs) {
    return classifyAbsolute(directAbs, projectNorm);
  }

  if (projectNorm) {
    const joined = isWindowsAbsolute(projectNorm)
      ? normalizeWinAbsolute(`${projectNorm}\\${rawPath}`)
      : normalizePosixAbsolute(`${projectNorm}/${rawPath}`);
    return classifyAbsolute(joined, projectNorm);
  }

  // No project root known: classify strictly from relative dot segments.
  const rel = normalizeRelativeSegments(rawPath);
  if (rel.up > 0) {
    return {
      relOnly: rel.parts.length > 0 ? `…/${rel.parts.join("/")}` : "…",
      outside: true,
    };
  }
  return {
    relOnly: rel.parts.length > 0 ? rel.parts.join("/") : ".",
    outside: false,
  };
}

function classifyAbsolute(
  absPath: string,
  projectNorm: string | undefined,
): { abs: string; relOnly?: string; outside: boolean } {
  if (!projectNorm) {
    return { abs: absPath, outside: false };
  }
  if (isWindowsAbsolute(projectNorm) && isWindowsAbsolute(absPath)) {
    const projLower = projectNorm.toLowerCase();
    const absLower = absPath.toLowerCase();
    if (absLower === projLower) {
      return { abs: absPath, relOnly: ".", outside: false };
    }
    const prefix = projLower.endsWith("\\") ? projLower : `${projLower}\\`;
    if (absLower.startsWith(prefix)) {
      const rel = absPath.slice(prefix.length).replace(/\\/g, "/");
      return { abs: absPath, relOnly: rel || ".", outside: false };
    }
    return { abs: absPath, outside: true };
  }
  if (isPosixAbsolute(projectNorm) && isPosixAbsolute(absPath)) {
    if (absPath === projectNorm) {
      return { abs: absPath, relOnly: ".", outside: false };
    }
    const prefix = projectNorm === "/" ? "/" : `${projectNorm}/`;
    if (absPath.startsWith(prefix)) {
      const rel = absPath.slice(prefix.length);
      return { abs: absPath, relOnly: rel || ".", outside: false };
    }
    return { abs: absPath, outside: true };
  }
  return { abs: absPath, outside: true };
}

function applyHomeTilde(absPath: string, homeNorm: string | undefined): string {
  if (!homeNorm) return absPath;
  if (isWindowsAbsolute(homeNorm) && isWindowsAbsolute(absPath)) {
    const cleanHome = homeNorm.replace(/\\+$/, "");
    if (cleanHome.length <= 2) return absPath;
    const homeLower = cleanHome.toLowerCase();
    const absLower = absPath.toLowerCase();
    if (absLower === homeLower) return "~";
    if (absLower.startsWith(`${homeLower}\\`)) {
      return `~/${absPath.slice(cleanHome.length + 1).replace(/\\/g, "/")}`;
    }
    return absPath;
  }
  if (isPosixAbsolute(homeNorm) && isPosixAbsolute(absPath)) {
    if (homeNorm === "/") return absPath;
    if (absPath === homeNorm) return "~";
    if (absPath.startsWith(`${homeNorm}/`)) {
      return `~/${absPath.slice(homeNorm.length + 1)}`;
    }
    return absPath;
  }
  return absPath;
}

function truncateMiddleChars(text: string, maxLen: number): string {
  const chars = [...text];
  if (chars.length <= maxLen) return text;
  if (maxLen <= 1) return "…";
  const budget = maxLen - 1;
  const head = Math.ceil(budget / 2);
  const tail = Math.floor(budget / 2);
  return `${chars.slice(0, head).join("")}…${chars.slice(chars.length - tail).join("")}`;
}

/**
 * Shortens a long path in the middle while keeping the leading anchor (`~/` or root + first
 * folder) and the trailing file name intact.
 */
export function shortenMiddlePath(
  path: string,
  maxLen = DEFAULT_MAX_PATH_LEN,
): string {
  if ([...path].length <= maxLen) return path;

  let prefix = "";
  let sep = "/";
  let rest = path;
  if (path.startsWith("~/")) {
    prefix = "~/";
    sep = "/";
    rest = path.slice(2);
  } else if (isWindowsAbsolute(path)) {
    prefix = `${path.slice(0, 2)}\\`;
    sep = "\\";
    rest = path.slice(3);
  } else if (path.startsWith("/")) {
    prefix = "/";
    sep = "/";
    rest = path.slice(1);
  }

  const segments = rest.split(/[\\/]+/).filter(Boolean);
  if (segments.length <= 1) {
    return truncateMiddleChars(path, maxLen);
  }

  const build = (left: string[], right: string[]): string => {
    const leftPart = left.length > 0 ? `${left.join(sep)}${sep}` : "";
    const rightPart = right.length > 0 ? `${sep}${right.join(sep)}` : "";
    return `${prefix}${leftPart}…${rightPart}`;
  };

  const left: string[] = [segments[0]];
  const right: string[] = [segments[segments.length - 1]];
  if ([...build(left, right)].length > maxLen) {
    const compact = build([], right);
    return [...compact].length <= maxLen
      ? compact
      : truncateMiddleChars(path, maxLen);
  }

  let leftIdx = 1;
  let rightIdx = segments.length - 2;
  let canExpandLeft = leftIdx < rightIdx;
  let canExpandRight = leftIdx < rightIdx;

  while ((canExpandLeft || canExpandRight) && leftIdx < rightIdx) {
    let added = false;
    if (canExpandLeft && leftIdx < rightIdx) {
      const nextLeft = [...left, segments[leftIdx]];
      if ([...build(nextLeft, right)].length <= maxLen) {
        left.push(segments[leftIdx]);
        leftIdx += 1;
        added = true;
      } else {
        canExpandLeft = false;
      }
    }
    if (canExpandRight && leftIdx < rightIdx) {
      const nextRight = [segments[rightIdx], ...right];
      if ([...build(left, nextRight)].length <= maxLen) {
        right.unshift(segments[rightIdx]);
        rightIdx -= 1;
        added = true;
      } else {
        canExpandRight = false;
      }
    }
    if (!added) break;
  }

  return build(left, right);
}

/**
 * Formats a file path for display:
 * - Inside `projectPath`: shown relative to the project folder.
 * - Outside `projectPath`: shown as its real path, with `homeDir` written as `~` when known,
 *   middle-shortened when long, with the full path in `tooltip`. Never shows a run of `../`.
 */
export function formatDisplayPath(
  rawPath: string,
  projectPath?: string,
  homeDir?: string,
  maxLen = DEFAULT_MAX_PATH_LEN,
): FormattedPath {
  const trimmed = rawPath.trim();
  if (!trimmed) {
    return { display: rawPath, full: rawPath, outside: false };
  }

  const projectNorm = projectPath
    ? normalizeAbsolute(projectPath.trim())
    : undefined;
  const homeNorm = homeDir ? normalizeAbsolute(homeDir.trim()) : undefined;
  const resolved = resolveAgainstProject(trimmed, projectNorm, homeNorm);

  if (!resolved.outside) {
    const rel = resolved.relOnly ?? resolved.abs ?? trimmed;
    return {
      display: rel,
      full: rel,
      outside: false,
    };
  }

  const full = resolved.abs ?? resolved.relOnly ?? trimmed;
  const withTilde = resolved.abs
    ? applyHomeTilde(resolved.abs, homeNorm)
    : full;
  const display = shortenMiddlePath(withTilde, maxLen);
  return {
    display,
    full,
    outside: true,
    ...(full !== display ? { tooltip: full } : {}),
  };
}

function looksLikeSinglePath(text: string): boolean {
  if (!text || URL_SCHEME_RE.test(text)) return false;
  if (
    isPosixAbsolute(text) ||
    isWindowsAbsolute(text) ||
    isHomeRelative(text) ||
    text.startsWith("./") ||
    text.startsWith("../") ||
    text.startsWith(".\\") ||
    text.startsWith("..\\")
  ) {
    return true;
  }
  if (!text.includes(" ") && (text.includes("/") || text.includes("\\"))) {
    return true;
  }
  return false;
}

function looksLikePathSegment(text: string): boolean {
  const trimmed = text.trim();
  if (!trimmed || URL_SCHEME_RE.test(trimmed)) return false;
  return (
    isPosixAbsolute(trimmed) ||
    isWindowsAbsolute(trimmed) ||
    isHomeRelative(trimmed) ||
    trimmed.startsWith("./") ||
    trimmed.startsWith("../") ||
    trimmed.startsWith(".\\") ||
    trimmed.startsWith("..\\") ||
    trimmed.includes("/") ||
    trimmed.includes("\\")
  );
}

/**
 * Formats file paths appearing in `edit` and `read` step titles while leaving every other
 * tool kind's title untouched.
 */
export function formatStepTitle(
  title: string,
  tool: ToolKind,
  projectPath?: string,
  homeDir?: string,
): FormattedStepTitle {
  if (tool !== "edit" && tool !== "read") {
    return { text: title };
  }
  const trimmed = title.trim();
  if (!trimmed) return { text: title };

  // 1. Whole title is a single path (e.g. Claude's Edit/Read tool titles).
  if (looksLikeSinglePath(trimmed)) {
    const formatted = formatDisplayPath(trimmed, projectPath, homeDir);
    return {
      text: formatted.display,
      ...(formatted.tooltip ? { tooltip: formatted.tooltip } : {}),
    };
  }

  // 2. Leading verb/label followed by one path or comma-separated paths
  //    (e.g. "Edit /a/b.ts, /a/c.ts", "edit ../../../.gemini/plan.md", "View File: /a/b.md").
  const labeled = LABELED_PATH_RE.exec(trimmed);
  if (labeled) {
    const prefix = labeled[1];
    const tail = labeled[2];
    const parts = tail.includes(", ") ? tail.split(", ") : [tail];
    if (parts.every(looksLikePathSegment)) {
      const formattedParts = parts.map((part) =>
        formatDisplayPath(part, projectPath, homeDir),
      );
      const displayText = `${prefix}${formattedParts.map((p) => p.display).join(", ")}`;
      const fullText = `${prefix}${formattedParts.map((p) => p.full).join(", ")}`;
      return {
        text: displayText,
        ...(fullText !== displayText ? { tooltip: fullText } : {}),
      };
    }
  }

  // 3. Embedded paths inside an edit/read title (skipping URLs).
  let changed = false;
  const fullParts: string[] = [];
  let lastIndex = 0;

  const displayText = title.replace(
    EMBEDDED_PATH_RE,
    (match, lead: string, token: string, offset: number) => {
      if (URL_SCHEME_RE.test(token)) return match;
      const before = title.slice(Math.max(0, offset - 3), offset + lead.length);
      if (before.endsWith("://")) return match;
      const formatted = formatDisplayPath(token, projectPath, homeDir);
      fullParts.push(title.slice(lastIndex, offset), lead, formatted.full);
      lastIndex = offset + match.length;
      if (formatted.display !== token) changed = true;
      return `${lead}${formatted.display}`;
    },
  );

  if (!changed) {
    return { text: title };
  }

  fullParts.push(title.slice(lastIndex));
  const fullText = fullParts.join("");
  return {
    text: displayText,
    ...(fullText !== displayText ? { tooltip: fullText } : {}),
  };
}

/** Splits a turn summary's file list into project files and files outside the project. */
export function partitionProjectFiles(
  files: readonly string[],
  projectPath?: string,
  homeDir?: string,
): { inside: FormattedPath[]; outside: FormattedPath[] } {
  const inside: FormattedPath[] = [];
  const outside: FormattedPath[] = [];
  const seen = new Set<string>();

  for (const raw of files) {
    const formatted = formatDisplayPath(raw, projectPath, homeDir);
    const dedupeKey = `${formatted.outside ? "out" : "in"}:${formatted.full}`;
    if (seen.has(dedupeKey)) continue;
    seen.add(dedupeKey);
    if (formatted.outside) outside.push(formatted);
    else inside.push(formatted);
  }

  return { inside, outside };
}
