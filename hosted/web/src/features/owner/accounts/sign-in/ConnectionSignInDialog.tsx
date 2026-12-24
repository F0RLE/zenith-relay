import { useState, type ReactNode } from "react";
import { accountSignInMethods, type AccountSignInMethod } from "@shared/accounts/sign-in/accountSignInMethods";
import { Dialog } from "@/components/Dialog";
import { CircleHelp } from "@/components/Icons";
import { useLocale } from "@/i18n/LocaleProvider";
import "./owner-account-sign-in.css";

export function ConnectionSignInDialog({ targetName, methods, compact = false, nativePage = false, remoteBrowser = false, closeOnBackdrop, dismissible = true, onClose, children }: {
  targetName?: string | undefined;
  methods: readonly AccountSignInMethod[];
  compact?: boolean;
  nativePage?: boolean;
  remoteBrowser?: boolean;
  closeOnBackdrop?: boolean;
  dismissible?: boolean;
  onClose: () => void;
  children: ReactNode;
}) {
  const { t } = useLocale();
  const [helpOpen, setHelpOpen] = useState(false);
  const firstSignIn = targetName === undefined;
  const canShowHelp = firstSignIn && methods.length > 0;
  const helpTitle = t("connections.signInHelp");
  const methodHelp = {
    codex: t(remoteBrowser ? "localAccounts.serverCallbackHint" : "localAccounts.codexSignInHelp"),
    siwc: t("localAccounts.siwcSignInHelp"),
    excel_bps: t("localAccounts.excelCallbackHint", { field: t("localAccounts.excelCallback") }),
  } satisfies Record<AccountSignInMethod, string>;

  return <>
    <Dialog className={`owner-connection-sign-in${compact ? " local-account-sign-in" : ""}${nativePage ? " oauth-with-page" : ""}`}
      title={t(firstSignIn ? "connections.signIn" : "connections.signInAgain")} subject={targetName ?? ""}
      onClose={onClose} dismissible={dismissible} closeOnBackdrop={closeOnBackdrop ?? true} headerActions={canShowHelp &&
        <button type="button" className="icon-button" aria-label={helpTitle} aria-haspopup="dialog"
          data-relay-tooltip={helpTitle} onClick={event => {
            event.currentTarget.focus({ preventScroll: true });
            setHelpOpen(true);
          }}><CircleHelp aria-hidden="true" /></button>}>
      {children}
    </Dialog>
    {canShowHelp && helpOpen && <Dialog className="owner-sign-in-help" title={helpTitle} onClose={() => setHelpOpen(false)}>
      <dl className="owner-sign-in-methods">
        {methods.map(method => <div key={method}>
          <dt>{accountSignInMethods[method]}</dt><dd>{methodHelp[method]}</dd>
        </div>)}
      </dl>
    </Dialog>}
  </>;
}
