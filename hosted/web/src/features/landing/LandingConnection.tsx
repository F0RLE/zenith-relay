import { useId, useState, useSyncExternalStore, type KeyboardEvent, type ReactNode } from "react";
import { CopyButton, CopyValueButton } from "@/components/CopyButton";
import { ArrowRight, ArrowUpRight, ChevronDown } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { hostedApiBase } from "@/installation";
import { customerKeysPath } from "../app/routes";
import { connectionExamples, exampleLanguageLabels, terminalExample, type ExampleFormat, type Terminal } from "../connection/examples";
import { docsHref } from "../public/docsLinks";
import { clientConfig, clientGuides, type GuidePart } from "./clientGuides";
import { connectionClient, connectionMethods, type ConnectionMethod } from "./connectionOptions";
import { nativeProtocol, nativeTerminalExample } from "./nativeGuideExamples";
import "./landing-connection.css";

const compactClientQuery = "(max-width: 640px)";
const sdkFormats = ["responses", "node", "python"] as const;
const terminalLabels = { Bash: "bash", PowerShell: "powershell" } as const;
const compactClients = () => matchMedia(compactClientQuery).matches;
function onClientLayoutChange(notify: () => void) {
  const media = matchMedia(compactClientQuery);
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}

function GuideTabs<T extends string>({ items, selected, select, label, className, clients, children }: {
  items: readonly { id: T; label: string }[];
  selected: T;
  select: (id: T) => void;
  label: string;
  className: string;
  clients?: "tabs" | "picker";
  children: (id: T) => ReactNode;
}) {
  const id = useId();
  const picker = clients === "picker";
  function navigate(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const key = event.key;
    const delta = key === "ArrowRight" ? 1 : key === "ArrowLeft" ? -1 : null;
    const next = key === "Home" ? 0 : key === "End" ? items.length - 1 :
      delta === null ? null : (index + delta + items.length) % items.length;
    if (next === null) return;
    event.preventDefault();
    const item = items[next]!;
    select(item.id);
    document.getElementById(`${id}-tab-${item.id}`)?.focus({ preventScroll: true });
  }
  const tabs = picker ? <div className="landing-client-picker">
      <select aria-label={label} aria-controls={`${id}-panel-${selected}`} value={selected}
        onChange={event => select(items[event.currentTarget.selectedIndex]!.id)}>
        {items.map(item => <option key={item.id} value={item.id}>{item.label}</option>)}
      </select>
      <ChevronDown />
    </div> : <div className={className} role="tablist" aria-label={label}>
      {items.map((item, index) => <button key={item.id} type="button" role="tab"
        id={`${id}-tab-${item.id}`} aria-controls={`${id}-panel-${item.id}`} aria-selected={selected === item.id}
        tabIndex={selected === item.id ? 0 : -1} onKeyDown={event => navigate(event, index)} onClick={() => select(item.id)}>
        {item.label}
      </button>)}
    </div>;
  return <>
    {tabs}
    <div className={clients ? "landing-example" : undefined}>
      {items.map(item => <div key={item.id} role={picker ? "region" : "tabpanel"} id={`${id}-panel-${item.id}`}
        aria-label={picker ? item.label : undefined} aria-labelledby={picker ? undefined : `${id}-tab-${item.id}`}
        hidden={selected !== item.id} tabIndex={0} className={clients ? "landing-example-panel" : "landing-guide-panel"}>
        {selected === item.id && children(item.id)}
      </div>)}
    </div>
  </>;
}

function Steps({ items }: { items: readonly ReactNode[] }) {
  const { t } = useLocale();
  return <ol className="landing-setup-steps" role="list" aria-label={t("landing.connectionSetup")}>
    {items.map((step, index) => <li key={index}><span aria-hidden="true">{index + 1}</span><div>{step}</div></li>)}
  </ol>;
}

function CopyExample({ code }: { code: string }) {
  const { t } = useLocale();
  return <CopyButton compact text={code} label={t("landing.connectionCopy")} />;
}

function curlLine(line: string) {
  const tokens = line.split(/('(?:[^']*)'|"(?:[^"\\]|\\.)*"|--?[A-Za-z][\w-]*)/g);
  return tokens.map((token, index) => {
    if (index % 2 === 0) return token;
    const muted = token.startsWith("-") || (token.startsWith('"') && /^\s*:/.test(tokens[index + 1] ?? ""));
    return <span key={index} className={muted ? "landing-code-key" : "landing-code-string"}>{token}</span>;
  });
}

function TerminalSwitch({ value, select }: { value: Terminal; select: (value: Terminal) => void }) {
  const { t } = useLocale();
  const name = useId();
  return <div className="landing-terminal-switch" role="radiogroup" aria-label={t("landing.guide.terminal")}>
    {(["Bash", "PowerShell"] as const).map(shell => <label key={shell}>
      <input name={name} type="radio" value={shell} checked={shell === value} onChange={() => select(shell)} />
      <span>{t(exampleLanguageLabels[terminalLabels[shell]])}</span>
    </label>)}
  </div>;
}

function Example({ code, curl = false, controls }: { code: string; curl?: boolean; controls?: ReactNode }) {
  const lines = code.split("\n");
  const copy = <CopyExample key={code} code={code} />;
  return <div className="landing-format-panel">
    {controls ? <div className="landing-code-toolbar">{controls}{copy}</div> : copy}
    <pre><code>{lines.map((line, index) => <span className="landing-code-line" key={index}>
      <span className="landing-code-number" aria-hidden="true" data-line={index + 1} />
      <span>{curl ? curlLine(line) : line}{index + 1 < lines.length && "\n"}</span>
    </span>)}</code></pre>
  </div>;
}

function ApiAddress({ base }: { base: string }) {
  const { t } = useLocale();
  return <div className="landing-endpoint-value" role="group" aria-label={t("source.endpoint")}>
    <CopyValueButton text={base} label={t("landing.copyApiAddress")} />
  </div>;
}

function EndpointGuide({ base, protocol, steps }: { base: string; protocol: string; steps: string[] }) {
  const { t } = useLocale();
  return <div className="landing-endpoint-guide">
    <Steps items={steps} />
    <dl className="landing-endpoint-settings">
      <div><dt>{t("source.endpoint")}</dt><dd><ApiAddress base={base} /></dd></div>
      <div><dt>{t("common.protocol")}</dt><dd>{protocol}</dd></div>
    </dl>
  </div>;
}

function DesktopGuide({ base, name, showKeyLink }: { base: string; name: string; showKeyLink: boolean }) {
  const { t } = useLocale();
  const keys = t("landing.desktop.keys", { name });
  return <div className="landing-endpoint-guide landing-desktop-guide">
    <Steps items={[
      <>{showKeyLink ? <a href={customerKeysPath}>{keys}<ArrowRight aria-hidden="true" /></a> : keys}
        <div>{t("landing.desktop.copyKey")}</div></>,
      <a href="https://github.com/F0RLE/zenith-relay/releases/latest">{t("landing.desktop.download")}<ArrowUpRight aria-hidden="true" /></a>,
      <>{t("landing.desktop.source")}<ApiAddress base={base} /></>,
    ]} />
    <div className="landing-desktop-routes">
      <dl>
        <div><dt>{t("landing.desktop.pool")}</dt><dd>{t("landing.desktop.poolSteps")}</dd></div>
        <div><dt>{t("landing.desktop.direct")}</dt><dd>{t("landing.desktop.directSteps")}</dd></div>
      </dl>
      <p>{t("landing.desktop.firstRequest")}</p>
    </div>
  </div>;
}

function ClientGuide({ method, name, base }: { method: keyof typeof clientGuides; name: string; base: string }) {
  const { t } = useLocale();
  const { parts, label } = clientGuides[method];
  const [part, select] = useState<GuidePart>(parts[0]);
  const [shell, setShell] = useState<Terminal>("Bash");
  const native = method === "claude" || method === "gemini";
  const code = part === "config" ? clientConfig(method, base, name, shell) : native
    ? nativeTerminalExample(method, part, shell) : terminalExample(base, part, shell);
  const steps = part === "config" ? method : native ? (part === "models" ? `${method}Models` as const : "nativeText") : part;
  const instructions = t(`landing.guide.steps.${steps}`, { name }).split("\n");
  const items = method === "images"
    ? [<a href={docsHref("imageModels")}>{t("landing.guide.imageModels")}<ArrowRight aria-hidden="true" /></a>, ...instructions]
    : instructions;
  const endpoint = part === "config" && (method === "kilocode" || method === "trae");
  const content = <>
    {endpoint ? <EndpointGuide base={base} protocol={t("docs.group.responses")} steps={instructions} /> : <>
      <Steps items={items} />
      <Example code={code} curl={part !== "config" && shell === "Bash"}
        controls={(native || part !== "config") && <TerminalSwitch value={shell} select={setShell} />} />
    </>}
  </>;
  if (parts.length === 1) return content;
  return <GuideTabs items={parts.map(id => ({ id, label: id === "config" ? t(label) : native && id === "text"
    ? nativeProtocol(method) : t(`landing.guide.${id}`) }))}
    selected={part} select={select} label={t("landing.connectionSetup")} className="landing-guide-tabs">{() => content}</GuideTabs>;
}

export function LandingConnection({ name, showKeyLink, footer }: {
  name: string; showKeyLink: boolean; footer: ReactNode;
}) {
  const { t } = useLocale();
  const compact = useSyncExternalStore(onClientLayoutChange, compactClients);
  const [active, setActive] = useState(() => connectionClient(location.search) ?? "sdk");
  const [format, setFormat] = useState<ExampleFormat>("responses");
  const base = hostedApiBase();
  const examples = connectionExamples(base);
  const clients = connectionMethods.map(id => ({
    id, label: t(`landing.connectionTool.${id === "claude-desktop" ? "claudeDesktop" : id}`),
  }));

  function selectClient(method: ConnectionMethod) {
    setActive(method);
    const url = new URL(location.href);
    url.searchParams.set("client", method);
    url.hash = "";
    history.replaceState(history.state, "", url);
  }

  return <section className="landing-stop landing-connection" id="connection" aria-labelledby="connection-title" tabIndex={-1}>
    <div className="landing-connection-stage">
      <div className="landing-connection-inner">
        <h2 id="connection-title">{t("landing.connection")}</h2>
        <div className="landing-connection-workspace">
          <GuideTabs items={clients}
            selected={active} select={selectClient} label={t("landing.connectionTools")} className="landing-example-tabs" clients={compact ? "picker" : "tabs"}>
            {method => method === "relay" ? <DesktopGuide base={base} name={name} showKeyLink={showKeyLink} /> : method === "claude-desktop"
              ? <Steps items={t("landing.guide.steps.claudeDesktop").split("\n")} /> : method !== "sdk"
              ? <ClientGuide key={method} method={method} name={name} base={base} /> : <GuideTabs
              items={sdkFormats.map(id => ({ id, label: t(exampleLanguageLabels[id === "responses" ? "curl" : id]) }))}
              selected={format} select={setFormat} label={t("landing.connectionFormats")} className="landing-guide-tabs">
              {item => <Example code={examples[item]} curl={item === "responses"} />}
            </GuideTabs>}
          </GuideTabs>
        </div>
      </div>
      {footer}
    </div>
  </section>;
}
