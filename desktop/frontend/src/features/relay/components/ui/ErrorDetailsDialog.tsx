import { Check, Copy } from "@shared/ui/Icons";
import { FailureDetails, FailureNotice } from "@shared/ui/FailureNotice";
import { useTranslation } from "react-i18next";
import type { FeedbackError } from "@/features/relay/state/feedback";
import { Button } from "./buttons";
import { Dialog } from "./dialogs";
import { useClipboardCopy } from "./useClipboardCopy";

export function ErrorDetailsDialog({ error, message, hint, account, onClose }: {
  error: FeedbackError; message: string; hint?: string | undefined; account?: boolean; onClose: () => void;
}) {
  const { t } = useTranslation();
  const { copy, copied, failed } = useClipboardCopy();
  const errorDetailsJson = JSON.stringify(error, null, 2);
  return <Dialog
    title={t("feedback.errorDetails")}
    onClose={onClose}
    layer={account ? "default" : "top"}
    className={account ? "account-error-dialog" : "global-feedback-error-dialog"}
    footer={(
      <div className="global-feedback-dialog-actions">
        <span className="global-feedback-dialog-copy-state" role="status" aria-live="polite">
          {copied ? t("feedback.copied") : failed ? t("common.copyFailed") : ""}
        </span>
        <Button
          variant="secondary"
          icon={copied ? <Check aria-hidden /> : <Copy aria-hidden />}
          onClick={() => void copy(errorDetailsJson)}
        >
          {copied ? t("feedback.copied") : t("feedback.copyError")}
        </Button>
        <Button variant="primary" onClick={onClose}>{t("common.close")}</Button>
      </div>
    )}
  >
    <FailureNotice className="global-feedback-dialog-summary" title={hint ? message : undefined} message={hint || message}
      details={<FailureDetails label={t("feedback.technical")} fields={[
        [t("feedback.fields.code"), error.code],
        [t("usage.requestId"), error.requestId],
        ["HTTP", error.status],
        [t("feedback.fields.model"), error.model],
        [t("feedback.fields.source"), error.source],
        [t("feedback.fields.route"), error.route],
        [t("feedback.fields.reason"), error.reason],
        [t("feedback.fields.verificationUrl"), error.validation_url],
        [t("feedback.fields.message"), error.message !== message && error.message !== error.code ? error.message : null],
      ]} />} />
  </Dialog>;
}
