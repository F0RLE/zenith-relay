import { expect, test } from "bun:test";
import { ownerAuthorizationUrl } from "../../src/api/ownerIdentity";

test("owner sign-in keeps the provider endpoint fixed and preserves the authorization query", () => {
  const google = "https://accounts.google.com/o/oauth2/v2/auth";
  const telegram = "https://oauth.telegram.org/auth";
  const query = "?scope=openid+email&state=synthetic%2Bstate&redirect_uri=https%3A%2F%2Frelay.example";
  expect(ownerAuthorizationUrl("google", google + query)).toBe(google + query);
  expect(ownerAuthorizationUrl("telegram", telegram + query)).toBe(telegram + query);
  for (const value of [null, "/auth", telegram, "https://example.test/o/oauth2/v2/auth",
    google.replace("https:", "http:"), google + "/other", google + "#section",
    google.replace("https://", "https://example@"), google.replace(".com/", ".com:8443/")])
    expect(ownerAuthorizationUrl("google", value)).toBeUndefined();
});
