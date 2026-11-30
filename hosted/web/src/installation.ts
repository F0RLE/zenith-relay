export const defaultSiteName = "Relay Hosted";
export type InstallationBrand = { displayName: string; logoUrl?: string };

// Preview has no inference worker. Never suggest sending a key over remote HTTP.
export function hostedApiBase(preview: boolean, siteOrigin = location.origin): string {
  if (!preview) {
    const url = new URL(siteOrigin);
    const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
    if (url.protocol === "https:" || (loopback && url.protocol === "http:")) return `${url.origin}/v1`;
  }
  return "https://relay.example/v1";
}
