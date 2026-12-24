export type SetupEntry = { mode: "installer"; takeToken: (() => string | undefined) | undefined }
  | { mode: "local" | "recovery" };

// Consume the fragment synchronously, before loading the installer or making requests.
export function readSetupEntry(): SetupEntry | undefined {
  const path = location.pathname + location.search;
  const installer = path === "/admin/login?setup=owner";
  let secret: string | undefined;
  if (location.hash.startsWith("#owner-setup=")) {
    if (installer) secret = /^#owner-setup=([a-f0-9]{64})$/.exec(location.hash)?.[1];
    history.replaceState(history.state, "", path);
  }
  if (installer) return { mode: "installer", takeToken: secret ? () => {
    const token = secret;
    secret = undefined;
    return token;
  } : undefined };
  if (location.pathname === "/setup/owner") return { mode: "local" };
  if (location.pathname === "/setup/recovery") return { mode: "recovery" };
}
