import type { Translator } from "@/i18n/types";
import { errors } from "./docsContent";
import { docsGroups, isImageDocs, type DocsSection } from "./docsLinks";
import { docsTerms } from "./docsReferences";
import { nativeReferences, sectionEndpoint } from "./nativeDocs";

type Match = { section: DocsSection; title: string; context: string; fragment?: string };

export function searchDocs(query: string, t: Translator): Match[] {
  const words = query.trim().toLowerCase().split(/\s+/);
  const matches = (value: string) => {
    const candidate = value.toLowerCase();
    return words.every(word => candidate.includes(word));
  };
  const results: Match[] = [];
  for (const { topics } of docsGroups) for (const topic of topics) {
    for (const section of typeof topic === "string" ? [topic] : topic.sections) {
      const title = t(`docs.title.${section}`);
      const family = typeof topic !== "string" ? t(topic.label) : t(isImageDocs(section) ? "docs.mode.images" : "docs.mode.text");
      const operation = sectionEndpoint(section);
      const endpoint = operation ? `${operation.method} ${operation.path}` : "";
      const aliases = nativeReferences[section]?.alternatePaths ?? [];
      if (matches(`${title} ${family} ${endpoint} ${aliases.join(" ")}`)) {
        const context = matches(`${title} ${family}`) ? family
          : aliases.find(matches) ?? (endpoint || family);
        results.push({ section, title, context });
      }
    }
  }
  for (const [status, code] of errors) {
    if (matches(`${status} ${code}`)) results.push({ section: "errors", title: code, fragment: code, context: String(status) });
  }
  for (const [title, section, fragment] of Object.values(docsTerms)) {
    if (!fragment || section === "errors" || !matches(title)) continue;
    results.push({ section, title, fragment, context: t(`docs.title.${section}`) });
  }
  return results;
}
