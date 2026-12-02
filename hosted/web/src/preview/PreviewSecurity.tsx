import { useState } from "react";
import { ControlError } from "../api/control";
import { CustomerTotpSettings } from "../features/public/CustomerTotp";

const previewCode = "000000";
const previewSetup = {
  secret: "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP",
  size: 25,
  // Encodes plain text ("Relay 2FA preview"), not an authenticator enrollment.
  modules: [
    "1111111000100011101111111",
    "1000001001111110101000001",
    "1011101001011010001011101",
    "1011101011001010101011101",
    "1011101000011110001011101",
    "1000001010011000101000001",
    "1111111010101010101111111",
    "0000000010011010100000000",
    "0110001000100111101101000",
    "1010000111101111101001101",
    "0111011011010001011011101",
    "1111100110010100000001010",
    "0001001001110100101111001",
    "0110110111001001111100001",
    "1111111001101001111100101",
    "0001010110001011100101001",
    "1111111110110101111110011",
    "0000000010100111100010110",
    "1111111000101010101010101",
    "1000001000011001100010010",
    "1011101001010101111111011",
    "1011101000111011010000010",
    "1011101011101000100011111",
    "1000001011111010100010000",
    "1111111000100100110110001",
  ].join(""),
};

export function PreviewSecurity() {
  const [actions] = useState(() => {
    let enabled = false;
    return {
      read: async () => enabled,
      prepare: async () => previewSetup,
      change: async (enable: boolean, code: string) => {
        if (code !== previewCode) throw new ControlError(400, "customer_totp_invalid");
        enabled = enable;
      },
    };
  });
  return <CustomerTotpSettings actions={actions} previewCode={previewCode} />;
}
