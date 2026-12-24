import { describe, expect, test } from "bun:test";
import { hostedOwnerSections, ownerSectionPath } from "@shared/hosted/hostedOwnerWorkspace";
import { customerPageAt, customerPages, customerWalletEntryPath, ownerPoolTabAt, ownerWorkspacePageAt, profileSectionAt } from "@/features/app/routes";
import { hostedApiBase } from "@/installation";

const origin = "https://example.test";

describe("Hosted frontend routes", () => {
  test("the API follows the installation origin, except on insecure remote sites", () => {
    expect(hostedApiBase(origin)).toBe(origin + "/v1");
    expect(hostedApiBase("http://127.0.0.1:1442")).toBe("http://127.0.0.1:1442/v1");
    expect(hostedApiBase("http://example.test")).toBe("https://relay.example/v1");
  });

  test("customer and owner destinations use their respective server-backed routes", () => {
    expect(customerPages.map(page => page.id)).toEqual(["overview", "keys", "usage", "models", "status", "profile"]);
    for (const page of customerPages) expect(customerPageAt(new URL("/app/" + page.id, origin))).toBe(page.id);
    for (const id of hostedOwnerSections) expect(ownerWorkspacePageAt(ownerSectionPath(id))).toBe(id);
    for (const path of ["/app", "/app/", "/app/overview/"]) expect(customerPageAt(new URL(path, origin))).toBe("overview");
  });

  test("retired, unknown and cross-area links never fall back to a workspace", () => {
    for (const path of ["/preview.html?page=status", "/design", "/app/settings", "/app/connections", "/app/local",
      "/app/help", "/app/overview/private", "/app/profiles", "/app/integrations", "/admin/operations", "/admin/audit",
      "/admin/billing", "/admin/settings", "/admin/status", "/admin/help", "/administrator/overview", "/admin/profile/security"]) {
      expect(customerPageAt(new URL(path, origin)), path).toBeUndefined();
      expect(ownerWorkspacePageAt(path), path).toBeUndefined();
    }
  });

  test("old model bookmarks resolve to the Pool tab", () => {
    expect(ownerWorkspacePageAt("/admin/models")).toBe("pools");
    for (const path of ["/admin/pools?tab=models", "/admin/models", "/admin/models/"]) {
      expect(ownerPoolTabAt(new URL(path, origin))).toBe("models");
    }
    expect(ownerPoolTabAt(new URL("/admin/pools?tab=unknown", origin))).toBe("members");
  });

  test("profile bookmarks keep receipt routes and section jumps reachable", () => {
    for (const [path, section] of [
      [customerWalletEntryPath("entry"), undefined], ["/app/billing?id=entry", undefined],
      ["/app/profile?tab=unsupported#unknown", undefined], ["/app/profile?tab=referrals", "referrals"],
      ["/app/profile?tab=security", "security"], ["/app/overview?panel=account", "security"],
      ["/app/profile?tab=security#balance", "balance"], ["/app/profile#security", "security"],
      ["/app/profile#account", "security"], ["/app/profile?tab=account", "security"],
    ] as const) {
      const url = new URL(path, origin);
      expect(customerPageAt(url)).toBe("profile");
      expect(profileSectionAt(url)).toBe(section);
    }
  });
});
