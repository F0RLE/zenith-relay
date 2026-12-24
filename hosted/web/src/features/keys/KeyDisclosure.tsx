import { useEffect, useId, useRef, useState } from "react";
import { Check, Copy } from "@/components/Icons";
import { useClipboardCopy } from "@/components/useClipboardCopy";
import { useLocale } from "@/i18n/LocaleProvider";

export function KeyDisclosure({ secret, reissued, onDone }: { secret: string; reissued: boolean; onDone: () => void }) {
  const { t } = useLocale();
  const title = useId(), note = useId();
  const copyButton = useRef<HTMLButtonElement>(null);
  const { status, copy } = useClipboardCopy();
  const [discard, setDiscard] = useState(false);
  const [copied, setCopied] = useState(false);
  useEffect(() => { copyButton.current?.focus(); }, []);

  const Icon = status === "copied" ? Check : Copy;
  return <section className="key-reveal" aria-labelledby={title}>
    <div>
      <h2 id={title}>{t(reissued ? "keys.keyReissued" : "keys.keyCreated")}</h2>
      {!copied && <p>{t("keys.copyOnce")}</p>}
      <p id={note} role="status" data-copy-failed={status === "failed" || undefined}
        data-copy-confirmation={status === "copied" || undefined}>
        {status === "idle" ? null : t(status === "copied" ? "common.copied" : "keys.copyFailed")}
      </p>
    </div>
    <div className="key-reveal-actions">
      <button ref={copyButton} className="button primary-button" type="button" aria-describedby={note}
        onClick={async () => { if (await copy(secret) === "copied") setCopied(true); }}><Icon aria-hidden="true" />{t("keys.copyKey")}</button>
      <button className="button" type="button" onClick={e => {
        if (e.detail > 1) return;
        if (copied || discard) onDone(); else setDiscard(true);
      }} onKeyDown={e => { if (e.repeat) e.preventDefault(); }}>{t(discard && !copied ? "keys.discard" : "common.done")}</button>
    </div>
  </section>;
}
