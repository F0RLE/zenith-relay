import { useEffect, useState } from "react";
import { Loader, Plug, Plus, RotateCcw } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { LaunchApplication } from "@/features/relay/api/types";
import { Button, IconButton, PageHeader, Tabs, useConfirm } from "@/features/relay/components/Ui";
import { ApplicationPickerDialog } from "@/features/relay/components/ApplicationPickerDialog";
import { useClaudeDesktopLaunch } from "@/features/relay/hooks/useClaudeDesktopLaunch";
import { isPoolAccountCandidate, poolConnectionPhase } from "@/features/relay/poolMembership";
import { useCodexPoolLogin } from "@/features/relay/hooks/useAccountSignIn";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { useSetupTarget, type SetupTarget } from "@/features/relay/shell/setupNavigation";
import { SourceDialog } from "@/features/relay/components/sources/SourceDialog";
import { AddMembersDialog } from "./AddMembersDialog";
import { ModelRulesView } from "./ModelRules";
import { PoolMembersView } from "./PoolMembersView";
import { RoutingPolicyDialog } from "./RoutingPolicyDialog";

type View = "members" | "models";
export function PoolPage({ setupTarget }: { setupTarget: SetupTarget | undefined }) {
  const { t } = useTranslation();
  const confirm = useConfirm();
  const relay = useRelayState();
  const { mode, runtime, busy, perform, launchApplicationAfterConnect } = relay;
  const login = useCodexPoolLogin(relay);
  const [view, setView] = useState<View>("members");
  useSetupTarget(setupTarget, () => {
    const tab = setupTarget?.action === "models" ? "models" : "members";
    if (view === tab) return true;
    setView(tab);
    return false;
  });
  const [createSource, setCreateSource] = useState(false);
  const [addMembers, setAddMembers] = useState(false);
  const [connectDialog, setConnectDialog] = useState(false);
  const [routingPolicy, setRoutingPolicy] = useState(false);
  const claudeDesktop = useClaudeDesktopLaunch();
  const localPool = mode === "local";
  const offerNewSource = localPool && !!runtime
    && !runtime.accounts.some(isPoolAccountCandidate) && !runtime.sources.some(source => !source.inPool);
  const supportsRoutingSettings = localPool && Boolean(runtime);
  useEffect(() => {
    if (view === "models" && !localPool) setView("members");
  }, [view, localPool]);
  const running = Boolean(runtime?.gateway.running);
  const startApi = async () => {
    for (;;) {
      let failure: string | undefined;
      const started = await perform("pool-api-start", relayCommands.startGateway, undefined, {
        // Attachment owns the final snapshot, including a partial success if the API started.
        skipRefresh: true,
        reportError: false,
        onError: (_, key) => { failure = key; },
      });
      // A superseded operation is not a failed start and must not attach a profile.
      if (started || !failure) return started;
      const message = failure === "errors.gateway_unavailable" ? t("pool.apiAddressUnavailable") : t(failure);
      if (!await confirm(message, { title: t("pool.apiStartFailed"), confirmLabel: t("common.retry") })) return false;
    }
  };
  const connect = async (application: LaunchApplication) => {
    if (application === "chatgpt") {
      return login.connect("pool-switch", launchApplicationAfterConnect, running ? undefined : startApi);
    }
    if (!running && !await startApi()) return false;
    const claude = application === "claude-desktop";
    return perform(claude ? "claude-desktop-connect" : "opencode-connect",
      claude ? relayCommands.connectClaudeDesktop : relayCommands.connectOpenCode,
      launchApplicationAfterConnect ? "feedback.launched" : "feedback.saved", {
        backgroundRefresh: true,
        refreshOnError: !running,
        ...(launchApplicationAfterConnect ? { afterWork: claude ? claudeDesktop.launch : relayCommands.restartOpenCode,
          afterWorkFailureKey: "feedback.launchFailed" } : {}),
      });
  };
  const action = <div className="pool-header-actions">
    {view === "members" ? (
      <Button
        data-action="pool-add"
        aria-label={t(offerNewSource ? "pool.newSource" : "pool.addMember")}
        aria-haspopup="dialog"
        icon={<Plus aria-hidden />}
        disabled={!localPool || !runtime}
        title={!localPool ? t("common.unsupported") : undefined}
        onClick={() => { if (offerNewSource) setCreateSource(true); else setAddMembers(true); }}
      >
        {t(offerNewSource ? "pool.newSource" : "pool.addMemberShort")}
      </Button>
    ) : null}
    {view === "models" && localPool ? (
      <IconButton
        className="pool-header-icon"
        label={t("models.resetOrder")}
        icon={busy === "model-order-reset" ? <Loader className="spin" /> : <RotateCcw aria-hidden />}
        disabled={busy === "model-order" || busy === "model-order-reset" || !runtime?.gateway.models?.length}
        onClick={() => void perform("model-order-reset", () => relayCommands.setModelDisplayOrder([]), "feedback.saved", { backgroundRefresh: true })}
      />
    ) : null}
    {localPool ? (
      <Button
        data-action="pool-connect"
        variant="primary"
        icon={<Plug aria-hidden />}
        aria-label={t("pool.connect")}
        aria-haspopup="dialog"
        busy={Boolean(poolConnectionPhase(busy))}
        disabled={!runtime || !relay.runtimeReady || !!busy}
        onClick={() => setConnectDialog(true)}
      >
        {t("pool.connect")}
      </Button>
    ) : null}
  </div>;
  const tabs = [{ id: "members", label: t("pool.members") }, ...(localPool ? [{ id: "models", label: t("pool.modelRules") }] : [])];
  return <section className="relay-page relay-workspace-page" data-view={view}>
    <PageHeader title={t("nav.pool")} actions={action} controls={<Tabs value={view} onChange={(viewId) => setView(viewId as View)} label={t("pool.views")} items={tabs} />} />
    {view === "members" ? (
      <PoolMembersView
        offerNewSource={offerNewSource}
        onRoutingPolicy={() => setRoutingPolicy(true)}
        supportsRoutingSettings={supportsRoutingSettings}
      />
    ) : null}
    {view === "models" ? <ModelRulesView /> : null}
    {addMembers ? <AddMembersDialog onClose={() => setAddMembers(false)} onAddSource={() => { setAddMembers(false); setCreateSource(true); }} /> : null}
    {connectDialog ? (
      <ApplicationPickerDialog
        subtitle={running ? undefined : t("pool.apiAutoStart")}
        onClose={() => setConnectDialog(false)}
        onChatGPT={() => void connect("chatgpt")}
        onOpenCode={() => void connect("opencode")}
        onClaudeDesktop={() => void connect("claude-desktop")}
      />
    ) : null}
    {createSource ? <SourceDialog source={null} addToPool onClose={() => setCreateSource(false)} /> : null}
    {routingPolicy ? <RoutingPolicyDialog onClose={() => setRoutingPolicy(false)} /> : null}
    {!runtime ? <span className="sr-only">{t("common.notConfigured")}</span> : null}
  </section>;
}
