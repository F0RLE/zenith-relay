import { expect, spyOn, test } from "bun:test";
import { finishCustomerLink, readCustomerLoginMethods } from "@/api/customer/customer";

const confirmation = "b51a3820-b711-463b-82fe-0d0298ec3f1c";

function success(data: Record<string, unknown>) {
  return Response.json({ data, meta: { api_version: "1", request_id: "25a07357-ba18-404f-87f3-8db08c655ebd" } });
}

test("linked email and a pending proof are distinct sign-in states", async () => {
  const read = (id?: string) => readCustomerLoginMethods(new AbortController().signal, id);
  const fetch = spyOn(globalThis, "fetch");
  try {
    fetch.mockResolvedValueOnce(success({ linked: ["google"], recent_login: true, pending: "oidc" }));
    await expect(read(confirmation)).resolves.toEqual({ linked: ["google"], recentLogin: true, pending: "oidc" });
    expect(fetch).toHaveBeenLastCalledWith(`/api/hosted/v1/account/login-methods?confirmation=${confirmation}`, expect.anything());
    fetch.mockResolvedValueOnce(success({ linked: ["google", "oidc"], recent_login: false, pending: null }));
    await expect(read()).resolves.toEqual({ linked: ["google", "oidc"], recentLogin: false, pending: null });
    fetch.mockResolvedValueOnce(success({ linked: ["google"], recent_login: true, pending: "unknown" }));
    await expect(read(confirmation)).rejects.toThrow("Invalid linked methods");
    fetch.mockResolvedValueOnce(success({ linked: ["google"], recent_login: true, pending: "oidc" }));
    await expect(read()).rejects.toThrow("Invalid linked methods");
  } finally { fetch.mockRestore(); }
});

test("final confirmation submits the exact proof reference and checks the acknowledgement", async () => {
  const csrf = "a".repeat(64);
  const fetch = spyOn(globalThis, "fetch");
  try {
    fetch.mockResolvedValueOnce(success({ linked: "google" }));
    await expect(finishCustomerLink(csrf, confirmation, "oidc")).rejects.toThrow("Invalid linked method");
    fetch.mockResolvedValueOnce(success({ linked: "oidc" }));
    await finishCustomerLink(csrf, confirmation, "oidc");
    const [url, request] = fetch.mock.lastCall!;
    expect(url).toBe(`/api/hosted/v1/account/login-methods/finish?confirmation=${confirmation}`);
    expect(request?.method).toBe("POST");
    expect(new Headers(request?.headers).get("X-Relay-CSRF")).toBe(csrf);
  } finally { fetch.mockRestore(); }
});
