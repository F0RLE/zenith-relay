import { useEffect, useState } from "react";
import { readControlOnce } from "@/api/control";
import { fetchPolicyDocument, policyDocumentKinds, type ClosedSite, type PolicyDocument } from "@/api/public/publicConfig";
import { ArrowRight, ArrowUpRight, ChevronDown, ChevronLeft, FileText } from "@/components/Icons";
import { WorkspacePending } from "@/components/WorkspacePending";
import { useLocale } from "@/i18n/LocaleProvider";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { docsHref } from "./docsLinks";

const questions = [
  ["keys", "docs.note.createKeyText"],
  ["models", "docs.error.modelUnavailable"],
  ["billing", "docs.note.chargeText"],
  ["errors", "docs.error.capacity"],
] as const;

function CommonQuestions() {
  const { t } = useLocale();
  return <section className="legal-questions">
    <h2>{t("public.help.questions")}</h2>
    {questions.map(([section, answer]) => <details key={section}>
      <summary>{t(`public.help.${section}`)}<ChevronDown /></summary>
      <p>{t(answer)}</p>
      <a className="legal-link" href={docsHref(section)}>{t(`docs.title.${section}`)}<ArrowRight /></a>
    </details>)}
  </section>;
}

function DocumentReader({ kind, original }: { kind: PolicyDocument; original?: string | undefined }) {
  const { t } = useLocale();
  const [text, setText] = useState<string | null>();
  const [attempt, retry] = useState(0);
  useEffect(() => readControlOnce(signal => fetchPolicyDocument(kind, signal), setText, () => setText(null)), [kind, attempt]);
  return <article className="legal-document">
    <a className="legal-link" href="/legal"><ChevronLeft />{t("public.legal")}</a>
    <h1>{t(`public.policy.${kind}`)}</h1>
    {text === undefined ? <WorkspacePending /> : text === null ? <FailureNotice message={t("public.documentError")}>
      <button type="button" className="key-button key-secondary" onClick={() => {
        setText(undefined);
        retry(n => n + 1);
      }}>{t("common.retry")}</button>
    </FailureNotice> : <div className="legal-text" dir="auto">{text}</div>}
    {original && <a className="legal-link" href={original} rel="noreferrer">{t("public.original")}<ArrowUpRight /></a>}
  </article>;
}

export function LegalPage({ site, selected }: { site: ClosedSite; selected: PolicyDocument | undefined }) {
  const { t } = useLocale();
  const support = site.policyLinks?.support;
  const documents = policyDocumentKinds.flatMap(kind => {
    const local = site.policyDocuments?.includes(kind);
    const href = local ? `/legal?document=${kind}` : site.policyLinks?.[kind];
    return href ? [{ kind, href, local }] : [];
  });
  const links = documents.length > 0 && <nav className="legal-documents" aria-label={t("public.documents")}>
    {selected && <h2>{t("public.documents")}</h2>}
    {documents.map(({ kind, href, local }) => <a key={kind} href={href} rel={local ? undefined : "noreferrer"}
      aria-current={kind === selected ? "page" : undefined}>
      <FileText />{t(`public.policy.${kind}`)}{kind !== selected && (local ? <ArrowRight /> : <ArrowUpRight />)}
    </a>)}
  </nav>;

  return <main id="main-content" className="public-legal" tabIndex={-1}>
    {selected ? <DocumentReader key={selected} kind={selected} original={site.policyLinks?.[selected]} /> : <div>
      <h1>{t("public.legal")}</h1>
      {links}
    </div>}
    <aside>
      {selected && links}
      <section>
        <h2>{t(support ? "public.help.support" : "public.help.trouble")}</h2>
        <p>{t(support ? "public.help.include" : "public.help.interrupted")}</p>
        {support && <a className="key-button key-primary" href={support} rel="noreferrer">
          {t("public.policy.support")}<ArrowUpRight />
        </a>}
        <a className="legal-link" href={docsHref("status")}>{t("docs.title.status")}<ArrowRight /></a>
        {site.modelStatus && <a className="legal-link" href="/status">{t("modelStatus.title")}<ArrowRight /></a>}
        {!support && !documents.length && <p className="legal-unpublished">{t("public.noPolicies")}</p>}
      </section>
    </aside>
    {!selected && <CommonQuestions />}
  </main>;
}
