import { useEffect, useState } from "react";
import { SetupGuide } from "@shared/ui/SetupGuide";
import { observeControl } from "@/api/control";
import { readFailure } from "@/features/changeFailure";
import type { MessageKey } from "@/i18n/types";
import type { CustomerAccount } from "@/api/customer/customer";
import { readCustomerSetup, type CustomerSetup } from "@/api/customer/setup";
import { placeHostedTooltip } from "@/components/HostedTooltipBubble";
import { ArrowRight, ArrowUpRight, Check, ListChecks, X } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import { WorkspaceFailure } from "../app/WorkspaceFeedback";
import { customerProfilePath } from "../app/routes";
import { connectionGuideHref } from "../keys/KeysGuideLink";
import { ProfileSetting } from "./CustomerProfile";
import { docsHref } from "./docsLinks";
import "./customer-setup.css";

function preference(key: string) {
  try { return localStorage.getItem(key); } catch { return null; }
}

function save(key: string, value: "active" | "off") {
  try { localStorage.setItem(key, value); } catch { /* In-memory dismissal still works. */ }
}

type Progress = CustomerSetup & { celebrate: boolean };

export function useCustomerSetup(account: CustomerAccount, createKey: () => void) {
  const { t } = useLocale();
  const storage = `relay.hosted.firstSetup.${account.workspaceId}`;
  const [initial] = useState(() => preference(storage));
  const [hidden, setHidden] = useState(initial === "off");
  const [progress, setProgress] = useState<Progress>();
  const [failed, setFailed] = useState<MessageKey>();
  const [request, setRequest] = useState(0);
  const [revision, setRevision] = useState(0);
  const enabled = account.apiEnabled && !account.paused;
  const ready = progress?.step === "done";
  const watch = enabled && !hidden && !ready;
  useEffect(() => {
    if (!watch) return;
    let waiting = false;
    return observeControl(signal => readCustomerSetup(account.workspaceId, signal), next => {
      waiting = next.step === "connect" || next.step === "request";
      setFailed(undefined);
      setProgress(previous => ({
        ...next,
        celebrate: next.step === "done" && !!previous && previous.step !== "unavailable" && previous.step !== "done",
      }));
      if (next.step !== "unavailable") save(storage, next.step === "done" ? "off" : "active");
    }, error => {
      waiting = false;
      setFailed(readFailure(error));
      setProgress(undefined);
    }, { pollMs: 15000, pollWhen: () => waiting });
  }, [watch, account.workspaceId, account.available, account.reserved, revision, storage]);

  function dismiss() {
    save(storage, "off");
    setHidden(true);
    setProgress(undefined);
    setRequest(0);
  }
  useEffect(() => {
    const sync = (event: StorageEvent) => {
      if (event.key === storage && event.newValue === "off") dismiss();
    };
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, [storage]);

  const refresh = () => setRevision(value => value + 1);
  function open() {
    setRequest(value => value + 1);
    setHidden(false);
    setFailed(undefined);
    if (ready) setProgress({ ...progress, celebrate: false });
    else if (!progress) refresh();
  }

  const available = enabled && progress?.step !== "unavailable";
  const setting = available && <ProfileSetting icon={<ListChecks />} label={t("firstSetup.title")}>
    <button type="button" className="button quiet-button profile-setting-action" onClick={open}>
      {t("firstSetup.open")}
    </button>
    {request > 0 && failed && <WorkspaceFailure message={t(failed)} action={{ label: t("common.retry"), run: open }} />}
  </ProfileSetting>;
  const visible = available && !hidden && progress && (!ready || request > 0 || progress.celebrate);
  const sidebar = visible ? {
    request,
    render: (closeMenu: () => void) => <CustomerGuide progress={progress} request={request}
      welcome={initial !== "active"} onDismiss={dismiss} onCreate={() => { closeMenu(); createKey(); }} />,
  } : undefined;
  return { sidebar, setting, refresh };
}

function CustomerGuide({ progress, request, welcome, onCreate, onDismiss }: {
  progress: Progress; request: number; welcome: boolean; onCreate: () => void; onDismiss: () => void;
}) {
  const { t } = useLocale();
  const { step: stage, funding } = progress;
  const ready = stage === "done";
  const step = stage === "key" ? 1 : stage === "connect" ? 2 : 3;
  const link = (label: string, href: string) => ({
    label, action: { href, newTabLabel: t("shell.opensInNewTab", { label }) },
  });
  return <SetupGuide title={t("firstSetup.title")} request={request} welcome={welcome} step={step} ready={ready}
    placePanel={placeHostedTooltip}
    progress={ready ? t("firstSetup.ready") : t("firstSetup.progress", { step })} autoClose={progress.celebrate}
    icon={<ListChecks />} check={<Check />} currentIcon={step === 1 ? <ArrowRight /> : <ArrowUpRight />} onDismiss={onDismiss}
    closeButton={hide => <button type="button" className="relay-icon-button" aria-label={t("firstSetup.close")}
      data-relay-tooltip={t("firstSetup.close")} onClick={hide}><X /></button>}
    steps={[
      { label: t("firstSetup.key"), action: step === 1 || ready ? { select: onCreate } : undefined },
      link(t("firstSetup.connect"), connectionGuideHref),
      ready ? { label: t("firstSetup.ready") } : link(t("firstSetup.request"), docsHref()),
    ]}
    extra={!ready && step > 1 && funding !== "none" && <a className="setup-funding" href={`${customerProfilePath}#balance`}>
      {t(funding === "top_up" ? "firstSetup.topUp" : "firstSetup.balance")}<ArrowRight />
    </a>} />;
}
