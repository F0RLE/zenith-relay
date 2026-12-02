import { useEffect, useId, useRef, useState } from "react";
import { Check, Copy } from "../../components/Icons";
import { useLocale } from "../../i18n/LocaleProvider";

export function KeyDisclosure({ secret, onDone }: { secret: string; onDone: () => void }) {
  const { t } = useLocale();
  const title = useId(), note = useId();
  const copyButton = useRef<HTMLButtonElement>(null);
  const [status, setStatus] = useState<"idle" | "copied" | "failed">("idle");
  useEffect(() => { copyButton.current?.focus(); }, []);

  async function copy() {
    try {
      await navigator.clipboard.writeText(secret);
      setStatus("copied");
    } catch {
      setStatus("failed");
    }
  }

  const Icon = status === "copied" ? Check : Copy;
  return <section className="key-reveal" aria-labelledby={title}>
    <div>
      <h2 id={title}>{t("keys.keyCreated")}</h2>
      <p id={note} role="status" data-copy-failed={status === "failed" || undefined}
        data-copy-confirmation={status === "copied" || undefined}>
        {status === "idle" ? null : t(status === "copied" ? "common.copied" : "keys.copyFailed")}
      </p>
    </div>
    <div className="key-reveal-actions">
      <button ref={copyButton} className="button primary-button" type="button" aria-describedby={note}
        onClick={() => { void copy(); }}><Icon aria-hidden="true" />{t("keys.copyKey")}</button>
      <button className="button" type="button" onClick={onDone}>{t("common.done")}</button>
    </div>
  </section>;
}
