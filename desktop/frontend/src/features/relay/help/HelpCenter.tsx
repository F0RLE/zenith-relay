import { ListChecks, RotateCcw } from "@shared/ui/Icons";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { localeDefinition } from "@/i18n/registry";
import { ReadOnlyMarkdown } from "../components/ReadOnlyMarkdown";
import { Button, Dialog } from "../components/Ui";
import { HelpContents } from "./HelpContents";
import { HelpErrorReference } from "./HelpErrorReference";
import { HelpHeadingAction, helpMarkdownComponents } from "./HelpMarkdown";

type HelpTopic = "sign-in" | "pool-rotation";
function helpLanguage(language: string): string {
  return localeDefinition(language).helpLocale;
}
const guidePreviews = new Map<string, string>();

export function HelpCenter({ onSetup }: { onSetup?: () => void }) {
  const { t, i18n } = useTranslation();
  const language = helpLanguage(i18n.language);
  const setup = onSetup ? {
    title: t("firstSetup.title", { lng: language }),
    action: <Button icon={<ListChecks aria-hidden />} onClick={onSetup}>{t("firstSetup.open")}</Button>,
  } : null;

  return <section className="relay-page help-page">
    <h1 className="sr-only">{t("common.help")}</h1>
    <HelpHeadingAction value={setup}>
      <HelpGuide key={language} language={language} />
    </HelpHeadingAction>
  </section>;
}

export function HelpTopicDialog({ topic, onClose }: { topic: HelpTopic; onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const language = helpLanguage(i18n.language);
  return <Dialog
    title={t(topic === "sign-in" ? "accounts.signInHelp" : "pool.routingSettingsHelp")}
    onClose={onClose}
    layer="top"
    className="help-topic-dialog"
    footer={<Button variant="primary" onClick={onClose}>{t("common.close")}</Button>}
  >
    <HelpGuide key={`${language}:${topic}`} language={language} topic={topic} />
  </Dialog>;
}

function HelpGuide({ language, topic }: { language: string; topic?: HelpTopic }) {
  const { t } = useTranslation();
  const cacheKey = `${language}:${topic ?? "guide"}`;
  const [markdown, setMarkdown] = useState<string | null>(() => guidePreviews.get(cacheKey) ?? null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    const abort = new AbortController();
    setFailed(false);
    const url = new URL(`../../../../../../docs/help/${language}/README.md`, import.meta.url);
    void fetch(url, { signal: abort.signal }).then(async (response) => {
      if (!response.ok) throw new Error("Help asset unavailable");
      const text = await response.text();
      if (!text.includes("<!-- relay:error-reference -->")) throw new Error("Invalid Help asset");
      const content = topic
        ? text.split(`<!-- relay:topic:${topic} -->`)[1]?.split(`<!-- relay:topic-end:${topic} -->`)[0]?.trim()
        : text;
      if (!content || (topic && !text.includes(`<!-- relay:topic-end:${topic} -->`))) throw new Error("Help topic unavailable");
      if (!abort.signal.aborted) { guidePreviews.set(cacheKey, content); setMarkdown(content); }
    }).catch(() => { if (!abort.signal.aborted) setFailed(true); });
    return () => abort.abort();
  }, [language, topic, attempt, cacheKey]);
  if (failed) return <FailureNotice message={t("helpCenter.loadFailed")}>
    <Button icon={<RotateCcw aria-hidden />} onClick={() => setAttempt((attempt) => attempt + 1)}>{t("helpCenter.retry")}</Button>
  </FailureNotice>;
  if (markdown === null) return null;
  if (topic) return <article className="help-document">
    <ReadOnlyMarkdown components={helpMarkdownComponents}>{markdown}</ReadOnlyMarkdown>
  </article>;
  return <HelpDocument markdown={markdown} language={language} />;
}

function HelpDocument({ markdown, language }: { markdown: string; language: string }) {
  const documentRef = useRef<HTMLElement>(null);
  const [guide, reference] = markdown.split("<!-- relay:error-reference -->");
  return <div className="help-layout">
    <article ref={documentRef} className="help-document">
      <ReadOnlyMarkdown components={helpMarkdownComponents}>{guide ?? ""}</ReadOnlyMarkdown>
      {reference ? <HelpErrorReference markdown={reference} /> : null}
    </article>
    <HelpContents documentRef={documentRef} language={language} />
  </div>;
}
