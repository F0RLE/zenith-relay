import { useState } from "react";
import { Loader } from "@shared/ui/Icons";
import { FailureNotice } from "@shared/ui/FailureNotice";
import { useTranslation } from "react-i18next";
import { Button } from "./Ui";

export function ProxyPoolReadNotice({ failed }: { failed: boolean }) {
  const { t } = useTranslation();
  return failed
    ? <FailureNotice message={t("proxies.storageUnavailable")} />
    : <p className="proxy-dialog-notice" role="status"><Loader className="spin" />{t("common.loading")}</p>;
}

export function ProxyPoolRetryButton({ load, variant = "primary" }: {
  load: () => Promise<void>;
  variant?: "primary" | "secondary";
}) {
  const { t } = useTranslation();
  const [retrying, setRetrying] = useState(false);
  const retry = async () => {
    setRetrying(true);
    try { await load(); } finally { setRetrying(false); }
  };
  return <Button variant={variant} busy={retrying} aria-busy={retrying} onClick={() => void retry()}>{t("common.retry")}</Button>;
}
