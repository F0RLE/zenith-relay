import type { Components } from "react-markdown";
import { ReadOnlyMarkdown } from "./ReadOnlyMarkdown";

const allowedElements = new Set([
  "a", "blockquote", "br", "code", "del", "em", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "img",
  "li", "ol", "p", "pre", "strong", "table", "tbody", "td", "th", "thead", "tr", "ul",
]);
const components: Components = {
  a: ({ href, children }) => <span className="markdown-safe-link" data-relay-tooltip={href}>{children}</span>,
  img: () => null,
};

export default function MarkdownDescription({ content }: { content: string }) {
  return <div className="markdown-description"><ReadOnlyMarkdown allowedElements={allowedElements} components={components}>{content}</ReadOnlyMarkdown></div>;
}
