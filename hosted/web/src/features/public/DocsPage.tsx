import { useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import inferenceOpenApi from "../../../../server/inference.openapi.yaml?url&no-inline";
import { CopyButton, CopyValueButton } from "@/components/CopyButton";
import { ArrowRight, ChevronDown, ChevronLeft, ChevronRight, Download, Search, X } from "@/components/Icons";
import { observeOutsideInteraction } from "@/components/observeOutsideInteraction";
import { useLocale } from "@/i18n/LocaleProvider";
import type { MessageKey } from "@/i18n/types";
import { isPlainNavigationClick, observeLocationTraversal } from "../app/browserNavigation";
import { customerKeysPath } from "../app/routes";
import { exampleLanguageLabels, idempotentExample, sdkInstall, sdkRequestExample, streamingExample, terminalExample } from "../connection/examples";
import {
  docOperations, duplicateExample, endpoints, errors, exampleResponses, guideNotes, modelFields, relatedSections, responseFields,
  responseHeaders, responseResultFields, socketExample, socketFields, socketReply,
  statusExample, statusFields, streamFailure, type ExampleOutput, type Field,
} from "./docsContent";
import { docsBranch, docsHref, docsSectionAt, imageDocsGroups, isImageDocs, textDocsGroups, type DocsSection } from "./docsLinks";
import { docsTerms } from "./docsReferences";
import { searchDocs } from "./docsSearch";
import { DocsText, type DocsNavigate } from "./DocsText";
import {
  imageCatalogFields, imageCatalogParams, imageEditParams, imageExample, imageHeaders, imageModels, imageParams, imageResult,
} from "./imageDocs";
import { nativeReferences, sectionEndpoint } from "./nativeDocs";
import "./docs.css";

const languages = ["curl", "powershell", "python", "node"] as const;
type Language = (typeof languages)[number];
type ExampleOperation = keyof typeof exampleResponses;
const modes = [
  { target: "quick", label: "docs.mode.text" }, { target: "imageModels", label: "docs.mode.images" },
] as const;
const steps = ["models", "responses"] as const;
const sdkLanguages = languages.slice(2);
const sseLanguages = [languages[0], ...sdkLanguages];
const nativeLanguages = [languages[0], languages[2]];

const outputToken = /^event:[^\r\n]*|^data:|("(?:\\.|[^"\\])*")([ \t]*:)?|\b(?:true|false|null)\b|-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/gm;

function exampleBody(body: string) {
  const parts: ReactNode[] = [];
  let offset = 0;
  for (const { 0: token, 1: quoted, 2: colon, index } of body.matchAll(outputToken)) {
    const syntax = colon || token.startsWith("event:") || token === "data:" ? "label" : quoted ? "string" : "literal";
    parts.push(body.slice(offset, index), <span key={index} data-syntax={syntax}>{quoted ?? token}</span>, colon);
    offset = index + token.length;
  }
  parts.push(body.slice(offset));
  return parts;
}

function ExampleRail({ label, children }: { label: MessageKey; children: ReactNode }) {
  const { t } = useLocale();
  const rail = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const panel = rail.current;
    if (!panel) return;
    const measure = () => {
      const style = getComputedStyle(panel);
      const clearance = parseFloat(style.insetBlockStart) + parseFloat(style.getPropertyValue("--space-4"));
      const fits = panel.getBoundingClientRect().height + clearance <= document.documentElement.clientHeight;
      panel.toggleAttribute("data-pinned", fits);
    };
    // Long samples follow the document scroll rather than taking it over.
    const observer = new ResizeObserver(measure);
    observer.observe(panel);
    window.addEventListener("resize", measure);
    measure();
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, []);
  return <section ref={rail} className="docs-example" id="request-example" tabIndex={0} aria-label={t(label)}>
    {children}
  </section>;
}

function Output({ output, label = "docs.exampleResponse" }: { output: ExampleOutput; label?: MessageKey }) {
  const { t } = useLocale();
  const status = output.status ?? "200 OK";
  return <div className="docs-sample">
    <div className="docs-response-heading">
      <span>{t(label)}</span>
      <code className="docs-response-status" data-error={/^[45]/.test(status) || undefined}>{status}</code>
    </div>
    {output.headers && <pre dir="ltr" className="docs-http-headers"><code>{output.headers}</code></pre>}
    <pre dir="ltr" className="docs-response"><code>{exampleBody(output.body)}</code></pre>
  </div>;
}

function ExamplePanel({ code, response, label = "docs.exampleResponse", controls, children }: {
  code: string; response: ExampleOutput; label?: MessageKey | undefined; controls: ReactNode; children?: ReactNode;
}) {
  const { t } = useLocale();
  return <ExampleRail label="docs.example">
    <div className="docs-sample">
      <div className="docs-example-toolbar">
        {controls}
        <CopyButton key={code} text={code} label={t("docs.copyRequest")} compact />
      </div>
      <pre dir="ltr" className="docs-request"><code>{code}</code></pre>
    </div>
    <Output output={response} label={label} />
    {children}
  </ExampleRail>;
}

function ExampleLanguages({ options = languages, selected, onSelect }: {
  options?: readonly Language[]; selected: Language; onSelect: (language: Language) => void;
}) {
  const { t } = useLocale();
  return <div className="docs-languages" role="group" aria-label={t("landing.connectionFormats")}>
    {options.map(id => <button key={id} type="button"
      aria-pressed={id === selected} onClick={() => onSelect(id)}>{t(exampleLanguageLabels[id])}</button>)}
  </div>;
}

function Example({ base, operation, sdkOnly, language, setLanguage }: {
  base: string; operation: ExampleOperation; sdkOnly: boolean; language: Language; setLanguage: (language: Language) => void;
}) {
  const options = sdkOnly ? sdkLanguages : operation === "streaming" || operation === "status" ? sseLanguages : languages;
  const selected = options.find(option => option === language) ?? options[0]!;
  const sdk = selected === "node" || selected === "python" ? selected : undefined;
  const part = operation === "responses" ? "text" : operation;
  const code = part === "status" ? statusExample(base, sdk)
    : sdk ? sdkRequestExample(base, part, sdk, "env", { includeRequestId: true })
    : part === "streaming" ? streamingExample(base)
    : terminalExample(base, part, selected === "powershell" ? "PowerShell" : "Bash", { includeHeaders: true });
  return <ExamplePanel code={code} response={exampleResponses[operation]} controls={
    <ExampleLanguages options={options} selected={selected} onSelect={setLanguage} />
  } />;
}

function Fields({ title, fields, navigate }: { title: MessageKey; fields: readonly Field[]; navigate: DocsNavigate }) {
  const { t } = useLocale();
  return <section className="docs-fields">
    <h2>{t(title)}</h2>
    <dl className="docs-params">{fields.map(([name, description, term, defines]) => {
      const id = term && docsTerms[term][2];
      return <div key={name} id={id} tabIndex={id ? -1 : undefined} className={id ? "docs-anchor docs-anchor-row" : undefined}>
        <dt><code>{name}</code></dt>
        <dd><DocsText message={description} defines={defines} navigate={navigate} /></dd>
      </div>;
    })}</dl>
  </section>;
}

function Notes({ section, navigate }: { section: DocsSection; navigate: DocsNavigate }) {
  const { t } = useLocale();
  return <div className="docs-notes">{guideNotes[section]?.map(([title, body, code]) =>
    <section key={title}>
      <h2>{t(title)}</h2>
      <p><DocsText message={body} navigate={navigate} /></p>
      {code && <pre dir="ltr"><code>{code}</code></pre>}
    </section>)}</div>;
}

function docsLocation() {
  return { section: docsSectionAt(location.search), fragment: location.hash.slice(1) };
}

type DocsPosition = { top: number; linkId: string };
type DocsVisit = ReturnType<typeof docsLocation> & {
  source: "initial" | "link" | "history";
  position?: DocsPosition | undefined;
};

function sectionNavigation(visit: DocsVisit, expanded = new Set<DocsSection>()) {
  const { section } = visit;
  const group = docsBranch(section)?.sections[0];
  // Keep optional Responses transports folded on first entry to the HTTP operation.
  return { visit, expanded: group && section !== "responses" && !expanded.has(group)
    ? new Set([...expanded, group]) : expanded };
}

export function DocsPage({ base, name, showKeyLink }: { base: string; name: string; showKeyLink: boolean }) {
  const { t } = useLocale();
  const [{ visit, expanded }, setNavigation] = useState(() => sectionNavigation({ ...docsLocation(), source: "initial" }));
  const { section } = visit;
  const images = isImageDocs(section);
  const [navOpen, setNavOpen] = useState(false);
  const [query, setQuery] = useState("");
  const results = query.trim() ? searchDocs(query, t) : null;
  const search = useRef<HTMLInputElement>(null);
  const [step, setStep] = useState<(typeof steps)[number]>("models");
  const [language, setLanguage] = useState<Language>("curl");
  const heading = useRef<HTMLHeadingElement>(null);
  const sidebar = useRef<HTMLElement>(null);
  const navToggle = useRef<HTMLButtonElement>(null);
  const navBody = useRef<HTMLDivElement>(null);
  const lastSection = useRef(section);
  useEffect(() => observeLocationTraversal(() => {
    const target = docsLocation();
    const position = history.state?.docsPosition as DocsPosition | undefined;
    setNavOpen(false);
    setQuery("");
    setNavigation(current => target.section === current.visit.section && target.fragment === current.visit.fragment ? current
      : sectionNavigation({ ...target, source: "history", position }, current.expanded));
  }), []);
  useLayoutEffect(() => {
    const sameSection = lastSection.current === visit.section;
    lastSection.current = visit.section;
    const anchor = visit.fragment ? document.getElementById(visit.fragment) : null;
    if (anchor?.classList.contains("docs-anchor")) {
      const behavior = sameSection && visit.source === "link" && !matchMedia("(prefers-reduced-motion: reduce)").matches
        ? "smooth" : "instant";
      anchor.focus({ preventScroll: true });
      // Inline values keep the field name and its explanation in view.
      (anchor.closest(".docs-anchor-row") ?? anchor).scrollIntoView({ block: "start", inline: "nearest", behavior });
      anchor.setAttribute("data-docs-highlight", "");
      const clear = () => anchor.removeAttribute("data-docs-highlight");
      const timer = window.setTimeout(clear, 2400);
      return () => { window.clearTimeout(timer); clear(); };
    }
    if (visit.source === "initial") return;
    if (visit.position) {
      const { linkId, top } = visit.position;
      document.getElementById(linkId)?.focus({ preventScroll: true });
      window.scrollTo({ top, behavior: "instant" });
      // A pending smooth scroll can still commit a frame during history traversal.
      const frame = requestAnimationFrame(() => {
        if (window.scrollY !== top) window.scrollTo({ top, behavior: "instant" });
      });
      return () => cancelAnimationFrame(frame);
    } else if (!sameSection || visit.source === "link") {
      if (anchor) anchor.scrollIntoView({ block: "start", behavior: "instant" });
      else window.scrollTo({ top: 0, behavior: "instant" });
      (anchor ?? heading.current)?.focus({ preventScroll: true });
    }
  }, [visit]);
  useLayoutEffect(() => {
    const contents = navBody.current;
    const active = contents?.querySelector("[aria-current='page'], [data-current][aria-expanded='false']");
    if (!contents || !active?.getClientRects().length) return;
    const panel = contents.getBoundingClientRect();
    const item = active.getBoundingClientRect();
    if (item.top < panel.top) contents.scrollTop += item.top - panel.top;
    else if (item.bottom > panel.bottom) contents.scrollTop += item.bottom - panel.bottom;
  }, [navOpen, section, !!results]);
  useEffect(() => {
    if (!navOpen) return;
    return observeOutsideInteraction(() => setNavOpen(false), [sidebar]);
  }, [navOpen]);

  function navigate(event: MouseEvent<HTMLAnchorElement>, target: DocsSection, fragment = "") {
    if (!isPlainNavigationClick(event)) return;
    event.preventDefault();
    setNavOpen(false);
    setQuery("");
    const href = docsHref(target, fragment);
    if (href !== `${location.pathname}${location.search}${location.hash}`) {
      const docsPosition: DocsPosition = { top: window.scrollY, linkId: event.currentTarget.id };
      history.replaceState({ ...history.state, docsPosition }, "");
      history.pushState(null, "", href);
    }
    setNavigation(current => sectionNavigation({ section: target, fragment, source: "link" }, current.expanded));
  }

  function toggleBranch(group: DocsSection) {
    setNavigation(current => {
      const next = new Set(current.expanded);
      if (!next.delete(group)) next.add(group);
      return { ...current, expanded: next };
    });
  }

  const title = (target: DocsSection) => t(`docs.title.${target}`);
  const branch = docsBranch(section);
  const group = branch?.sections[0];
  const contentsLink = (target: DocsSection) => {
    const method = docOperations[target]?.method;
    return <a href={docsHref(target)} aria-current={target === section ? "page" : undefined}
      onClick={event => navigate(event, target)}>
      {method && <span className="docs-method" data-method={method}>{method}</span>}
      <span>{title(target)}</span>
    </a>;
  };

  const quick = section === "quick";
  const operation = quick ? step : section === "sdk" ? "responses"
    : section === "models" || section === "responses" || section === "streaming" || section === "status" ? section
    : null;
  const native = nativeReferences[section];
  const endpoint = sectionEndpoint(section);
  const fieldList = (title: MessageKey, fields: readonly Field[]) =>
    <Fields key={title} title={title} fields={fields} navigate={navigate} />;

  let details: ReactNode;
  let example: ReactNode;
  if (images) {
    const sample = imageExample(base, section, language);
    details = section === "imageModels" ? <>
        {fieldList("docs.parameters", imageCatalogParams)}
        {fieldList("docs.result", imageCatalogFields)}
      </> : section === "imageGeneration" || section === "imageEdits" ? <>
        {fieldList("docs.headers", imageHeaders)}
        {fieldList("docs.parameters", section === "imageEdits" ? imageEditParams : imageParams)}
        {fieldList("docs.result", imageResult)}
        <section className="docs-fields">
          <h2>{t("docs.image.settlement")}</h2>
          <p className="docs-section-note"><DocsText message="docs.image.settlementText" navigate={navigate} /></p>
        </section>
      </> : <div className="docs-model-id">
        <span>{t("docs.image.modelId")}</span>
        <CopyValueButton text={imageModels[section]} label={t("docs.image.copyModel")} />
      </div>;
    example = <ExamplePanel code={sample.code} response={sample.response}
      controls={<ExampleLanguages selected={language} onSelect={setLanguage} />} />;
  } else if (native) {
    const sample = native.sample(base);
    const python = language === "python" ? native.python?.(base) : undefined;
    details = native.details.map(([title, fields]) => fieldList(title, fields));
    example = <ExamplePanel code={python ?? sample.code} response={sample.response} label={sample.label}
      controls={native.python
        ? <ExampleLanguages options={nativeLanguages} selected={python ? "python" : "curl"} onSelect={setLanguage} />
        : <span className="docs-example-format">{t(exampleLanguageLabels[sample.format])}</span>}>
      {sample.failure && <Output output={sample.failure} label="docs.errorStream" />}
    </ExamplePanel>;
  } else if (section === "websocket") {
    details = fieldList("docs.parameters", socketFields);
    example = <ExamplePanel code={socketExample(base)} response={socketReply}
      controls={<span className="docs-example-format">{t(exampleLanguageLabels.node)}</span>} />;
  } else if (section === "errors") {
    details = <>
      <Notes section={section} navigate={navigate} />
      <dl className="docs-errors">
        {errors.map(([status, code, message]) => <div key={code} id={code} tabIndex={-1} className="docs-anchor docs-anchor-row">
          <dt><code>{status}</code> <code>{code}</code></dt>
          <dd><DocsText message={`docs.error.${message}`} navigate={navigate} /></dd>
        </div>)}
      </dl>
    </>;
    example = <ExampleRail label="docs.exampleResponse">
      <Output output={duplicateExample} label="docs.errorHttp" />
      <Output output={streamFailure} label="docs.errorStream" />
    </ExampleRail>;
  } else {
    details = quick ? <>
      <div className="docs-setup">
        <span className="docs-address-label">{t("docs.apiAddress")}</span>
        <div className="docs-setup-controls">
          <div className="docs-address">
            <CopyValueButton text={base} label={t("landing.copyApiAddress")} />
          </div>
          {showKeyLink && <a className="key-button key-primary docs-keys-link" href={customerKeysPath}>
            {t("docs.openKeys")}<ArrowRight aria-hidden="true" />
          </a>}
        </div>
      </div>
      <div className="docs-steps" role="group" aria-label={t("docs.title.quick")}>
        {steps.map((operation, index) => <button key={operation} type="button"
          aria-pressed={step === operation}
          aria-describedby={operation === "responses" && step === operation ? "docs-responses-hint" : undefined}
          onClick={() => setStep(operation)}>
          <span className="docs-step-number" aria-hidden="true">{index + 1}</span>
          <span>{t(`docs.step.${operation}`)}<code>{endpoints[operation].method} {endpoints[operation].path}</code></span>
        </button>)}
      </div>
      {step === "responses" && <p id="docs-responses-hint" className="docs-step-hint">
        <DocsText message="docs.step.responsesHint" navigate={navigate} />
      </p>}
    </> : section === "sdk" ? <>
      <h2>{t("docs.install")}</h2>
      <dl className="docs-params">
        {(["python", "node"] as const).map(id => <div key={id}><dt>{t(exampleLanguageLabels[id])}</dt>
          <dd><code>{sdkInstall[id]}</code></dd></div>)}
      </dl>
    </> : section === "models" ? fieldList("docs.result", modelFields)
      : section === "responses" ? <>
        {fieldList("docs.headers", responseHeaders)}
        {fieldList("docs.parameters", responseFields)}
        {fieldList("docs.result", responseResultFields)}
      </> : section === "status" ? <>
        <Notes section={section} navigate={navigate} />
        {fieldList("docs.statusFields", statusFields)}
      </> : <Notes section={section} navigate={navigate} />;
    example = operation
      ? <Example base={base} operation={operation} sdkOnly={section === "sdk"} language={language} setLanguage={setLanguage} />
      : section === "retries" ? <ExamplePanel code={idempotentExample(base)} response={duplicateExample}
        controls={<span className="docs-example-format">{t(exampleLanguageLabels.curl)}</span>} /> : undefined;
  }
  return <main id="main-content" className="docs-layout" tabIndex={-1}>
    <nav ref={sidebar} className="docs-sidebar" aria-label={t("public.guide")}
      onKeyDown={event => {
        if (event.key !== "Escape" || event.nativeEvent.isComposing) return;
        if (query) {
          event.preventDefault();
          setQuery("");
          search.current?.focus();
          return;
        }
        if (!navOpen) return;
        event.preventDefault();
        setNavOpen(false);
        navToggle.current?.focus();
      }}
      onBlur={event => {
        if (navOpen && event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setNavOpen(false);
      }}>
      <div className="docs-nav-panel">
      <div className="docs-nav-top">
        <div role="group" className="docs-modes" aria-label={t("docs.mode.label")}>
          {modes.map(({ target, label }) => {
            const active = images === isImageDocs(target);
            return <a key={target} id={`docs-mode-${target}`} href={docsHref(target)} aria-current={active || undefined}
              onClick={event => navigate(event, target)}>{t(label)}</a>;
          })}
        </div>
        <button ref={navToggle} type="button" className="docs-nav-toggle" aria-expanded={navOpen}
          aria-controls="docs-contents" onClick={() => setNavOpen(open => !open)}>
          {t("docs.contents")}<ChevronDown aria-hidden="true" />
        </button>
      </div>
      <div ref={navBody} className="docs-nav-body" id="docs-contents" data-open={navOpen || undefined}>
        <div className="docs-search">
          <Search />
          <input ref={search} type="search" autoComplete="off" spellCheck={false}
            aria-label={t("docs.search")} placeholder={t("common.search")}
            value={query} onChange={event => setQuery(event.target.value)}
            onKeyDown={event => {
              if (!results?.length || event.nativeEvent.isComposing) return;
              const first = navBody.current?.querySelector<HTMLAnchorElement>(".docs-results a");
              if (event.key === "Enter") first?.click();
              if (event.key === "ArrowDown") { event.preventDefault(); first?.focus(); }
            }} />
          {query && <button type="button" aria-label={t("docs.clearSearch")} onClick={() => {
            setQuery("");
            search.current?.focus();
          }}><X /></button>}
        </div>
        {results ? <div className="docs-results">
          <p role="status">{results.length ? t("public.guideMatches", { count: results.length }) : t("docs.noMatches")}</p>
          {results.map(({ section: target, title, context, fragment }) => {
            const href = docsHref(target, fragment);
            return <a key={`${href}-${title}`} href={href} onClick={event => navigate(event, target, fragment)}>
              <span>{title}</span><small>{context}</small>
            </a>;
          })}
        </div> : (images ? imageDocsGroups : textDocsGroups).map(({ label, topics }) => <div key={label} className="docs-nav-group">
          <span id={label}>{t(label)}</span>
          <ul aria-labelledby={label}>{topics.map(topic => {
            if (typeof topic === "string") return <li key={topic}>{contentsLink(topic)}</li>;
            const target = topic.sections[0];
            const open = expanded.has(target);
            const buttonId = `docs-nav-${target}`;
            const childrenId = `${buttonId}-children`;
            return <li key={target}>
              <button id={buttonId} type="button" className="docs-nav-disclosure"
                data-current={group === target || undefined} aria-expanded={open} aria-controls={childrenId}
                onClick={() => toggleBranch(target)}>
                {t(topic.label)}
                {open ? <ChevronDown aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}
              </button>
              <ul className="docs-nav-children" id={childrenId} hidden={!open} aria-labelledby={buttonId}>
                {topic.sections.map(child => <li key={child}>{contentsLink(child)}</li>)}
              </ul>
            </li>;
          })}</ul>
        </div>)}
        <a className="docs-openapi" href={inferenceOpenApi} download="openapi.yaml">
          {t("docs.downloadOpenApi")}<Download aria-hidden="true" />
        </a>
      </div>
      </div>
    </nav>
    <article className="docs-article" aria-labelledby="docs-heading">
      <div className="docs-task-grid" data-example={!!example || undefined} key={section}>
        <div className="docs-details">
          <header className="docs-page-heading">
            {branch && group && group !== section && <a className="docs-parent" href={docsHref(group)} onClick={event => navigate(event, group)}>
              <ChevronLeft aria-hidden="true" />{t(branch.label)}
            </a>}
            <h1 id="docs-heading" ref={heading} tabIndex={-1}>{title(section)}</h1>
            {endpoint && <div className="docs-endpoint">
              <span className="docs-method" data-method={endpoint.method}>{endpoint.method}</span><code dir="ltr">{endpoint.path}</code>
            </div>}
            {section !== "billing" && <p className="docs-lead">
              <DocsText message={`docs.lead.${section}`} values={{ name }} navigate={navigate} />
            </p>}
            {example && section !== "errors" && <a className="docs-example-jump" href="#request-example">
              {t("docs.requestExample")}<ChevronDown aria-hidden="true" />
            </a>}
          </header>
          {details}
        </div>
        {example}
      </div>
      <nav className="docs-related" aria-labelledby="docs-related-label">
        <h2 id="docs-related-label">{t("docs.related")}</h2>
        <ul>{relatedSections[section].map(target => {
          const destination = docsBranch(target);
          const label = destination && destination !== branch && destination.sections.length > 1 && destination.sections[0] === target
            ? t(destination.label) : title(target);
          return <li key={target}>
            <a href={docsHref(target)} onClick={event => navigate(event, target)}>
              {label}<ArrowRight aria-hidden="true" />
            </a>
          </li>;
        })}</ul>
      </nav>
    </article>
  </main>;
}
