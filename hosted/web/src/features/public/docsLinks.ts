export const textDocsGroups = [
  { label: "docs.group.start", topics: ["quick", "keys", "sdk"] },
  { label: "docs.group.reference", topics: [
    { label: "docs.group.models", sections: ["models"] },
    { label: "docs.group.responses", sections: ["responses", "streaming", "websocket", "responsesCount"] },
    "chatCompletions",
    { label: "docs.group.messages", sections: ["messages", "messagesSse", "messagesCount", "messagesCache", "messagesThreads"] },
    { label: "docs.group.gemini", sections: ["gemini", "geminiSse", "geminiInteractions", "geminiCount", "geminiCache"] },
    "status",
  ] },
  { label: "docs.group.behavior", topics: ["limits", "billing", "errors", "retries"] },
] as const;

export const imageDocsGroups = [
  { label: "docs.group.reference", topics: ["imageModels", "imageGeneration", "imageEdits"] },
  { label: "docs.group.imageModels", topics: ["gptImage", "nanoBanana", "grokImagine"] },
] as const;
export const docsGroups = [...textDocsGroups, ...imageDocsGroups] as const;

type Topic = (typeof docsGroups)[number]["topics"][number];
type DocsBranch = Exclude<Topic, string>;
export type ImageDocsSection = (typeof imageDocsGroups)[number]["topics"][number];
export type DocsSection = Extract<Topic, string> | DocsBranch["sections"][number];
const imageSections = new Set<DocsSection>(imageDocsGroups.flatMap(({ topics }) => topics));
const docsSections = new Map<string, DocsSection>();
const docsBranches = new Map<DocsSection, DocsBranch>();

function sectionSlug(section: DocsSection) {
  return section.replace(/[A-Z]/g, letter => `-${letter.toLowerCase()}`);
}

for (const { topics } of docsGroups) {
  for (const topic of topics) {
    if (typeof topic === "string") docsSections.set(sectionSlug(topic), topic);
    else for (const section of topic.sections) {
      docsSections.set(sectionSlug(section), section);
      docsBranches.set(section, topic);
    }
  }
}

export function docsBranch(section: DocsSection) {
  return docsBranches.get(section);
}

export function isImageDocs(section: DocsSection): section is ImageDocsSection {
  return imageSections.has(section);
}

export function docsHref(section: DocsSection = "quick", fragment?: string) {
  const path = section === "quick" ? "/docs" : `/docs?section=${sectionSlug(section)}`;
  return fragment ? `${path}#${encodeURIComponent(fragment)}` : path;
}

export function docsSectionAt(search: string): DocsSection {
  return docsSections.get(new URLSearchParams(search).get("section") ?? "") ?? "quick";
}
