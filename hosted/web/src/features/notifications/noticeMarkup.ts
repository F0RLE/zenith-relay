import { customerPages } from "../app/routes";

export const noticeDestinations = customerPages.map(({ id, name }) => ({ href: `/app/${id}`, name }));
const destinations = new Set(noticeDestinations.map(({ href }) => href));

type Span = { start: number; end: number; text: string };
type NoticeMark = Span & ({ kind: "bold" } | { kind: "link"; href: string });

// Inline emphasis and one approved cabinet link; everything else is text.
const syntax = /(?<!!)\[([^[\]\r\n]+)\]\(([^()\r\n]*)\)|(?<!\*)\*\*([^*\r\n]+)\*\*(?!\*)/gu;

export function noticeMarks(message: string): NoticeMark[] {
  const marks: NoticeMark[] = [];
  let linked = false;
  for (const match of message.matchAll(syntax)) {
    const [source, label, href, bold] = match;
    const start = match.index;
    const end = start + source.length;
    if (bold?.trim()) marks.push({ kind: "bold", start, end, text: bold });
    else if (!linked && label?.trim() && href && destinations.has(href)) {
      marks.push({ kind: "link", start, end, text: label, href });
      linked = true;
    }
  }
  return marks;
}
