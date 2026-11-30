import type { MouseEvent } from "react";
import { useLocale } from "../../i18n/LocaleProvider";
import type { MessageKey, MessageParams } from "../../i18n/types";
import { docsHref, type DocsSection } from "./docsLinks";
import { docsTerms, isDocsTerm, type DocsTerm } from "./docsReferences";

export type DocsNavigate = (event: MouseEvent<HTMLAnchorElement>, section: DocsSection, fragment?: string) => void;

export function DocsText({ message, values, defines, navigate }: {
  message: MessageKey; values?: MessageParams; defines?: readonly DocsTerm[] | undefined; navigate: DocsNavigate;
}) {
  const { t } = useLocale();
  return t(message).split(/(\{\w+\}|`[^`]+`)/g).map((part, index) => {
    if (part.startsWith("`") && part.endsWith("`") && part.length > 2)
      return <code key={index}>{part.slice(1, -1)}</code>;
    if (!part.startsWith("{") || !part.endsWith("}")) return part;
    const term = part.slice(1, -1);
    if (values && Object.hasOwn(values, term)) return values[term];
    if (!isDocsTerm(term)) return part;
    const [label, section, fragment] = docsTerms[term];
    if (defines?.includes(term))
      return <code key={index} id={fragment} className="docs-anchor docs-value" tabIndex={-1}>{label}</code>;
    return <a key={index} id={`${message}-${index}`} className="docs-term"
      href={docsHref(section, fragment)} onClick={event => navigate(event, section, fragment)}>
      <code>{label}</code>
    </a>;
  });
}
