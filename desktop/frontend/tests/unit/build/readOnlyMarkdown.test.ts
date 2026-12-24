import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { parseMarkdown, ReadOnlyMarkdown } from "@/features/relay/components/ReadOnlyMarkdown";
import MarkdownDescription from "@/features/relay/components/MarkdownDescription";
import { helpMarkdownComponents } from "@/features/relay/help/HelpMarkdown";
import { remarkErrorReference } from "@/features/relay/help/errorReference";

const examples = {
  gfm: [
    "# GFM reader",
    "~one~ and ~~two~~; https://example.invalid and demo@example.invalid.",
    "- [x] Done\n- [ ] Pending",
    "| Left | Right |\n| :--- | ---: |\n| `a\\|b` | **bold** |",
    "3. [Third](https://example.invalid \"Title\")\n4. ![Fourth](./image.png \"Image\")",
    "A footnote[^note].\n\n[^note]: Reference with *emphasis*.",
    "```ts\nconst value = '<b>text</b>';\n```",
  ].join("\n\n"),
  untrusted: '<script>alert(1)</script>\n\n[bad](javascript:alert%281%29)\n\n<img src="x" onerror="alert(1)">',
  inline: "Before <b>bold</b> and <!-- hidden --> after.\n\n[unsafe](JaVaScRiPt:noop) [safe](#anchor)",
  english: readFileSync(new URL("../../../../../docs/help/en/README.md", import.meta.url), "utf8"),
  russian: readFileSync(new URL("../../../../../docs/help/ru/README.md", import.meta.url), "utf8"),
  chinese: readFileSync(new URL("../../../../../docs/help/zh-CN/README.md", import.meta.url), "utf8"),
};

for (const [name, markdown] of Object.entries(examples)) {
  test(`read-only GFM preserves parsing and safe rendering: ${name}`, () => {
    expect(parseMarkdown(markdown)).toEqual(unified().use(remarkParse).use(remarkGfm).parse(markdown));
    const props = { children: markdown, components: helpMarkdownComponents };
    const original = createElement(ReactMarkdown, { ...props, skipHtml: true, remarkPlugins: [remarkGfm] });
    expect(renderToStaticMarkup(createElement(ReadOnlyMarkdown, props))).toBe(renderToStaticMarkup(original));
  });
}

test("the error reference keeps expandable groups, search matches and empty results", () => {
  const props = {
    children: "### Network\n\n| Code | What to do |\n| --- | --- |\n| E1 | Retry |\n| E2 | Wait |",
    components: helpMarkdownComponents,
  };
  for (const query of ["", "retry", "missing"]) {
    const search = { query, empty: "No results", results: (n: number) => `${n} found` };
    const original = createElement(ReactMarkdown, {
      ...props, skipHtml: true, remarkPlugins: [remarkGfm, [remarkErrorReference, search]],
    });
    const current = createElement(ReadOnlyMarkdown, { ...props, transform: remarkErrorReference(search) });
    expect(renderToStaticMarkup(current)).toBe(renderToStaticMarkup(original));
  }
});

test("descriptions never render HTML, remote images, active links or task controls", () => {
  const content = [
    examples.untrusted, "![remote](https://example.invalid/image.png)",
    "[link](https://example.invalid/guide) [bad](data:text/plain,test)",
    "- [x] **Done**\n- [ ] Pending",
  ].join("\n\n");
  const html = renderToStaticMarkup(createElement(MarkdownDescription, { content }));
  expect(html).not.toMatch(/<(?:script|img|a|input)\b|javascript:|data:text|onerror|image\.png/i);
  expect(html).toContain('data-relay-tooltip="https://example.invalid/guide"');
  expect(html).toContain("<strong>Done</strong>");
});
