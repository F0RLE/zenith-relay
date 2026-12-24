import { useTranslation } from "react-i18next";
import { relayCommands } from "@/features/relay/api/commands";
import type { CodexMemoryStage } from "@/features/relay/api/types";
import { useRelayState } from "@/features/relay/state/RelayStateProvider";
import { usePendingFlag } from "@shared/hooks/usePendingFlag";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { Button, OptionMenu, ToggleSwitch } from "@/features/relay/components/Ui";
import { captureOperationResult } from "@/features/relay/state/relayOperationModel";
import { useApplicationSetting } from "./useApplicationSetting";

export function CodexMemoryModelControl({ stage }: { stage: CodexMemoryStage }) {
  const { t } = useTranslation();
  const { runtime, perform } = useRelayState();
  const { setting: model, saving, failure, reload, saveSetting } = useApplicationSetting(stage, relayCommands.getCodexMemoryModel);
  const extraction = stage === "extraction";
  const key = extraction ? "codex.memoryExtraction" : "codex.memoryConsolidation";
  const hint = t(`${key}Hint`);
  const modelLabel = t(extraction ? "codex.memoryExtractionModelTitle" : "codex.memoryModelTitle");
  const enabled = usePendingFlag((extraction ? runtime?.gateway.codexMemoryExtractionEnabled : runtime?.gateway.codexMemoryConsolidationEnabled) ?? true);

  const models = (runtime?.gateway.models ?? []).filter((candidate) => candidate.enabled && candidate.codexVisible);
  const options = [
    { value: "", label: t("codex.memoryModelDefault") },
    ...models.map((candidate) => ({ value: candidate.id, label: candidate.id })),
  ];
  if (model && !models.some((candidate) => candidate.id === model)) {
    options.push({ value: model, label: model });
  }
  const save = (next: string) => {
    if (model === undefined || (next || null) === model) return;
    void saveSetting(() => captureOperationResult(
      work => perform(`codex-memory-model-${stage}`, work, "feedback.saved", { skipRefresh: true, uiLock: false }),
      () => relayCommands.setCodexMemoryModel(stage, next || null, model),
    ));
  };

  return <section className="gateway-setting-row codex-memory-model-control" data-memory-stage={stage}>
    <h4 className="codex-feature-heading" data-relay-tooltip={hint} aria-description={hint}>{t(`${key}Title`)}</h4>
    <div className="codex-memory-model-options">
      <div className="codex-memory-model-actions">
        <OptionMenu className="field-option-menu codex-memory-model-menu" label={modelLabel} value={model ?? ""}
          options={options} onChange={save} disabled={!runtime || model === undefined || saving || !!failure} />
        <ToggleSwitch label={t(`${key}Toggle`)}
          checked={enabled.checked} disabled={!runtime || enabled.saving}
          onChange={(next) => enabled.select(next, () => perform(`codex-memory-enabled-${stage}`,
            () => relayCommands.setCodexMemoryEnabled(stage, next), "feedback.saved", { backgroundRefresh: true, uiLock: false }))} />
      </div>
      {failure ? <FailureNotice message={t(failure.phase === "load" ? "codex.memoryModelLoadFailed" : "codex.memoryModelSaveFailed")}>
        <Button disabled={saving} onClick={reload}>{t("common.refresh")}</Button>
      </FailureNotice> : null}
    </div>
  </section>;
}
