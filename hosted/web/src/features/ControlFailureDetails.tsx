import { ControlError } from "@/api/control";
import { FailureDetails } from "@shared/ui/FailureNotice";
import { CopyButton } from "@/components/CopyButton";
import { useLocale } from "@/i18n/LocaleProvider";

/** Only show the correlation ID and status. Provider bodies and credentials never belong here. */
export function ControlFailureDetails({ error }: { error: unknown }) {
  const { t } = useLocale();
  if (!(error instanceof ControlError)) return null;
  const { requestId, retryAfterSeconds } = error;
  return <>
    {!!retryAfterSeconds && <span className="relay-problem-wait">{t("read.wait", { seconds: retryAfterSeconds })}</span>}
    <FailureDetails label={t("request.technicalDetails")} fields={[
      [t("request.requestId"), requestId && <><bdi>{requestId}</bdi><CopyButton compact label={t("request.copyRequestId")} text={requestId} /></>],
      ["HTTP", error.status],
    ]} />
  </>;
}
