import { useId } from "react";
import { useTranslation } from "react-i18next";
import { Dialog } from "./Ui";

type ApplicationPickerDialogProps = {
  title?: string;
  subtitle?: string | undefined;
  onClose: () => void;
  onChatGPT: () => void;
  onOpenCode: () => void;
  onClaudeDesktop?: () => void;
  chatGPTDisabled?: boolean;
};

export function ApplicationPickerDialog({
  title,
  subtitle,
  onClose,
  onChatGPT,
  onOpenCode,
  onClaudeDesktop,
  chatGPTDisabled = false,
}: ApplicationPickerDialogProps) {
  const { t } = useTranslation();
  const unavailableDescriptionId = useId();
  const hintId = useId();
  const dialogTitle = title ?? t("pool.connectDialogTitle");
  const choose = (action: () => void) => {
    onClose();
    action();
  };
  return <Dialog className="application-picker" title={dialogTitle} onClose={onClose}
    subtitle={subtitle && <p id={hintId} className="application-picker-hint">{subtitle}</p>}>
    <div className={`application-picker-options${onClaudeDesktop ? " with-claude-desktop" : ""}`}
      role="group" aria-describedby={subtitle ? hintId : undefined}>
      <button
        type="button"
        className="application-picker-option"
        disabled={chatGPTDisabled}
        aria-label={t("pool.connectChatGPT")}
        aria-describedby={chatGPTDisabled ? unavailableDescriptionId : undefined}
        onClick={() => choose(onChatGPT)}
      >
        <img className="application-picker-logo chatgpt" src="/icons/chatgpt.svg" alt="" />
        <span className="application-picker-label">
          <strong>{t("pool.connectChatGPT")}</strong>
          {chatGPTDisabled ? <small id={unavailableDescriptionId}>{t("sources.launchResponsesOnly")}</small> : null}
        </span>
      </button>
      {onClaudeDesktop ? <button type="button" className="application-picker-option" onClick={() => choose(onClaudeDesktop)}>
        <img className="application-picker-logo" src="/icons/claude-desktop.svg" alt="" />
        <span className="application-picker-label"><strong>{t("pool.connectClaudeDesktop")}</strong></span>
      </button> : null}
      <button type="button" className="application-picker-option" onClick={() => choose(onOpenCode)}>
        <img className="application-picker-logo" src="/icons/opencode.svg" alt="" />
        <span className="application-picker-label"><strong>{t("pool.connectOpenCode")}</strong></span>
      </button>
    </div>
  </Dialog>;
}
