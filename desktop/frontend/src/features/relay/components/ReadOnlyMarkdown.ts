import type { Element, Root } from "hast";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmFromMarkdown } from "mdast-util-gfm";
import { toHast } from "mdast-util-to-hast";
import { gfm } from "micromark-extension-gfm";
import type { ReactNode } from "react";
import { jsx } from "react/jsx-runtime";
import { defaultUrlTransform, type Components } from "react-markdown";

// Help and previews only need the GFM reader, not a plugin runner or writer.
export function parseMarkdown(text: string) {
  return fromMarkdown(text, { extensions: [gfm()], mdastExtensions: [gfmFromMarkdown()] });
}

// Only properties produced by our GFM reader and Help transform. No raw HTML,
// arbitrary styles, SVG, MDX or event attributes reach a React element.
const attributes = new Map(Object.entries({
  ariaDescribedBy: "aria-describedby", ariaLabel: "aria-label", dataFootnotes: "data-footnotes",
  dataFootnoteRef: "data-footnote-ref", dataFootnoteBackref: "data-footnote-backref",
}));
const plain = new Set(["id", "className", "title", "alt", "type", "checked", "disabled", "start", "open", "role"]);

function renderChildren(parent: Root | Element, components: Components, allowed?: ReadonlySet<string>): ReactNode {
  const table = parent.type === "element" && /^(table|thead|tbody|tr)$/.test(parent.tagName);
  const children: ReactNode[] = [];
  for (const node of parent.children) {
    if (node.type === "text") {
      if (!table || node.value.trim()) children.push(node.value);
      continue;
    }
    if (node.type !== "element" || (allowed && !allowed.has(node.tagName))) continue;
    const tag = node.tagName as keyof Components;
    const component = components[tag];
    const props: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(node.properties)) {
      if (value == null) continue;
      if (key === "href" || key === "src") {
        props[key] = node.properties[key] = defaultUrlTransform(String(value));
      } else if (key === "align") {
        props["style"] = { textAlign: value };
      } else {
        const name = attributes.get(key) ?? (plain.has(key) ? key : undefined);
        if (name) props[name] = Array.isArray(value) ? value.join(" ") : value;
      }
    }
    if (component) props["node"] = node;
    props["children"] = renderChildren(node, components, allowed);
    children.push(jsx(component ?? tag, props, children.length));
  }
  return children.length > 1 ? children : children[0];
}

export function ReadOnlyMarkdown({ children, components, allowedElements, transform }: {
  children: string;
  components: Components;
  allowedElements?: ReadonlySet<string>;
  transform?: (tree: ReturnType<typeof parseMarkdown>) => void;
}) {
  const markdown = parseMarkdown(children);
  transform?.(markdown);
  // Keep block separators around stripped HTML (including Help topic markers).
  const tree = toHast(markdown, { handlers: { html: () => ({ type: "comment", value: "" }) } });
  return tree.type === "root" ? renderChildren(tree, components, allowedElements) : null;
}
