import assert from "node:assert/strict";
import test from "node:test";
import { act, createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { I18nContext } from "../src/data/i18n";
import {
  MarkdownContent,
  safeExternalUrl,
  splitMarkdownBlocks,
} from "../src/sessions/lib/markdown";
import { fakeDom } from "./fake-dom";
import { i18nValue } from "./i18n";

const renderMarkdown = (
  text: string,
  options: { onOpenLink?: (url: string) => void; locale?: "en" | "tr" } = {},
) =>
  renderToStaticMarkup(
    createElement(
      I18nContext.Provider,
      { value: i18nValue(options.locale ?? "en") },
      createElement(MarkdownContent, {
        text,
        onOpenLink: options.onOpenLink,
      }),
    ),
  );

const openingTags = (html: string) => html.match(/<[a-zA-Z][^>]*>/g) ?? [];

test("hostile markdown inputs stay inert and never produce elements or attributes from raw HTML or unsafe schemes", () => {
  const open = () => {};

  const scriptHtml = renderMarkdown("<script>alert(1)</script>", {
    onOpenLink: open,
  });
  assert.ok(
    openingTags(scriptHtml).every((tag) => !/^<script\b/i.test(tag)),
    "no <script> element",
  );
  assert.match(scriptHtml, /&lt;script&gt;alert\(1\)&lt;\/script&gt;/);

  const imgOnerrorHtml = renderMarkdown(
    '<img src="https://evil.test/x.png" onerror="alert(1)">',
    { onOpenLink: open },
  );
  for (const tag of openingTags(imgOnerrorHtml)) {
    assert.doesNotMatch(tag, /^<img\b/i);
    assert.doesNotMatch(tag, /\sonerror=/i);
    assert.doesNotMatch(tag, /\ssrc=/i);
  }
  assert.match(imgOnerrorHtml, /&lt;img /);

  const jsLinkHtml = renderMarkdown("[click me](javascript:alert(1))", {
    onOpenLink: open,
  });
  for (const tag of openingTags(jsLinkHtml)) {
    assert.doesNotMatch(tag, /^<a\b/i);
    assert.doesNotMatch(tag, /\shref=/i);
  }
  assert.doesNotMatch(jsLinkHtml, /javascript:/i);
  assert.match(jsLinkHtml, /click me/);

  const dataLinkHtml = renderMarkdown(
    "[payload](data:text/html,<script>alert(1)</script>)",
    { onOpenLink: open },
  );
  for (const tag of openingTags(dataLinkHtml)) {
    assert.doesNotMatch(tag, /^<a\b/i);
    assert.doesNotMatch(tag, /\shref=/i);
    assert.doesNotMatch(tag, /^<script\b/i);
  }
  assert.match(dataLinkHtml, /payload/);

  const markdownImgHtml = renderMarkdown(
    "![Diagram](https://evil.test/tracker.png)",
    { onOpenLink: open },
  );
  for (const tag of openingTags(markdownImgHtml)) {
    assert.doesNotMatch(tag, /^<img\b/i);
    assert.doesNotMatch(tag, /\ssrc=/i);
  }
  assert.match(markdownImgHtml, /Diagram/);
  assert.match(markdownImgHtml, /https:\/\/evil\.test\/tracker\.png/);

  const listRawHtml = renderMarkdown(
    '- first <img src=x onerror=alert(1)>\n- <script>evil()</script>\n- <a href="https://evil.test" onclick="steal()">bad</a>',
    { onOpenLink: open },
  );
  for (const tag of openingTags(listRawHtml)) {
    assert.doesNotMatch(tag, /^<(img|script|a)\b/i);
    assert.doesNotMatch(tag, /\s(onerror|onclick|src|href)=/i);
  }
  assert.match(listRawHtml, /&lt;img src=x onerror=alert\(1\)&gt;/);
  assert.match(listRawHtml, /&lt;script&gt;evil\(\)&lt;\/script&gt;/);
});

test("https links render as links only when the client can open links, and reject credentials or other schemes", () => {
  const input =
    "Read [the docs](https://example.com/guide) or [creds](https://user:pass@example.com) or [mail](mailto:a@b.com).";

  const withoutOpener = renderMarkdown(input);
  assert.doesNotMatch(withoutOpener, /<a\b/i);
  assert.doesNotMatch(withoutOpener, /href=/i);
  assert.match(withoutOpener, /the docs/);

  const withOpener = renderMarkdown(input, { onOpenLink: () => {} });
  const anchors = withOpener.match(/<a\b[^>]*>/g) ?? [];
  assert.equal(anchors.length, 1);
  assert.match(anchors[0], /href="https:\/\/example\.com\/guide"/);
  assert.doesNotMatch(withOpener, /user:pass@example\.com"[^>]*>/);
  assert.doesNotMatch(withOpener, /mailto:/);

  assert.equal(
    safeExternalUrl("https://example.com/a"),
    "https://example.com/a",
  );
  assert.equal(safeExternalUrl("http://example.com"), "http://example.com/");
  assert.equal(safeExternalUrl("https://u:p@example.com"), undefined);
  assert.equal(safeExternalUrl("javascript:alert(1)"), undefined);
  assert.equal(safeExternalUrl("file:///etc/passwd"), undefined);
  assert.equal(
    safeExternalUrl(`https://example.com/${"a".repeat(2040)}`),
    undefined,
  );
});

test("code blocks show language label, Copy button, highlighting, no wrapping; tables scroll in their own box", () => {
  const md = [
    "```ts",
    "const answer = 42;",
    "```",
    "",
    "| Name | Value |",
    "| --- | --- |",
    "| One | 1 |",
  ].join("\n");

  const html = renderMarkdown(md);
  assert.match(html, /data-slot="markdown-code"/);
  assert.match(html, />ts</);
  assert.match(html, />Copy</);
  assert.match(html, /class="[^"]*hljs/);
  assert.match(html, /<pre class="[^"]*overflow-x-auto[^"]*whitespace-pre/);
  assert.match(
    html,
    /data-slot="markdown-table"[^>]*overflow-x-auto[^>]*><table/,
  );
});

test("streaming text splits into blocks and re-renders only the last block", async () => {
  const blocksWithFence = splitMarkdownBlocks(
    "First paragraph.\n\n```js\nconst a = 1;\n\nconst b = 2;\n```\n\nLast paragraph.",
  );
  assert.equal(blocksWithFence.length, 3);
  assert.match(blocksWithFence[1], /const a = 1;\n\nconst b = 2;/);

  const dom = fakeDom();
  dom.install();
  try {
    const { createRoot } = await import("react-dom/client");
    const root = createRoot(dom.container as unknown as Element);
    const rendered: string[] = [];
    const onBlockRender = (block: string) => {
      rendered.push(block);
    };
    const onOpenLink = () => {};
    const i18n = i18nValue("en");

    const draw = (text: string) =>
      createElement(
        I18nContext.Provider,
        { value: i18n },
        createElement(MarkdownContent, {
          text,
          onOpenLink,
          onBlockRender,
        }),
      );

    await act(async () => {
      root.render(draw("First paragraph.\n\nSecond"));
    });
    assert.deepEqual(rendered, ["First paragraph.", "Second"]);

    rendered.length = 0;
    await act(async () => {
      root.render(draw("First paragraph.\n\nSecond paragraph streaming"));
    });
    assert.deepEqual(rendered, ["Second paragraph streaming"]);

    rendered.length = 0;
    await act(async () => {
      root.render(
        draw("First paragraph.\n\nSecond paragraph streaming\n\nThird"),
      );
    });
    assert.deepEqual(rendered, ["Third"]);

    await act(async () => root.unmount());
  } finally {
    dom.uninstall();
  }
});
