import { expect, test } from "bun:test";
import { accountRouteMethods, connectorSignInMethods } from "@shared/accounts/sign-in/accountSignInMethods";
import { accountConnectorCases } from "@shared/test-fixtures/accountConnectors";

test("the launcher only offers implemented sign-in adapters advertised by its runtime", () => {
  for (const { catalog, methods } of accountConnectorCases) {
    expect(connectorSignInMethods(catalog)).toEqual([...methods]);
  }
  expect(accountRouteMethods("codex", ["siwc"], ["siwc", "excel_bps"])).toEqual(["siwc", "excel_bps", "codex"]);
  expect(accountRouteMethods("siwc", [], [])).toEqual(["siwc"]);
});
