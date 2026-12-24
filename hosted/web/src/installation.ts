export const defaultSiteName = "Relay";
export type InstallationBrand = { displayName: string; logoUrl?: string };

// Never suggest sending a key over remote HTTP.
export function hostedApiBase(siteOrigin = location.origin): string {
  const url = new URL(siteOrigin);
  const loopback = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (url.protocol === "https:" || (loopback && url.protocol === "http:")) return `${url.origin}/v1`;
  return "https://relay.example/v1";
}
