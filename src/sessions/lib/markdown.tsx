import {
  createContext,
  memo,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ComponentProps,
  type ReactNode,
} from "react";
import { Check, Copy } from "lucide-react";
import Markdown, {
  type Components,
  type ExtraProps,
  type UrlTransform,
} from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import remarkGfm from "remark-gfm";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/data/i18n";
import { cn } from "@/lib/utils";
import { SCROLL_FOCUS_CLASS, useScrollFocus } from "./use-scroll-focus";

const MAX_LINK_LEN = 2048;
const COPIED_RESET_MS = 1500;
const REMARK_PLUGINS = [remarkGfm];
const REHYPE_PLUGINS = [
  [rehypeHighlight, { plainText: ["txt", "text", "plaintext"] }],
];

const InsidePreContext = createContext(false);

/**
 * Validates an external link URL: at most 2,048 characters, parses cleanly, uses `http:` or
 * `https:`, has a host, and carries no user name or password. Anything else returns undefined.
 */
export function safeExternalUrl(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim();
  if (!trimmed || [...trimmed].length > MAX_LINK_LEN) return undefined;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return undefined;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return undefined;
  }
  if (!parsed.hostname || parsed.username !== "" || parsed.password !== "") {
    return undefined;
  }
  return parsed.href;
}

/**
 * Splits markdown into top-level blocks at blank lines outside fenced code blocks, so while text
 * streams, finished blocks stay stable and only the last block re-renders.
 * Documents with reference-style link definitions stay intact so references still resolve.
 */
export function splitMarkdownBlocks(source: string): string[] {
  if (!source) return [];
  if (/^\s{0,3}\[[^\]]+\]:\s+\S/m.test(source)) {
    return [source];
  }

  const lines = source.split(/\r?\n/);
  const blocks: string[] = [];
  let current: string[] = [];
  let fenceChar: "`" | "~" | null = null;
  let fenceLen = 0;

  for (const line of lines) {
    if (fenceChar === null) {
      const open = /^\s{0,3}(`{3,}|~{3,})/.exec(line);
      if (open) {
        fenceChar = open[1][0] as "`" | "~";
        fenceLen = open[1].length;
        current.push(line);
        continue;
      }
      if (/^\s*$/.test(line)) {
        if (current.length > 0) {
          blocks.push(current.join("\n"));
          current = [];
        }
        continue;
      }
      current.push(line);
    } else {
      current.push(line);
      const close = new RegExp(`^\\s{0,3}${fenceChar}{${fenceLen},}\\s*$`);
      if (close.test(line)) {
        fenceChar = null;
        fenceLen = 0;
      }
    }
  }

  if (current.length > 0) {
    blocks.push(current.join("\n"));
  }
  return blocks;
}

interface HastNodeLike {
  type?: string;
  tagName?: string;
  value?: string;
  properties?: { className?: unknown };
  children?: HastNodeLike[];
}

function hastText(node: HastNodeLike | undefined): string {
  if (!node) return "";
  if (node.type === "text" && typeof node.value === "string") {
    return node.value;
  }
  if (!Array.isArray(node.children)) return "";
  return node.children.map(hastText).join("");
}

function codeMetaFromPre(node: HastNodeLike | undefined): {
  language?: string;
  rawCode: string;
} {
  const codeNode = node?.children?.find(
    (child) => child.type === "element" && child.tagName === "code",
  );
  const rawClass = codeNode?.properties?.className;
  const classList = Array.isArray(rawClass)
    ? rawClass.map(String)
    : typeof rawClass === "string"
      ? rawClass.split(/\s+/)
      : [];
  let language: string | undefined;
  for (const name of classList) {
    const match = /^(?:language|lang)-([a-zA-Z0-9_+#.-]+)$/.exec(name);
    if (match) {
      language = match[1];
      break;
    }
  }
  return {
    language,
    rawCode: hastText(codeNode ?? node).replace(/\n$/, ""),
  };
}

function CodeBlock({
  node,
  children,
  copyLabel,
  copiedLabel,
  copyCodeLabel,
  codeBlockLabel,
}: {
  node?: HastNodeLike;
  children?: ReactNode;
  copyLabel: string;
  copiedLabel: string;
  copyCodeLabel: string;
  codeBlockLabel: string;
}) {
  const [copied, setCopied] = useState(false);
  const scrollFocus = useScrollFocus<HTMLPreElement>();
  const { language, rawCode } = codeMetaFromPre(node);

  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), COPIED_RESET_MS);
    return () => clearTimeout(timer);
  }, [copied]);

  function handleCopy() {
    if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
      return;
    }
    void navigator.clipboard.writeText(rawCode).then(
      () => setCopied(true),
      () => {},
    );
  }

  return (
    <div
      data-slot="markdown-code"
      className="my-2 overflow-hidden rounded-lg border border-border bg-card first:mt-0 last:mb-0"
    >
      <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/60 px-3 py-1">
        <span className="truncate font-mono text-2xs text-muted-foreground">
          {language ?? codeBlockLabel}
        </span>
        <Button
          type="button"
          variant="ghost"
          size="xs"
          aria-label={copied ? copiedLabel : copyCodeLabel}
          onClick={handleCopy}
          className="h-6 px-2 text-2xs text-muted-foreground hover:text-foreground"
        >
          {copied ? (
            <>
              <Check className="size-3" />
              <span>{copiedLabel}</span>
            </>
          ) : (
            <>
              <Copy className="size-3" />
              <span>{copyLabel}</span>
            </>
          )}
        </Button>
      </div>
      <InsidePreContext.Provider value={true}>
        <pre
          ref={scrollFocus}
          className={cn(
            "overflow-x-auto p-3 font-mono text-xs leading-relaxed whitespace-pre text-foreground",
            SCROLL_FOCUS_CLASS,
          )}
        >
          {children}
        </pre>
      </InsidePreContext.Provider>
    </div>
  );
}

/** A table, scrolling sideways in its own box when it is wider than the message. */
function MarkdownTable({ children }: ComponentProps<"table"> & ExtraProps) {
  const scrollFocus = useScrollFocus<HTMLDivElement>();
  return (
    <div
      ref={scrollFocus}
      data-slot="markdown-table"
      className={cn(
        "my-2 w-full overflow-x-auto rounded-lg border border-border first:mt-0 last:mb-0",
        SCROLL_FOCUS_CLASS,
      )}
    >
      <table className="w-full border-collapse text-left text-xs">
        {children}
      </table>
    </div>
  );
}

function InlineOrBlockCode({
  className,
  children,
}: ComponentProps<"code"> & ExtraProps) {
  const insidePre = useContext(InsidePreContext);
  if (insidePre) {
    return (
      <code className={cn("font-mono text-xs", className)}>{children}</code>
    );
  }
  return (
    <code className="rounded-sm bg-muted px-1 py-0.5 font-mono text-xs text-foreground">
      {children}
    </code>
  );
}

const urlTransform: UrlTransform = (url, key, node) => {
  if (node.tagName === "a" && key === "href") {
    return safeExternalUrl(url) ?? "";
  }
  // `components.img` renders alt and src as plain text inside a <span>, never an <img> element.
  if (node.tagName === "img" && key === "src") {
    return url;
  }
  return "";
};

interface MarkdownBlockProps {
  content: string;
  components: Components;
  onRender?: (block: string) => void;
}

const MarkdownBlock = memo(function MarkdownBlock({
  content,
  components,
  onRender,
}: MarkdownBlockProps) {
  onRender?.(content);
  return (
    <Markdown
      remarkPlugins={REMARK_PLUGINS}
      rehypePlugins={REHYPE_PLUGINS as never}
      urlTransform={urlTransform}
      components={components}
    >
      {content}
    </Markdown>
  );
});

export interface MarkdownContentProps {
  text: string;
  /** Provided only when the client can open external links. When omitted, links stay plain text. */
  onOpenLink?: (url: string) => void;
  /** Optional render observer for tests verifying streaming blocks render only once. */
  onBlockRender?: (block: string) => void;
  className?: string;
}

export function MarkdownContent({
  text,
  onOpenLink,
  onBlockRender,
  className,
}: MarkdownContentProps) {
  const { t } = useI18n();
  const copyLabel = t("sessions.copy");
  const copiedLabel = t("sessions.copied");
  const copyCodeLabel = t("sessions.copyCode");
  const codeBlockLabel = t("sessions.codeBlock");

  const components = useMemo<Components>(
    () => ({
      a({ href, children }) {
        const safeHref = safeExternalUrl(href);
        if (!safeHref || !onOpenLink) {
          return <span>{children}</span>;
        }
        return (
          <a
            href={safeHref}
            rel="noopener noreferrer"
            onClick={(event) => {
              event.preventDefault();
              onOpenLink(safeHref);
            }}
            className="text-primary underline underline-offset-4 hover:text-primary/80 focus-visible:rounded-xs focus-visible:outline-none focus-visible:ring-[3px] focus-visible:ring-ring/50"
          >
            {children}
          </a>
        );
      },
      img({ alt, src }) {
        const altText = typeof alt === "string" ? alt.trim() : "";
        const srcText = typeof src === "string" ? src.trim() : "";
        const label =
          altText && srcText
            ? `${altText} (${srcText})`
            : altText || srcText || "";
        return (
          <span
            data-slot="markdown-image"
            className="text-xs text-muted-foreground"
          >
            {label}
          </span>
        );
      },
      pre({ node, children }) {
        return (
          <CodeBlock
            node={node as unknown as HastNodeLike | undefined}
            copyLabel={copyLabel}
            copiedLabel={copiedLabel}
            copyCodeLabel={copyCodeLabel}
            codeBlockLabel={codeBlockLabel}
          >
            {children}
          </CodeBlock>
        );
      },
      code: InlineOrBlockCode,
      table: MarkdownTable,
      thead({ children }) {
        return (
          <thead className="border-b border-border bg-muted/60">
            {children}
          </thead>
        );
      },
      tbody({ children }) {
        return <tbody>{children}</tbody>;
      },
      tr({ children }) {
        return (
          <tr className="border-b border-border last:border-b-0">{children}</tr>
        );
      },
      th({ children }) {
        return (
          <th className="px-3 py-2 font-semibold whitespace-nowrap text-foreground">
            {children}
          </th>
        );
      },
      td({ children }) {
        return (
          <td className="px-3 py-2 align-top text-foreground">{children}</td>
        );
      },
      p({ children }) {
        return (
          <p className="my-2 leading-relaxed first:mt-0 last:mb-0">
            {children}
          </p>
        );
      },
      ul({ children }) {
        return (
          <ul className="my-2 list-disc space-y-1 pl-5 first:mt-0 last:mb-0">
            {children}
          </ul>
        );
      },
      ol({ children }) {
        return (
          <ol className="my-2 list-decimal space-y-1 pl-5 first:mt-0 last:mb-0">
            {children}
          </ol>
        );
      },
      li({ children }) {
        return <li className="leading-relaxed">{children}</li>;
      },
      blockquote({ children }) {
        return (
          <blockquote className="my-2 border-l-2 border-border pl-3 text-muted-foreground first:mt-0 last:mb-0">
            {children}
          </blockquote>
        );
      },
      hr() {
        return <hr className="my-4 border-border" />;
      },
      // Shift markdown headings down by one level so agent answers never collide with the page <h1>.
      h1({ children }) {
        return (
          <h2 className="mt-4 mb-2 text-lg font-semibold first:mt-0">
            {children}
          </h2>
        );
      },
      h2({ children }) {
        return (
          <h3 className="mt-4 mb-1.5 text-sm font-semibold first:mt-0">
            {children}
          </h3>
        );
      },
      h3({ children }) {
        return (
          <h4 className="mt-3 mb-1 text-sm font-semibold first:mt-0">
            {children}
          </h4>
        );
      },
      h4({ children }) {
        return (
          <h5 className="mt-3 mb-1 text-sm font-medium first:mt-0">
            {children}
          </h5>
        );
      },
      h5({ children }) {
        return (
          <h6 className="mt-2 mb-1 text-xs font-semibold first:mt-0">
            {children}
          </h6>
        );
      },
      h6({ children }) {
        return (
          <h6 className="mt-2 mb-1 text-xs font-medium text-muted-foreground first:mt-0">
            {children}
          </h6>
        );
      },
      input({ type, checked }) {
        if (type !== "checkbox") return null;
        return (
          <input
            type="checkbox"
            checked={Boolean(checked)}
            disabled
            readOnly
            className="mr-1.5 align-middle"
          />
        );
      },
    }),
    [onOpenLink, copyLabel, copiedLabel, copyCodeLabel, codeBlockLabel],
  );

  const blocks = useMemo(() => splitMarkdownBlocks(text), [text]);

  return (
    <div
      data-slot="markdown"
      className={cn("min-w-0 break-words text-sm text-foreground", className)}
    >
      {blocks.map((block, index) => (
        <MarkdownBlock
          key={index}
          content={block}
          components={components}
          onRender={onBlockRender}
        />
      ))}
    </div>
  );
}
