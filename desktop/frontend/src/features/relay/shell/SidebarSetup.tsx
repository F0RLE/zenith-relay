import { ArrowRight, Check, ListChecks, Sparkles, X } from "@shared/ui/Icons";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { SetupGuide } from "@shared/ui/SetupGuide";
import { LanguagePicker } from "@/i18n/LanguagePicker";
import { relayCommands } from "../api/commands";
import type { PageId, RuntimeSnapshot } from "../api/types";
import { IconButton } from "../components/Ui";
import { poolConnectionPhase } from "../poolMembership";
import { useRelayState } from "../state/RelayStateProvider";
import { readRelayPreference, writeRelayPreference } from "../state/relayPreferences";
import { checkApplications, nextSetupAction, shouldGuide } from "./setupProgress";
import type { SetupTarget } from "./setupNavigation";

const key = "relay.firstSetup";
const actions = {
  connection: { page: "connections", label: "firstSetup.connection" },
  review: { page: "connections", label: "firstSetup.review" },
  "review-source": { page: "connections", label: "firstSetup.review" },
  "pool-add": { page: "pool", label: "firstSetup.add" },
  models: { page: "pool", label: "firstSetup.models" },
  "pool-connect": { page: "pool", label: "firstSetup.application" },
} as const;

type Props = {
  runtime: RuntimeSnapshot;
  request: number;
  navigate: (page: PageId, target: SetupTarget) => void;
  onDismiss: () => void;
};

export default function SidebarSetup(props: Props) {
  const [saved] = useState(() => readRelayPreference(key, ""));
  const [first] = useState(() => shouldGuide(props.runtime, saved,
    readRelayPreference("relay.codexSetup", "")));
  return first || props.request ? <Guide {...props} welcome={saved !== "active"} /> : null;
}

function Guide({ runtime, request, navigate, onDismiss, welcome }: Props & { welcome: boolean }) {
  const { t } = useTranslation();
  const { runtimeRevision, busy, poolConnectionFailed } = useRelayState();
  const [result, setResult] = useState<Awaited<ReturnType<typeof checkApplications>>>();
  const [retry, setRetry] = useState(0);
  const [hidden, setHidden] = useState<number>();
  const closing = hidden === request;
  const next = nextSetupAction(runtime);
  // The API can be running and the profile saved while the requested launch is still pending or failed.
  const canVerify = next === "pool-connect" && runtime.gateway.running
    && !poolConnectionPhase(busy) && !poolConnectionFailed;
  const ready = canVerify && result === "ready";
  const step = ready ? 3 : next === "connection" ? 1 : 2;
  useEffect(() => {
    writeRelayPreference(key, ready || closing ? "off" : "active");
  }, [ready, request, closing]);

  useEffect(() => {
    if (!canVerify) {
      setResult(undefined);
      return;
    }
    // Follow confirmed native snapshots, including connections made outside the guide.
    if (ready || closing) return;
    const controller = new AbortController();
    void checkApplications(relayCommands.getApplicationUpstreamProtocol, controller.signal).then(value => {
      if (!controller.signal.aborted) setResult(value);
    });
    return () => controller.abort();
  }, [canVerify, ready, closing, runtimeRevision, retry]);

  const action = canVerify && result === "models" ? "models" : next;
  const { page, label } = actions[action];
  const canRetry = canVerify && result === "retry";
  const current = {
    action: { select: () => navigate(page, { action }) },
    hint: { verb: t("firstSetup.go"), icon: <ArrowRight aria-hidden />, destination: t(`nav.${page}`) },
  };
  return <SetupGuide title={t("firstSetup.title")} request={request} welcome={welcome} step={step} ready={ready}
    progress={ready ? t("firstSetup.ready") : t("firstSetup.progress", { step })}
    icon={<ListChecks aria-hidden />} check={<Check />}
    finishDetail={<span className="setup-glints" aria-hidden><Sparkles /><Sparkles /><Sparkles /></span>}
    closeButton={hide => <>
      {step === 1 && <LanguagePicker compact />}
      <IconButton label={t("firstSetup.close")} icon={<X aria-hidden />} onClick={hide} />
    </>}
    onHide={() => setHidden(request)} onDismiss={onDismiss}
    steps={[
      { label: t("firstSetup.connection"), ...(step === 1 && current) },
      { label: t(step === 2 ? label : "firstSetup.application"), ...(step === 2 && current) },
      { label: t(canRetry ? "firstSetup.retry" : "firstSetup.ready"),
        action: canRetry ? { select: () => setRetry(value => value + 1) } : undefined },
    ]} />;
}
