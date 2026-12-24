import type { CustomerLoginMethod } from "@/api/customer/customer";
import { KeyRound, Mail } from "@/components/Icons";
import googleMark from "./google-sign-in.svg";
import telegramMark from "./telegram-sign-in.svg";

const providerMark = { google: googleMark, telegram: telegramMark };

export function CustomerProviderMark({ method, size = 20 }: { method: CustomerLoginMethod["kind"]; size?: number }) {
  if (method === "email") return <Mail aria-hidden="true" />;
  if (method === "oidc") return <KeyRound aria-hidden="true" />;
  return <img src={providerMark[method]} alt="" width={size} height={size} />;
}
