import { Eye, EyeOff } from "@shared/ui/Icons";
import { useTranslation } from "react-i18next";
import { useRelayState } from "@/features/relay/state/relayStateContext";
import { IconButton } from "../Ui";

export function AccountIdentityToggle() {
  const { t } = useTranslation();
  const { accountIdentitiesVisible, accountIdentitiesBusy, canRevealAccountIdentities, setAccountIdentitiesVisible } = useRelayState();
  if (!canRevealAccountIdentities) return null;

  return <IconButton
    label={t(accountIdentitiesVisible ? "accounts.hideAllIdentities" : "accounts.revealAllIdentities")}
    icon={accountIdentitiesVisible ? <EyeOff aria-hidden /> : <Eye aria-hidden />}
    busy={accountIdentitiesBusy}
    onClick={() => setAccountIdentitiesVisible(!accountIdentitiesVisible)}
  />;
}
