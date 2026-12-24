use std::{
    env,
    future::{Future, IntoFuture},
    io::Write,
    net::SocketAddr,
    path::Path,
    process::ExitCode,
    time::Duration,
};
use tokio::net::TcpListener;
use zenith_relay_hosted::{
    backup_monitor, config, db, http, inference, model_monitor, operations, qualification, setup,
    transfers,
    vault::{self, ImportRoute, ProvisionResult, Purpose, Vault},
};

const VAULT_DATABASE_URL_FILE: &str = "ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("relay-hosted: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), &'static str> {
    const USAGE: &str = "usage: migrate | upgrade-check | import-catalog-publishers (--file PATH | --cache PATH) | restore-fence --installation UUID --operation UUID | export-customer-access --installation UUID | restore-customer-access --installation UUID --operation UUID --receipts PRIVATE_FILE | serve [--web-dist PATH] | setup-owner --web-dist PATH --code-dir PRIVATE_DIR | recover-owner --installation UUID --operation UUID --web-dist PATH --code-dir PRIVATE_DIR | vault-check --vault-dir PRIVATE_DIR | seed-vault-recovery --installation UUID --vault-dir PRIVATE_DIR | backup-vault --installation UUID --vault-dir PRIVATE_DIR --backup-dir NEW_DIR | restore-vault --installation UUID --vault-dir NEW_DIR | verify-restored-vault --installation UUID --vault-dir PRIVATE_DIR | vault-add --source UUID --purpose provider|proxy --secret-file PRIVATE_FILE --vault-dir PRIVATE_DIR | vault-provision --operation UUID --source UUID --provider-file PRIVATE_FILE (--direct | --proxy-file PRIVATE_FILE) --vault-dir PRIVATE_DIR | serve-transfers --bind LOOPBACK:PORT --vault-dir PRIVATE_DIR | qualify-text --print-scope | qualify-text --profile PATH --vault-dir PRIVATE_DIR | qualify-text --watch --vault-dir PRIVATE_DIR | serve-text --bind LOOPBACK:PORT --vault-dir PRIVATE_DIR | reconcile-text | collect-model-status --prometheus LOOPBACK:PORT | monitor-backups --bind LOOPBACK:PORT --installation UUID --pgbackrest PATH --repo-config PRIVATE_FILE --stanza NAME --repo NUMBER";
    enum VaultRecovery<'a> {
        Seed,
        Copy(&'a Path),
        Restore,
        Verify,
    }
    enum Action<'a> {
        Migrate {
            workspace: bool,
        },
        UpgradeCheck {
            exact: bool,
        },
        ImportPublishers {
            path: &'a Path,
            cached: bool,
        },
        RestoreFence(uuid::Uuid, uuid::Uuid),
        ExportCustomerAccess(uuid::Uuid),
        RestoreCustomerAccess(uuid::Uuid, uuid::Uuid, &'a Path),
        Serve(Option<&'a Path>, Option<SocketAddr>),
        Owner(setup::OwnerOperation, &'a Path, &'a Path),
        LocalBrowserOwner(&'a Path, &'a Path, SocketAddr),
        #[cfg(unix)]
        InstallOwner(&'a Path, &'a Path, &'a Path),
        Vault(&'a Path),
        VaultRecovery(uuid::Uuid, &'a Path, VaultRecovery<'a>),
        VaultAdd(uuid::Uuid, Purpose, &'a Path, &'a Path),
        Provision(
            uuid::Uuid,
            uuid::Uuid,
            &'a Path,
            ImportRoute<&'a Path>,
            &'a Path,
        ),
        Qualify(&'a Path, &'a Path),
        PublishImage(&'a Path, &'a Path),
        WithdrawImage(uuid::Uuid),
        RecordImageCost(uuid::Uuid, i64),
        RecordProbeCost(uuid::Uuid, i64),
        WatchChecks {
            dir: &'a Path,
            check_only: bool,
        },
        Scope,
        Text(SocketAddr, &'a Path),
        Transfers(SocketAddr, &'a Path),
        Reconcile,
    }
    let args: Vec<_> = env::args_os().skip(1).collect();
    let action = match args.as_slice() {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("serve: website, customer dashboard, and admin panel (standalone).");
            println!(
                "serve-slot --bind LOOPBACK:PORT --web-dist PATH: installer-managed control slot."
            );
            println!(
                "setup-owner --web-dist PATH --code-dir PRIVATE_DIR --local-browser-bind LOOPBACK:PORT: first-owner setup behind a local HTTPS edge."
            );
            println!("upgrade-check --exact: reject any pending migrations (rolling updates).");
            println!(
                "migrate --workspace: initialize the operating workspace for a new or never-opened installation."
            );
            println!(
                "serve-text: one loopback listener per worker. Remote images require a private account link. Paid image sources and Responses WebSocket qualification require a loopback origin."
            );
            println!(
                "qualify-text --check-watch --vault-dir PRIVATE_DIR: check catalog worker startup without contacting providers."
            );
            println!(
                "authorization-methods: print source sign-in prerequisites without a database, vault or provider request."
            );
            println!("\n{USAGE}");
            println!(
                "Images: publish-image --profile PATH --vault-dir PRIVATE_DIR | withdraw-image --offer UUID | record-image-cost --attempt UUID --micro-usd AMOUNT"
            );
            println!(
                "Health checks: record-probe-cost --attempt UUID --micro-usd AMOUNT (database owner)"
            );
            println!("Ledger: {LEDGER_USAGE}");
            println!("Account recovery: {ACCOUNT_RECOVERY_USAGE}");
            println!(
                "Account monitoring: append --account-receipt PRIVATE_FILE --account-archive PRIVATE_DIR to monitor-backups"
            );
            return Ok(());
        }
        [op, rest @ ..] if op == "backup-accounts" || op == "restore-accounts" => {
            return account_recovery(op == "restore-accounts", rest).await;
        }
        [op, rest @ ..] if op == "archive-ledger" || op == "verify-ledger" => {
            return ledger_command(op == "archive-ledger", rest).await;
        }
        [op] if op == "authorization-methods" => {
            let config = config::Config::load()?;
            let status = serde_json::json!({
                "intake_enabled": config.server.web_api_intake,
                "authorization_methods": config.network.authorization_methods(),
            });
            println!("{status}");
            return Ok(());
        }
        [op] if op == "migrate" => Action::Migrate { workspace: false },
        [op, flag] if op == "migrate" && flag == "--workspace" => {
            Action::Migrate { workspace: true }
        }
        [op] if op == "upgrade-check" => Action::UpgradeCheck { exact: false },
        [op, flag] if op == "upgrade-check" && flag == "--exact" => {
            Action::UpgradeCheck { exact: true }
        }
        [op, bind_flag, bind, id_flag, installation, rest @ ..]
            if op == "monitor-backups" && bind_flag == "--bind" && id_flag == "--installation" =>
        {
            let bind: SocketAddr = bind.to_str().and_then(|v| v.parse().ok()).ok_or(USAGE)?;
            if !bind.ip().is_loopback() || bind.port() == 0 {
                return Err("backup monitor requires loopback and an explicit port");
            }
            let id = installation
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or(USAGE)?;
            let (repo, replica) = match rest {
                [args @ .., a, receipt, b, archive]
                    if a == "--account-receipt" && b == "--account-archive" =>
                {
                    let source = zenith_relay_hosted::auth::AccountReplica::new(
                        Path::new(receipt),
                        Path::new(archive),
                    )?;
                    (args, Some(source))
                }
                _ => (rest, None),
            };
            return monitor_backups(bind, id, backup_repository(repo, USAGE)?, replica).await;
        }
        [op, flag, addr] if op == "collect-model-status" && flag == "--prometheus" => {
            let address = addr
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or("model monitor requires a numeric loopback address and port")?;
            let summary = model_monitor::collect(&config::Config::load()?, address).await?;
            println!(
                "Model status slots: {} accepted, {} without evidence, {} no longer eligible, {} conflicts.",
                summary.accepted, summary.unobserved, summary.ineligible, summary.conflicts
            );
            return Ok(());
        }
        [op, flag, file]
            if op == "import-catalog-publishers" && (flag == "--file" || flag == "--cache") =>
        {
            Action::ImportPublishers {
                path: Path::new(file),
                cached: flag == "--cache",
            }
        }
        [op, id_flag, installation]
            if op == "export-customer-access" && id_flag == "--installation" =>
        {
            Action::ExportCustomerAccess(
                installation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
            )
        }
        [
            op,
            id_flag,
            installation,
            op_flag,
            operation,
            file_flag,
            path,
        ] if op == "restore-customer-access"
            && id_flag == "--installation"
            && op_flag == "--operation"
            && file_flag == "--receipts" =>
        {
            Action::RestoreCustomerAccess(
                installation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
                operation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
                Path::new(path),
            )
        }
        [op, id_flag, installation, op_flag, operation]
            if op == "restore-fence" && id_flag == "--installation" && op_flag == "--operation" =>
        {
            Action::RestoreFence(
                installation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
                operation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
            )
        }
        [
            op,
            op_flag,
            operation,
            src_flag,
            source,
            key_flag,
            key,
            tail @ ..,
        ] if op == "vault-provision"
            && op_flag == "--operation"
            && src_flag == "--source"
            && key_flag == "--provider-file" =>
        {
            let (route, dir) = match tail {
                [direct, v, dir] if direct == "--direct" && v == "--vault-dir" => {
                    (ImportRoute::Direct, dir)
                }
                [proxy, path, v, dir] if proxy == "--proxy-file" && v == "--vault-dir" => {
                    (ImportRoute::Proxy(Path::new(path)), dir)
                }
                _ => return Err(USAGE),
            };
            Action::Provision(
                operation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
                source.to_str().and_then(|s| s.parse().ok()).ok_or(USAGE)?,
                Path::new(key),
                route,
                Path::new(dir),
            )
        }
        [op] if op == "reconcile-text" => Action::Reconcile,
        [op, flag] if op == "qualify-text" && flag == "--print-scope" => Action::Scope,
        [op, watch, flag, dir]
            if op == "qualify-text"
                && (watch == "--watch" || watch == "--check-watch")
                && flag == "--vault-dir" =>
        {
            Action::WatchChecks {
                dir: Path::new(dir),
                check_only: watch == "--check-watch",
            }
        }
        [op, bind_flag, bind, vault_flag, dir]
            if (op == "serve-text" || op == "serve-transfers")
                && bind_flag == "--bind"
                && vault_flag == "--vault-dir" =>
        {
            let addr = loopback(bind)?;
            if op == "serve-text" {
                Action::Text(addr, Path::new(dir))
            } else {
                Action::Transfers(addr, Path::new(dir))
            }
        }
        [op, profile_flag, profile, flag, dir]
            if op == "qualify-text" && profile_flag == "--profile" && flag == "--vault-dir" =>
        {
            Action::Qualify(Path::new(profile), Path::new(dir))
        }
        [op, profile_flag, profile, flag, dir]
            if op == "publish-image" && profile_flag == "--profile" && flag == "--vault-dir" =>
        {
            Action::PublishImage(Path::new(profile), Path::new(dir))
        }
        [op, flag, offer] if op == "withdraw-image" && flag == "--offer" => {
            Action::WithdrawImage(offer.to_str().and_then(|v| v.parse().ok()).ok_or(USAGE)?)
        }
        [op, flag, attempt, amount_flag, amount]
            if (op == "record-image-cost" || op == "record-probe-cost")
                && flag == "--attempt"
                && amount_flag == "--micro-usd" =>
        {
            let attempt = attempt.to_str().and_then(|v| v.parse().ok()).ok_or(USAGE)?;
            let amount = amount
                .to_str()
                .and_then(|v| v.parse().ok())
                .filter(|v| *v >= 0)
                .ok_or(USAGE)?;
            if op == "record-probe-cost" {
                Action::RecordProbeCost(attempt, amount)
            } else {
                Action::RecordImageCost(attempt, amount)
            }
        }
        [
            op,
            source_flag,
            source,
            purpose_flag,
            purpose,
            secret_flag,
            secret,
            flag,
            dir,
        ] if op == "vault-add"
            && source_flag == "--source"
            && purpose_flag == "--purpose"
            && secret_flag == "--secret-file"
            && flag == "--vault-dir" =>
        {
            let purpose = match purpose.to_str() {
                Some("provider") => Purpose::Provider,
                Some("proxy") => Purpose::Proxy,
                _ => return Err(USAGE),
            };
            Action::VaultAdd(
                source.to_str().and_then(|s| s.parse().ok()).ok_or(USAGE)?,
                purpose,
                Path::new(secret),
                Path::new(dir),
            )
        }
        [op, flag, dir] if op == "vault-check" && flag == "--vault-dir" => {
            Action::Vault(Path::new(dir))
        }
        [op, id, installation, dir, vault, output, backup]
            if op == "backup-vault"
                && id == "--installation"
                && dir == "--vault-dir"
                && output == "--backup-dir" =>
        {
            Action::VaultRecovery(
                installation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
                Path::new(vault),
                VaultRecovery::Copy(Path::new(backup)),
            )
        }
        [op, id, installation, dir, vault] if id == "--installation" && dir == "--vault-dir" => {
            let action = match op.to_str() {
                Some("seed-vault-recovery") => VaultRecovery::Seed,
                Some("restore-vault") => VaultRecovery::Restore,
                Some("verify-restored-vault") => VaultRecovery::Verify,
                _ => return Err(USAGE),
            };
            Action::VaultRecovery(
                installation
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or(USAGE)?,
                Path::new(vault),
                action,
            )
        }
        [op, web, dist, code, dir]
            if op == "setup-owner" && web == "--web-dist" && code == "--code-dir" =>
        {
            Action::Owner(
                setup::OwnerOperation::Setup,
                Path::new(dist),
                Path::new(dir),
            )
        }
        [op, web, dist, code, dir, flag, bind]
            if op == "setup-owner"
                && web == "--web-dist"
                && code == "--code-dir"
                && flag == "--local-browser-bind" =>
        {
            Action::LocalBrowserOwner(Path::new(dist), Path::new(dir), loopback(bind)?)
        }
        [
            op,
            install,
            installation,
            id,
            operation,
            web,
            dist,
            code,
            dir,
        ] if op == "recover-owner"
            && install == "--installation"
            && id == "--operation"
            && web == "--web-dist"
            && code == "--code-dir" =>
        {
            Action::Owner(
                setup::OwnerOperation::Recover {
                    installation: installation
                        .to_str()
                        .and_then(|v| v.parse().ok())
                        .ok_or(USAGE)?,
                    operation: operation
                        .to_str()
                        .and_then(|v| v.parse().ok())
                        .ok_or(USAGE)?,
                },
                Path::new(dist),
                Path::new(dir),
            )
        }
        [op] if op == "serve" => Action::Serve(None, None),
        [op, flag, path] if op == "serve" && flag == "--web-dist" => {
            Action::Serve(Some(Path::new(path)), None)
        }
        [op, bind_flag, bind, flag, path]
            if op == "serve-slot" && bind_flag == "--bind" && flag == "--web-dist" =>
        {
            Action::Serve(Some(Path::new(path)), Some(loopback(bind)?))
        }
        #[cfg(unix)]
        [op, web, dist, code, dir, flag, socket]
            if op == "setup-owner"
                && web == "--web-dist"
                && code == "--code-dir"
                && flag == "--installer-socket" =>
        {
            Action::InstallOwner(Path::new(dist), Path::new(dir), Path::new(socket))
        }
        _ => return Err(USAGE),
    };
    let c = config::Config::load()?;
    let pool = if matches!(action, Action::Text(..)) {
        db::connect_inference(&c, &config::database_url()?).await?
    } else {
        db::connect(&c, &config::database_url()?).await?
    };
    match action {
        Action::Migrate { workspace } => {
            db::migrate_with_limits(
                &pool,
                &c.server.public_origin,
                Some(c.server.text_request_limits),
            )
            .await?;
            if workspace {
                db::enable_runtime_workspace(&pool, &c.server.public_origin).await?;
                db::configure_account_supply(&pool, &c.server).await?;
            }
        }
        Action::ImportPublishers { path, cached } => {
            let count = if cached {
                db::import_cached_catalog_publishers(&pool, &c.server.public_origin, path).await?
            } else {
                db::import_catalog_publishers(&pool, &c.server.public_origin, path).await?
            };
            println!("Loaded publisher references for {count} model IDs.");
        }
        Action::UpgradeCheck { exact } => {
            let plan = db::upgrade_plan(&pool, &c.server.public_origin).await?;
            println!(
                "Installed schema: {}. Target schema: {}.",
                plan.installed, plan.target
            );
            if plan.pending.is_empty() {
                println!("No pending migrations.");
            } else {
                let pending: Vec<_> = plan.pending.iter().map(ToString::to_string).collect();
                println!("Pending migrations: {}.", pending.join(", "));
                if exact {
                    return Err(
                        "rolling update requires an exact schema match; schedule maintenance",
                    );
                }
            }
        }
        Action::RestoreFence(installation, operation) => {
            db::fence_restore(&pool, &c.server.public_origin, installation, operation).await?;
            println!("Restore fenced. Keep ingress closed for reconciliation.");
        }
        Action::ExportCustomerAccess(installation) => {
            let bytes =
                db::export_customer_access(&pool, &c.server.public_origin, installation).await?;
            std::io::stdout()
                .lock()
                .write_all(&bytes)
                .map_err(|_| "cannot write customer access evidence")?;
        }
        Action::RestoreCustomerAccess(installation, operation, path) => {
            let applied = db::restore_customer_access(
                &pool,
                &c.server.public_origin,
                installation,
                operation,
                path,
            )
            .await?;
            println!("Applied {applied} customer access receipts. Restore remains fenced.");
        }
        Action::VaultRecovery(installation, root, action) => {
            let key = env::var_os("ZENITH_RELAY_HOSTED_VAULT_KEY_FILE")
                .ok_or("private vault key file required")?;
            let key = Path::new(&key);
            let origin = &c.server.public_origin;
            match action {
                VaultRecovery::Seed => {
                    let count =
                        vault::seed_recovery(&pool, origin, installation, root, key).await?;
                    println!("Seeded {count} encrypted vault generations and the binding marker.");
                }
                VaultRecovery::Copy(output) => {
                    let count =
                        vault::backup(&pool, origin, installation, root, key, output).await?;
                    println!("Staged {count} encrypted vault generations and the binding marker.");
                }
                VaultRecovery::Restore => {
                    let count =
                        vault::restore_archive(&pool, origin, installation, root, key).await?;
                    println!(
                        "Restored {count} encrypted vault generations and the binding marker. Restore remains fenced."
                    );
                }
                VaultRecovery::Verify => {
                    let count =
                        vault::check_restore(&pool, origin, installation, root, key).await?;
                    println!(
                        "Verified {count} restored vault generations and the binding marker. Restore remains fenced."
                    );
                }
            }
        }
        Action::Serve(web, slot) => serve(c, &pool, web, slot).await?,
        Action::Reconcile => {
            inference::check_worker(&pool, &c.server.public_origin).await?;
            let n = inference::reconcile_due(&pool)
                .await
                .map_err(|_| "request reconciliation unavailable")?;
            println!("Reconciled {n} due requests.");
        }
        Action::Text(bind, dir) => {
            let vault = async {
                db::check_account_supply(
                    &pool,
                    &c.server.public_origin,
                    c.server.account_supply_port,
                )
                .await?;
                // Same checkout policy as the worker, never the same role or pool.
                let vault_pool =
                    db::connect_inference(&c, &config::role_url(VAULT_DATABASE_URL_FILE)?).await?;
                open_vault(&vault_pool, &c, dir).await
            };
            let drain = inference::TextDrain::default();
            let reconciliation = operations::Reconciliation::new(&pool);
            let grace = Duration::from_secs(c.server.text_drain_seconds);
            let app = inference::router_with_vault(
                reconciliation.database(),
                &c.server.public_origin,
                vault,
                c.network.outbound_policy.clone(),
                inference::WorkerOptions {
                    #[cfg(feature = "storage-fixture-tests")]
                    fixture_disk: None,
                    capture: c.diagnostics.limits(),
                    account_supply_port: c.server.account_supply_port,
                    websocket_qualification: c.server.text_websocket_qualification,
                    websocket_limits: c.server.text_websocket_limits,
                    request_limits: c.server.text_request_limits,
                    drain: drain.clone(),
                },
            )
            .await?;
            let listener = bind_listener(bind).await?;
            tokio::select! {
                result = serve_until(listener, app, shutdown(), grace, Some(&drain)) => result?,
                result = operations::reconcile_continuously(&c.server.public_origin, reconciliation) => result?,
            }
        }
        Action::Transfers(bind, dir) => {
            let mut vault = open_vault(&pool, &c, dir).await?;
            if !c.server.web_api_intake {
                vault = vault.with_source_authorization(&Default::default())?;
            }
            let app = transfers::configured_router(
                &c.server.public_origin,
                vault,
                c.network
                    .openrouter_auth_ipv4
                    .filter(|_| c.server.web_api_intake),
            )
            .await?;
            serve_until(
                bind_listener(bind).await?,
                app,
                shutdown(),
                CONTROL_DRAIN,
                None,
            )
            .await?;
        }
        Action::Qualify(profile, dir) => {
            // Poll the nested catalog + proxy connection outside the CLI dispatcher.
            // Their combined poll chain can exhaust the Windows main thread stack.
            let (db, profile, dir) = (pool.clone(), profile.to_owned(), dir.to_owned());
            tokio::spawn(async move {
                let scope = qualification::scope(&db, &c.server.public_origin).await?;
                let vault = separate_vault(&c, &dir).await?;
                qualification::check(scope, &vault, &profile, &c.network.outbound_policy).await
            })
            .await
            .map_err(|_| "qualification task did not complete")??;
            println!("Verified model recorded.");
        }
        Action::PublishImage(profile, dir) => {
            let operator =
                qualification::images::Operator::open(&pool, &c.server.public_origin).await?;
            let vault = separate_vault(&c, dir).await?;
            let offer = operator
                .qualify(profile, &vault, &c.network.outbound_policy)
                .await?;
            println!("Image offer: {offer}");
        }
        Action::WithdrawImage(offer) => {
            let operator =
                qualification::images::Operator::open(&pool, &c.server.public_origin).await?;
            operator.withdraw(offer).await?;
            println!("Image offer withdrawn.");
        }
        Action::RecordImageCost(attempt, amount) => {
            let operator =
                qualification::images::Operator::open(&pool, &c.server.public_origin).await?;
            operator.record_cost(attempt, amount).await?;
            println!("Image purchase reconciled.");
        }
        Action::RecordProbeCost(attempt, amount) => {
            let recorded: bool =
                sqlx::query_scalar("SELECT relay_hosted.reconcile_source_probe($1,$2,$3)")
                    .bind(&c.server.public_origin)
                    .bind(attempt)
                    .bind(amount)
                    .fetch_one(&pool)
                    .await
                    .map_err(|_| "Probe cost reconciliation unavailable")?;
            if !recorded {
                return Err("Probe attempt missing, still running, or already valued differently");
            }
            println!("Health-check purchase reconciled.");
        }
        Action::WatchChecks { dir, check_only } => {
            if !c.server.source_catalog_refresh {
                return Err("source catalog refresh is disabled");
            }
            let vault = separate_vault(&c, dir).await?;
            if check_only {
                qualification::check_watch(&pool, &c.server.public_origin).await?;
                return Ok(());
            }
            // Keep the long-running catalog worker out of the other CLI actions' stack frames.
            let watch = Box::pin(qualification::watch_with_balances(
                &pool,
                &c.server.public_origin,
                &vault,
                &c.network.outbound_policy,
                &c.server.catalog_refresh_sources,
                c.server.source_balance_refresh,
            ));
            tokio::select! {
                result = watch => result?,
                () = shutdown() => (),
            }
        }
        Action::Scope => println!(
            "{}",
            qualification::scope(&pool, &c.server.public_origin)
                .await?
                .id()
        ),
        Action::Provision(operation, source, key, route, dir) => {
            let vault = open_vault(&pool, &c, dir).await?;
            match vault
                .provision_files(operation, source, key, route)
                .await
                .map_err(|e| e.message())?
            {
                ProvisionResult::Created => println!("Source and route stored."),
                ProvisionResult::PreviouslyCommitted => {
                    println!("Import previously committed; no changes.")
                }
            }
        }
        Action::VaultAdd(id, purpose, file, dir) => {
            let vault = open_vault(&pool, &c, dir).await?;
            vault
                .add_from_file(id, purpose, file)
                .await
                .map_err(|e| e.message())?;
            println!("New secret slot stored at revision 1.");
        }
        Action::Owner(operation, dist, dir) => setup::run(&c, &pool, dist, dir, operation).await?,
        Action::LocalBrowserOwner(dist, dir, bind) => {
            setup::run_local_browser(&c, &pool, dist, dir, bind).await?;
        }
        #[cfg(unix)]
        Action::InstallOwner(dist, dir, socket) => {
            setup::run_installer(&c, &pool, dist, dir, socket).await?;
        }
        Action::Vault(dir) => {
            open_vault(&pool, &c, dir).await?;
            println!("Vault binding verified.");
        }
    }
    pool.close().await;
    Ok(())
}

async fn open_vault(
    pool: &sqlx::PgPool,
    c: &config::Config,
    dir: &Path,
) -> Result<Vault, &'static str> {
    let key = env::var_os("ZENITH_RELAY_HOSTED_VAULT_KEY_FILE")
        .ok_or("private vault key file required")?;
    Vault::open(pool, &c.server.public_origin, dir, Path::new(&key))
        .await
        .map_err(|e| e.message())
        .and_then(|vault| vault.with_source_authorization(&c.network))
}
const ACCOUNT_RECOVERY_USAGE: &str = "backup-accounts --installation UUID --backup-dir NEW_DIR [--online | --publish --pgbackrest PATH --repo-config PRIVATE_FILE --stanza NAME --repo NUMBER [--receipt-dir PRIVATE_DIR]] | restore-accounts --installation UUID --backup-dir DIR --point UUID";

fn backup_repository(
    args: &[std::ffi::OsString],
    usage: &'static str,
) -> Result<backup_monitor::Repository, &'static str> {
    let [a, program, b, config, c, stanza, d, repo] = args else {
        return Err(usage);
    };
    if a != "--pgbackrest" || b != "--repo-config" || c != "--stanza" || d != "--repo" {
        return Err(usage);
    }
    backup_monitor::Repository::new(
        Path::new(program),
        Path::new(config),
        stanza.to_str().ok_or(usage)?,
        repo.to_str().and_then(|s| s.parse().ok()).ok_or(usage)?,
    )
}

async fn account_recovery(restore: bool, args: &[std::ffi::OsString]) -> Result<(), &'static str> {
    use zenith_relay_hosted::auth::{AccountCheckpoint, account_checkpoint};
    let [a, installation, b, dir, more @ ..] = args else {
        return Err(ACCOUNT_RECOVERY_USAGE);
    };
    if a != "--installation" || b != "--backup-dir" {
        return Err(ACCOUNT_RECOVERY_USAGE);
    }
    let id = |arg: &std::ffi::OsString| {
        arg.to_str()
            .and_then(|s| s.parse().ok())
            .ok_or(ACCOUNT_RECOVERY_USAGE)
    };
    let repository;
    let mut receipt_dir = None;
    let action = match (restore, more) {
        (false, []) => AccountCheckpoint::Backup,
        (false, [flag]) if flag == "--online" => AccountCheckpoint::OnlineBackup,
        (false, [flag, args @ ..]) if flag == "--publish" => {
            let args = match args {
                [options @ .., option, path] if option == "--receipt-dir" => {
                    receipt_dir = Some(Path::new(path));
                    options
                }
                _ => args,
            };
            repository = backup_repository(args, ACCOUNT_RECOVERY_USAGE)?;
            AccountCheckpoint::Publish(&repository)
        }
        (true, [flag, point]) if flag == "--point" => AccountCheckpoint::Restore(id(point)?),
        _ => return Err(ACCOUNT_RECOVERY_USAGE),
    };
    let receipt = account_checkpoint(id(installation)?, Path::new(dir), action).await?;
    if let Some(directory) = receipt_dir {
        return receipt.save_receipt(directory, Path::new(dir));
    }
    println!(
        "{}",
        serde_json::to_string(&receipt).map_err(|_| "cannot encode account recovery receipt")?
    );
    Ok(())
}

const LEDGER_USAGE: &str = "archive-ledger | verify-ledger --installation UUID --workspace UUID --snapshot UUID --key-file PRIVATE_FILE --archive-dir DIR [--operation UUID (verify only)]";

async fn ledger_command(export: bool, args: &[std::ffi::OsString]) -> Result<(), &'static str> {
    let [
        a,
        installation,
        b,
        workspace,
        c,
        snapshot,
        d,
        key,
        e,
        dir,
        more @ ..,
    ] = args
    else {
        return Err(LEDGER_USAGE);
    };
    if a != "--installation"
        || b != "--workspace"
        || c != "--snapshot"
        || d != "--key-file"
        || e != "--archive-dir"
    {
        return Err(LEDGER_USAGE);
    }
    let id = |arg: &std::ffi::OsString| {
        arg.to_str()
            .and_then(|s| s.parse().ok())
            .ok_or(LEDGER_USAGE)
    };
    let scope = zenith_relay_hosted::ledger_archive::Scope {
        installation: id(installation)?,
        workspace: id(workspace)?,
        snapshot: id(snapshot)?,
    };
    let (key, dir) = (Path::new(key), Path::new(dir));
    let totals = match (export, more) {
        (true, []) => {
            let config = config::Config::load()?;
            let pool = db::connect(&config, &config::database_url()?).await?;
            scope
                .export(&pool, &config.server.public_origin, key, dir)
                .await?
        }
        (false, []) => scope.verify(key, dir)?,
        (false, [flag, operation]) if flag == "--operation" => scope
            .lookup(key, dir, id(operation)?)?
            .ok_or("operation not present in this ledger snapshot")?,
        _ => return Err(LEDGER_USAGE),
    };
    println!(
        "{}",
        serde_json::to_string(&totals).map_err(|_| "cannot encode ledger totals")?
    );
    Ok(())
}

async fn separate_vault(c: &config::Config, dir: &Path) -> Result<Vault, &'static str> {
    let pool = db::connect(c, &config::role_url(VAULT_DATABASE_URL_FILE)?).await?;
    open_vault(&pool, c, dir).await
}

async fn monitor_backups(
    bind: SocketAddr,
    id: uuid::Uuid,
    repo: backup_monitor::Repository,
    replica: Option<zenith_relay_hosted::auth::AccountReplica>,
) -> Result<(), &'static str> {
    let mut c = config::Config::load()?;
    if bind == c.server.bind {
        return Err("backup monitor requires its own listener");
    }
    c.database.max_connections = 1;
    let pool = db::connect(
        &c,
        &config::role_url("ZENITH_RELAY_HOSTED_BACKUP_MONITOR_DATABASE_URL_FILE")?,
    )
    .await?;
    let (app, poll) =
        backup_monitor::start(pool.clone(), c.server.public_origin, id, repo, replica)?;
    let result = tokio::select! {
        result = listen(bind, app) => result,
        never = poll => match never {},
    };
    pool.close().await;
    result
}

const CONTROL_DRAIN: Duration = Duration::from_secs(60);

async fn serve(
    c: config::Config,
    pool: &sqlx::PgPool,
    web: Option<&Path>,
    slot: Option<SocketAddr>,
) -> Result<(), &'static str> {
    let origin = c.server.public_origin.clone();
    db::check_runtime(pool, &origin).await?;
    db::check_account_supply(pool, &origin, c.server.account_supply_port).await?;
    #[cfg(feature = "local-account-workspace")]
    let local_accounts = std::env::var_os("RELAY_HOSTED_LOCAL_ACCOUNTS_DIR");
    #[cfg(feature = "local-account-workspace")]
    let local_workspace = local_accounts.is_some();
    #[cfg(feature = "local-account-workspace")]
    let local_sessions = local_accounts.is_some()
        && std::env::var_os("ZENITH_RELAY_HOSTED_BROWSER_KEY_FILE").is_some();
    #[cfg(not(feature = "local-account-workspace"))]
    let local_sessions = false;
    let sessions = if slot.is_some() || local_sessions {
        Some(zenith_relay_hosted::auth::BrowserSessionKeys::load(
            &origin,
            web.ok_or("persistent browser sessions require the matching website")?,
        )?)
    } else {
        None
    };
    let control = if slot.is_none() {
        Some(db::ControlLease::acquire(pool).await?)
    } else {
        None
    };
    let mut admin =
        zenith_relay_hosted::auth::Admin::configured_with_sessions(&c, web, sessions.as_ref())?;
    if c.server.account_supply_port.is_some() {
        let dir = env::var_os("ZENITH_RELAY_HOSTED_ACCOUNTS_DIR")
            .ok_or("private server account directory required")?;
        admin
            .as_mut()
            .ok_or("server accounts require owner authentication")?
            .enable_server_accounts(&c, web, Path::new(&dir), pool)
            .await?;
    }
    #[cfg(feature = "local-account-workspace")]
    if let Some(dir) = local_accounts {
        let admin = admin
            .as_mut()
            .ok_or("local accounts require owner authentication")?;
        if control.is_none() {
            return Err("local accounts are not available in control slots");
        }
        zenith_relay_hosted::auth::check_local_account_origin(&c)?;
        let proxy_vault = match env::var_os("RELAY_HOSTED_LOCAL_PROXY_VAULT_DIR") {
            Some(vault) => Some(separate_vault(&c, Path::new(&vault)).await?),
            None => None,
        };
        if let Some(port) = env::var_os("RELAY_HOSTED_LOCAL_SUPPLY_PORT") {
            let port = port
                .to_str()
                .and_then(|s| s.parse::<u16>().ok())
                .ok_or("a dedicated local account supply port is required")?;
            let vault = proxy_vault.ok_or("account supply requires the local vault")?;
            admin
                .enable_local_account_supply(&c, web, Path::new(&dir), vault, pool, port)
                .await?;
        } else {
            admin
                .enable_local_accounts(&c, web, Path::new(&dir), proxy_vault, pool)
                .await?;
        }
    }
    if let Some(admin) = &mut admin
        && let Some(dir) = env::var_os("ZENITH_RELAY_HOSTED_REFERENCE_CACHE_DIR")
            .or_else(|| slot.and_then(|_| env::var_os("CACHE_DIRECTORY")))
    {
        admin.enable_model_reference(Path::new(&dir));
    }
    let customer = zenith_relay_hosted::identity::Customer::configured_with_sessions(
        &c,
        pool,
        web,
        sessions.as_ref(),
    )
    .await?;
    #[cfg(feature = "local-account-workspace")]
    let customer = match (local_workspace, customer) {
        (true, None) => Some(zenith_relay_hosted::identity::Customer::configured_local(
            &c,
            web,
            sessions.as_ref(),
        )?),
        (true, Some(customer)) => {
            zenith_relay_hosted::identity::Customer::release_local_binding(pool, &origin).await?;
            Some(customer)
        }
        (_, customer) => customer,
    };
    let app = http::router(
        http::StateData {
            auth: admin,
            customer,
            pool: pool.clone(),
            origin: c.server.public_origin,
            logo: c.branding.load_logo(),
            display_name: c.branding.name,
            landing_activity: c.server.landing_activity,
            policies: c.policies,
            public_pricing: c.public_pricing,
            capture: c.diagnostics.limits(),
        },
        web,
    )?;
    let listener = bind_listener(slot.unwrap_or(c.server.bind)).await?;
    if let Some(mut lease) = control {
        if sessions.is_none() {
            lease.reset_owner_sessions(&origin).await?;
        }
        tokio::select! {
            result = serve_bound(listener, app) => result,
            reason = operations::run_control_jobs(pool, &origin, &mut lease) => Err(reason),
        }
    } else {
        let app = zenith_relay_hosted::auth::BrowserCutover::load()?.protect(app);
        tokio::select! {
            result = serve_until(listener, app, shutdown(), CONTROL_DRAIN, None) => result,
            never = operations::run_slot_jobs(pool, &origin) => match never {},
        }
    }
}

async fn listen(bind: SocketAddr, app: axum::Router) -> Result<(), &'static str> {
    serve_bound(bind_listener(bind).await?, app).await
}

fn loopback(value: &std::ffi::OsStr) -> Result<SocketAddr, &'static str> {
    const ERROR: &str = "listener requires loopback and an explicit port";
    let bind: SocketAddr = value.to_str().and_then(|v| v.parse().ok()).ok_or(ERROR)?;
    if !bind.ip().is_loopback() || bind.port() == 0 {
        return Err(ERROR);
    }
    Ok(bind)
}

async fn bind_listener(bind: SocketAddr) -> Result<TcpListener, &'static str> {
    TcpListener::bind(bind)
        .await
        .map_err(|_| "cannot bind listener")
}

async fn serve_bound(listener: TcpListener, app: axum::Router) -> Result<(), &'static str> {
    serve_until(listener, app, shutdown(), Duration::from_secs(5), None).await
}

async fn serve_until(
    listener: TcpListener,
    app: axum::Router,
    stop_requested: impl Future<Output = ()>,
    grace: Duration,
    drain: Option<&inference::TextDrain>,
) -> Result<(), &'static str> {
    let address = listener
        .local_addr()
        .map_err(|_| "cannot read listener address")?;
    eprintln!("relay-hosted: listening on {address}");
    let (stop, signal) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = signal.await;
        })
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        result = &mut server => result,
        () = stop_requested => {
            if let Some(drain) = drain {
                drain.begin();
            }
            let _ = stop.send(());
            tokio::time::timeout(grace, async {
                server.await?;
                if let Some(drain) = drain {
                    drain.wait().await;
                }
                Ok(())
            })
            .await
            .map_err(|_| "shutdown drain timed out")?
        }
    }
    .map_err(|_| "HTTP server stopped unexpectedly")?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod shutdown_tests;
