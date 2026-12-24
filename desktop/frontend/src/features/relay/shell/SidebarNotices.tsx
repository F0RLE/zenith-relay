import { Download, X } from "@shared/ui/Icons";
import { feedbackDuration, FeedbackStatus } from "@shared/ui/FeedbackStatus";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { IconButton } from "../components/Ui";
import { ErrorDetailsDialog } from "../components/ui/ErrorDetailsDialog";
import type { Feedback } from "../state/relayOperationModel";
import { useRelayState } from "../state/RelayStateProvider";

export default function SidebarNotices({ focusAfterClose, version, onUpdate, preload }: {
  focusAfterClose: () => void;
  version: string | undefined;
  onUpdate: () => void;
  preload: () => void;
}) {
  const { t } = useTranslation();
  const { feedback, clearFeedback } = useRelayState();
  const updateLabel = version && t("updates.open", { version });
  const [opened, setOpened] = useState<Feedback>(null);
  const error = feedback?.error;
  const message = feedback ? t(feedback.key) : "";

  useEffect(() => {
    if (!feedback || opened === feedback) return;
    const timeout = window.setTimeout(clearFeedback, feedbackDuration(feedback.kind));
    return () => window.clearTimeout(timeout);
  }, [clearFeedback, opened, feedback]);
  const closeDetails = () => {
    setOpened(null);
    clearFeedback();
    window.requestAnimationFrame(focusAfterClose);
  };

  return <>
    {feedback && <div className="sidebar-feedback">
      {opened === feedback && error ? <ErrorDetailsDialog error={error} message={message} onClose={closeDetails} /> :
        <FeedbackStatus message={error ? t(`feedback.brief.${feedback.key.split(".").at(-1)}`, { defaultValue: message }) : message}
          label={t("feedback.showDetails")} tooltip={message} onOpen={error && (() => setOpened(feedback))}>
          {!error && <IconButton label={t("common.close")} icon={<X aria-hidden />} onClick={clearFeedback} />}
        </FeedbackStatus>}
    </div>}
    {updateLabel && <div className="sidebar-update-row">
      <button className="sidebar-update" type="button" aria-label={updateLabel} data-relay-tooltip={updateLabel}
        onClick={onUpdate} onPointerEnter={preload} onFocus={preload}>
        <Download aria-hidden />
        <span>{t("updates.available")}</span>
      </button>
    </div>}
  </>;
}
