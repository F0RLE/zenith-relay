import { cargo, inventory, isolated, manifests } from "../steps.mjs";

const server = ["--manifest-path", manifests.hosted];
const dispatch = [...server, "--test", "request_selection"];
const local = ["--features", "local-account-workspace"];
const https = ["--features", "caddy-tests"];
const edge = "server_dispatch_cases::edge::edge_installer_routes_a_server_domain_to_the_standalone_worker";
const account = "server_dispatch_cases::server_account::installed_account_link_rotates_after_restart_and_never_buys_during_a_wait";

export function dispatchChecks(packaged = false) {
  const target = packaged ? [...dispatch, ...https] : dispatch;
  const label = packaged ? "Packaged server dispatch" : "Default server dispatch";
  return [
    inventory(label, target, [
      account, packaged ? edge : "server_dispatch_cases::default_build_refuses_even_a_ready_local_account_without_buying_api",
    ]),
    cargo(label, "test", "--locked", ...target, "--", "--ignored", "--test-threads=1", "server_dispatch_cases::"),
  ];
}

export function integrationChecks() {
  const capacity = "edge_proxy_cases::websocket_load::hosted_websocket_capacity_1000_with_caddy";
  const workers = [
    "workspace_dispatch_cases::two_text_workers_share_workspace_limits_and_idempotency",
    "workspace_dispatch_cases::two_text_workers_serve_small_workspaces_under_continuous_shared_supply_load",
  ];
  const requests = [...dispatch, ...https];
  // Exclude only the scenarios that run separately on an otherwise idle runner.
  const skip = [capacity, ...workers].flatMap(name => ["--skip", name]);
  return [
    ...isolated("Owner sign-in", [...server, ...local, "--test", "owner_passkeys"],
      ["local_accounts_import_and_sign_in_use_the_real_hosted_workspace"]),
    ...isolated("Local dispatch control", [...dispatch, ...local],
      ["server_dispatch_cases::opt_in_localhost_control_sends_once_through_the_account_not_the_api"]),
    ...dispatchChecks(),
    ...isolated("Default publication", [...server, "--lib"],
      ["auth::local_accounts::pool::supply::publication_test::server_owner_publishes_and_renews_without_the_api_vault_or_local_tools"]),
    inventory("HTTPS and load scenarios", requests, [edge, capacity, ...workers]),
    cargo("Shared worker capacity", "test", "--locked", ...requests, "--", "--ignored", "--exact",
      "--test-threads=1", "--show-output", ...workers),
    cargo("Hosted database, browser, HTTPS and S3", "test", "--locked", ...server, ...https, "--no-fail-fast",
      "--", "--include-ignored", "--test-threads=2", ...skip),
    cargo("WebSocket capacity", "test", "--locked", ...requests, "--", "--ignored", "--exact", "--test-threads=1", capacity),
  ];
}
