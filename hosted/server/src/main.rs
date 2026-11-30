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
    const USAGE: &str = "usage: migrate | upgrade-check | import-catalog-publishers --file PATH | restore-fence --installation UUID --operation UUID | export-customer-access --installation UUID | restore-customer-access --installation UUID --operation UUID --receipts PRIVATE_FILE | serve [--web-dist PATH] | setup-owner --web-dist PATH --code-dir PRIVATE_DIR | recover-owner --installation UUID --operation UUID --web-dist PATH --code-dir PRIVATE_DIR | vault-check --vault-dir PRIVATE_DIR | seed-vault-recovery --installation UUID --vault-dir PRIVATE_DIR | backup-vault --installation UUID --vault-dir PRIVATE_DIR --backup-dir NEW_DIR | restore-vault --installation UUID --vault-dir NEW_DIR | verify-restored-vault --installation UUID --vault-dir PRIVATE_DIR | vault-add --source UUID --purpose provider|proxy --secret-file PRIVATE_FILE --vault-dir PRIVATE_DIR | vault-provision --operation UUID --source UUID --provider-file PRIVATE_FILE (--direct | --proxy-file PRIVATE_FILE) --vault-dir PRIVATE_DIR | serve-transfers --bind LOOPBACK:PORT --vault-dir PRIVATE_DIR | qualify-text --print-scope | qualify-text --profile PATH --vault-dir PRIVATE_DIR | qualify-text --watch --vault-dir PRIVATE_DIR | serve-text --bind LOOPBACK:PORT --vault-dir PRIVATE_DIR | reconcile-text | collect-model-status --prometheus LOOPBACK:PORT | monitor-backups --bind LOOPBACK:PORT --installation UUID --pgbackrest PATH --repo-config PRIVATE_FILE --stanza NAME --repo NUMBER";
    enum VaultRecovery<'a> {
        Seed,
        Copy(&'a Path),
        Restore,
        Verify,
    }
    enum Action<'a> {
        Migrate,
        UpgradeCheck {
            exact: bool,
        },
        ImportPublishers(&'a Path),
        RestoreFence(uuid::Uuid, uuid::Uuid),
        ExportCustomerAccess(uuid::Uuid),
        RestoreCustomerAccess(uuid::Uuid, uuid::Uuid, &'a Path),
        Serve(Option<&'a Path>, Option<SocketAddr>),
        Owner(setup::OwnerOperation, &'a Path, &'a Path),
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
        WatchChecks(&'a Path),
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
            println!("upgrade-check --exact: reject any pending migrations (rolling updates).");
            println!("serve-text: text and image API (one loopback port per worker).");
            println!("\n{USAGE}");
            println!(
                "Images: publish-image --profile PATH --vault-dir PRIVATE_DIR | withdraw-image --offer UUID | record-image-cost --attempt UUID --micro-usd AMOUNT"
            );
            return Ok(());
        }
        [op] if op == "migrate" => Action::Migrate,
        [op] if op == "upgrade-check" => Action::UpgradeCheck { exact: false },
        [op, flag] if op == "upgrade-check" && flag == "--exact" => {
            Action::UpgradeCheck { exact: true }
        }
        [
            op,
            bind_flag,
            bind,
            id_flag,
            installation,
            program_flag,
            program,
            config_flag,
            repo_config,
            stanza_flag,
            stanza,
            repo_flag,
            repo,
        ] if op == "monitor-backups"
            && bind_flag == "--bind"
            && id_flag == "--installation"
            && program_flag == "--pgbackrest"
            && config_flag == "--repo-config"
            && stanza_flag == "--stanza"
            && repo_flag == "--repo" =>
        {
            let bind: SocketAddr = bind.to_str().and_then(|v| v.parse().ok()).ok_or(USAGE)?;
            if !bind.ip().is_loopback() || bind.port() == 0 {
                return Err("backup monitor requires loopback and an explicit port");
            }
            let id = installation
                .to_str()
                .and_then(|v| v.parse().ok())
                .ok_or(USAGE)?;
            let repo = repo.to_str().and_then(|v| v.parse().ok()).ok_or(USAGE)?;
            return monitor_backups(
                bind,
                id,
                Path::new(program),
                Path::new(repo_config),
                stanza.to_str().ok_or(USAGE)?,
                repo,
            )
            .await;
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
        [op, flag, file] if op == "import-catalog-publishers" && flag == "--file" => {
            Action::ImportPublishers(Path::new(file))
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
            if op == "qualify-text" && watch == "--watch" && flag == "--vault-dir" =>
        {
            Action::WatchChecks(Path::new(dir))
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
            if op == "record-image-cost" && flag == "--attempt" && amount_flag == "--micro-usd" =>
        {
            let attempt = attempt.to_str().and_then(|v| v.parse().ok()).ok_or(USAGE)?;
            let amount = amount
                .to_str()
                .and_then(|v| v.parse().ok())
                .filter(|v| *v >= 0)
                .ok_or(USAGE)?;
            Action::RecordImageCost(attempt, amount)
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
    let pool = db::connect(&c, &config::database_url()?).await?;
    match action {
        Action::Migrate => db::migrate(&pool, &c.server.public_origin).await?,
        Action::ImportPublishers(file) => {
            let count = db::import_catalog_publishers(&pool, &c.server.public_origin, file).await?;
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
            inference::check_worker(&pool, &c.server.public_origin).await?;
            let vault = separate_vault(&c, dir).await?;
            let drain = inference::TextDrain::default();
            let grace = Duration::from_secs(c.server.text_drain_seconds);
            let app = inference::router(
                pool.clone(),
                &c.server.public_origin,
                vault,
                c.network.outbound_policy,
                inference::WorkerOptions {
                    capture: c.diagnostics.limits(),
                    websocket_qualification: c.server.text_websocket_qualification,
                    websocket_limits: c.server.text_websocket_limits,
                    drain: drain.clone(),
                },
            )
            .await?;
            let listener = bind_listener(bind).await?;
            tokio::select! {
                result = serve_until(listener, app, shutdown(), grace, Some(&drain)) => result?,
                result = recover(&pool, &c.server.public_origin) => result?,
            }
        }
        Action::Transfers(bind, dir) => {
            let vault = open_vault(&pool, &c, dir).await?;
            let app = transfers::router(&c.server.public_origin, vault).await?;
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
            let scope = qualification::scope(&pool, &c.server.public_origin).await?;
            let vault = separate_vault(&c, dir).await?;
            qualification::check(scope, &vault, profile, &c.network.outbound_policy).await?;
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
        Action::WatchChecks(dir) => {
            if !c.server.web_model_checks {
                return Err("web model checks are disabled");
            }
            let vault = separate_vault(&c, dir).await?;
            tokio::select! {
                result = qualification::watch(&pool, &c.server.public_origin, &vault, &c.network.outbound_policy,
                    &c.server.catalog_refresh_sources) => result?,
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
}
async fn separate_vault(c: &config::Config, dir: &Path) -> Result<Vault, &'static str> {
    let pool = db::connect(
        c,
        &config::role_url("ZENITH_RELAY_HOSTED_VAULT_DATABASE_URL_FILE")?,
    )
    .await?;
    open_vault(&pool, c, dir).await
}

async fn monitor_backups(
    bind: SocketAddr,
    id: uuid::Uuid,
    program: &Path,
    repo_config: &Path,
    stanza: &str,
    repo: u16,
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
    let (app, poll) = backup_monitor::start(
        pool.clone(),
        c.server.public_origin,
        id,
        program,
        repo_config,
        stanza,
        repo,
    )?;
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
    let sessions = if slot.is_some() {
        Some(zenith_relay_hosted::auth::BrowserSessionKeys::load(
            &origin,
            web.ok_or("control slot requires the matching website")?,
        )?)
    } else {
        None
    };
    let control = if slot.is_none() {
        Some(db::ControlLease::acquire(pool).await?)
    } else {
        None
    };
    let app = http::router(
        http::StateData {
            auth: zenith_relay_hosted::auth::Admin::configured_with_sessions(
                &c,
                web,
                sessions.as_ref(),
            )?,
            customer: zenith_relay_hosted::identity::Customer::configured_with_sessions(
                &c,
                pool,
                web,
                sessions.as_ref(),
            )
            .await?,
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
        lease.reset_owner_sessions(&origin).await?;
        tokio::select! {
            result = serve_bound(listener, app) => result,
            reason = control_jobs(pool, &origin, &mut lease) => Err(reason),
        }
    } else {
        let app = zenith_relay_hosted::auth::BrowserCutover::load()?.protect(app);
        tokio::select! {
            result = serve_until(listener, app, shutdown(), CONTROL_DRAIN, None) => result,
            never = slot_jobs(pool, &origin) => match never {},
        }
    }
}

async fn slot_jobs(pool: &sqlx::PgPool, origin: &str) -> ! {
    let mut failed = false;
    loop {
        match db::ControlLease::try_acquire(pool).await {
            Ok(Some(mut lease)) => {
                failed = false;
                eprintln!("relay-hosted: control jobs lease acquired");
                eprintln!(
                    "relay-hosted: {}",
                    control_jobs(pool, origin, &mut lease).await
                );
            }
            Ok(None) => failed = false,
            Err(reason) if !failed => {
                failed = true;
                eprintln!("relay-hosted: {reason}; will retry");
            }
            Err(_) => (),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn control_jobs(
    pool: &sqlx::PgPool,
    origin: &str,
    lease: &mut db::ControlLease,
) -> &'static str {
    tokio::select! {
        reason = lease.wait_lost() => reason,
        never = operations::prune_projections(pool) => match never {},
        never = operations::activate_publications(pool, origin) => match never {},
    }
}

async fn recover(pool: &sqlx::PgPool, origin: &str) -> Result<(), &'static str> {
    let mut reconciliation = operations::Reconciliation::default();
    let mut failed = false;
    loop {
        let missed = match db::check_installation(pool, origin).await {
            Ok(()) => reconciliation.run(pool).await.is_err(),
            Err(db::InstallationError::Unavailable) => true,
            Err(error) => return Err(error.message()),
        };
        if missed && !failed {
            eprintln!("relay-hosted: request reconciliation unavailable; will retry");
        }
        failed = missed;
        tokio::time::sleep(Duration::from_secs(2)).await;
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
