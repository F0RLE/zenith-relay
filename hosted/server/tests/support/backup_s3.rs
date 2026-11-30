use super::{Cluster, POINT, fixture_files, grants, path_text, pg_conf, private_file, quoted};
use crate::support::{Process, port};
use reqwest::{Certificate, Client};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

const STANZA: &str = "relay-drill";
const MONITOR: &str = "fixture_backup_monitor";
const WRITER_CONFIG: &str = "pgbackrest.conf";
const READER_CONFIG: &str = "pgbackrest-read.conf";

pub(super) async fn grant_monitor(source: &Cluster, admin: &sqlx::PgPool) {
    source.create_logins(admin, &[MONITOR]).await;
    grants(
        admin,
        include_str!("../../backup-monitor-grants.sql"),
        ":\"backup_monitor_role\"",
        MONITOR,
    )
    .await;
}

pub(super) async fn await_pending(admin: &sqlx::PgPool, wal: &str) {
    timeout(Duration::from_secs(15), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_ls_archive_statusdir() WHERE name=$1 || '.ready')",
        )
        .bind(wal)
        .fetch_one(admin)
        .await
        .unwrap()
        {
            sleep(Duration::from_millis(80)).await;
        }
    })
    .await
    .expect("WAL segment was not queued after the repository became unavailable");
}

pub(super) struct Repository {
    store: Option<Process>,
    root: tempfile::TempDir,
    pgbackrest: PathBuf,
    minio: PathBuf,
    port: u16,
    console_port: u16,
    writer: Credentials,
    reader: Credentials,
    cipher: String,
    client: Client,
}

struct Credentials {
    access: String,
    secret: String,
}

impl Credentials {
    fn generate() -> Self {
        Self {
            access: Uuid::new_v4().simple().to_string(),
            secret: Uuid::new_v4().simple().to_string(),
        }
    }
}

fn binary(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
    assert!(
        path.is_absolute() && path.is_file(),
        "{name} needs an absolute executable path"
    );
    path
}

async fn run(command: Command, label: &str) -> String {
    let result = timeout(
        Duration::from_secs(150),
        tokio::process::Command::from(command)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .unwrap_or_else(|_| panic!("{label} timed out"))
    .unwrap_or_else(|error| panic!("{label} could not start: {error}"));
    assert!(
        result.status.success(),
        "{label} failed ({}):\n{}\n{}",
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
    String::from_utf8(result.stdout).unwrap()
}

async fn configure_tls(root: &Path) -> PathBuf {
    let ca = root.join("ca.crt");
    let ca_key = root.join("ca.key");
    let mut openssl = Command::new("openssl");
    openssl
        .args([
            "req",
            "-new",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-noenc",
            "-subj",
            "/CN=Relay S3 Fixture CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-days",
            "1",
            "-keyout",
        ])
        .arg(&ca_key)
        .arg("-out")
        .arg(&ca);
    run(openssl, "create fixture TLS CA").await;
    let csr = root.join("s3.csr");
    let mut openssl = Command::new("openssl");
    openssl
        .args([
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-noenc",
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost,IP:127.0.0.1",
            "-keyout",
        ])
        .arg(root.join("private.key"))
        .arg("-out")
        .arg(&csr);
    run(openssl, "create fixture TLS request").await;
    let mut openssl = Command::new("openssl");
    openssl
        .args(["x509", "-req", "-in"])
        .arg(&csr)
        .arg("-CA")
        .arg(&ca)
        .arg("-CAkey")
        .arg(&ca_key)
        .args(["-copy_extensions", "copy", "-days", "1", "-out"])
        .arg(root.join("public.crt"));
    run(openssl, "sign fixture TLS certificate").await;
    ca
}

impl Repository {
    pub(super) async fn new() -> Self {
        let root = fixture_files::private_root();
        let ca = configure_tls(root.path()).await;
        let trust = root.path().join("client/certs/CAs");
        fs::create_dir_all(&trust).unwrap();
        fs::copy(&ca, trust.join("fixture.crt")).unwrap();
        let client = Client::builder()
            .https_only(true)
            .tls_certs_only([Certificate::from_pem(&fs::read(ca).unwrap()).unwrap()])
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let address = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut repo = Self {
            store: None,
            root,
            pgbackrest: binary("RELAY_TEST_PGBACKREST"),
            minio: binary("RELAY_TEST_MINIO"),
            port: address.local_addr().unwrap().port(),
            console_port: port(),
            writer: Credentials::generate(),
            reader: Credentials::generate(),
            cipher: Uuid::new_v4().simple().to_string(),
            client,
        };
        drop(address);
        repo.start().await;
        repo.prepare_bucket().await;
        repo
    }

    fn admin_client(&self) -> Command {
        let mut client = Command::new(binary("RELAY_TEST_MINIO_CLIENT"));
        client
            .env_clear()
            .env("HOME", self.root.path())
            .env(
                "MC_HOST_drill",
                format!(
                    "https://{}:{}@127.0.0.1:{}",
                    self.writer.access, self.writer.secret, self.port
                ),
            )
            .arg("--config-dir")
            .arg(self.root.path().join("client"));
        client
    }

    async fn prepare_bucket(&self) {
        let mut client = self.admin_client();
        client.args(["mb", "drill/relay-backups"]);
        run(client, "create disposable S3 bucket").await;
        let policy = self.root.path().join("read-policy.json");
        private_file(
            &policy,
            br#"{
                "Version": "2012-10-17",
                "Statement": [
                    {"Effect":"Allow","Action":["s3:GetBucketLocation","s3:ListBucket"],
                     "Resource":["arn:aws:s3:::relay-backups"]},
                    {"Effect":"Allow","Action":["s3:GetObject"],
                     "Resource":["arn:aws:s3:::relay-backups/relay-drill/*"]}
                ]
            }"#,
        );
        let mut client = self.admin_client();
        client
            .args(["admin", "policy", "create", "drill", "relay-reader"])
            .arg(&policy);
        run(client, "install fixture read-only storage policy").await;
        let mut client = self.admin_client();
        client.args([
            "admin",
            "user",
            "add",
            "drill",
            &self.reader.access,
            &self.reader.secret,
        ]);
        run(client, "create fixture read-only storage identity").await;
        let mut client = self.admin_client();
        client.args([
            "admin",
            "policy",
            "attach",
            "drill",
            "relay-reader",
            "--user",
            &self.reader.access,
        ]);
        run(client, "attach fixture read-only storage policy").await;
    }

    pub(super) async fn start(&mut self) {
        assert!(self.store.is_none());
        let addr = format!("127.0.0.1:{}", self.port);
        let mut child = Process(
            Command::new(&self.minio)
                .env_clear()
                .env("HOME", self.root.path())
                .env("MINIO_ROOT_USER", &self.writer.access)
                .env("MINIO_ROOT_PASSWORD", &self.writer.secret)
                .env("MINIO_BROWSER", "off")
                .arg("--certs-dir")
                .arg(self.root.path())
                .args(["server", "--address", &addr, "--console-address"])
                .arg(format!("127.0.0.1:{}", self.console_port))
                .arg(self.root.path().join("objects"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start fixture S3"),
        );
        timeout(Duration::from_secs(20), async {
            loop {
                assert!(child.0.try_wait().unwrap().is_none(), "fixture S3 exited");
                if self
                    .client
                    .get(format!("https://{addr}/minio/health/ready"))
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    break;
                }
                sleep(Duration::from_millis(80)).await;
            }
        })
        .await
        .expect("fixture S3 did not become ready over verified TLS");
        self.store = Some(child);
    }

    pub(super) fn stop(&mut self) {
        drop(self.store.take().unwrap());
    }

    fn write_config(&self, cluster: &Cluster, name: &str, credentials: &Credentials) {
        let spool = cluster.temp.path().join("pgbackrest-spool");
        fs::create_dir_all(&spool).unwrap();
        private_file(
            &cluster.temp.path().join(name),
            format!(
                "[{STANZA}]\npg1-path={}\npg1-port={}\npg1-socket-path={}\npg1-user=fixture_boot\n\
                 [global]\nrepo1-type=s3\nrepo1-s3-endpoint=localhost:{}\n\
                 repo1-s3-bucket=relay-backups\nrepo1-s3-region=us-east-1\nrepo1-s3-uri-style=path\n\
                 repo1-path=/relay-drill\nrepo1-storage-verify-tls=y\nrepo1-storage-ca-file={}\n\
                 repo1-s3-key={}\nrepo1-s3-key-secret={}\nrepo1-cipher-type=aes-256-cbc\nrepo1-cipher-pass={}\n\
                 repo1-retention-full=2\narchive-async=n\narchive-check=y\narchive-timeout=60\n\
                 start-fast=y\nio-timeout=3\nlog-level-file=off\nlock-path={}\nspool-path={}\n",
                path_text(&cluster.data()),
                cluster.pg_port,
                path_text(cluster.temp.path()),
                self.port,
                path_text(&self.root.path().join("ca.crt")),
                credentials.access,
                credentials.secret,
                self.cipher,
                path_text(self.root.path()),
                path_text(&spool)
            ).as_bytes(),
        );
    }

    fn command(&self, cluster: &Cluster, config: &str) -> Command {
        let mut cmd = Command::new(&self.pgbackrest);
        cmd.env_clear()
            .env("PGPASSWORD", &cluster.password)
            .arg(format!(
                "--config={}",
                path_text(&cluster.temp.path().join(config))
            ))
            .arg(format!("--stanza={STANZA}"))
            .arg("--log-level-console=warn");
        cmd
    }

    pub(super) async fn configure(&self, source: &Cluster) {
        source.stop();
        self.write_config(source, WRITER_CONFIG, &self.writer);
        self.write_config(source, READER_CONFIG, &self.reader);
        let push = format!(
            "'{}' '--config={}' --stanza={STANZA} archive-push '%p'",
            path_text(&self.pgbackrest),
            path_text(&source.temp.path().join(WRITER_CONFIG)),
        );
        pg_conf(
            source,
            &format!(
                "wal_level='replica'\narchive_mode='on'\narchive_command={}\nunix_socket_directories={}",
                quoted(&push),
                quoted(&path_text(source.temp.path())),
            ),
        );
        source.start_with_configured_socket();
        let mut cmd = self.command(source, WRITER_CONFIG);
        cmd.arg("stanza-create");
        run(cmd, "create pgBackRest stanza").await;
        let mut cmd = self.command(source, WRITER_CONFIG);
        cmd.arg("check");
        run(cmd, "check pgBackRest archiving").await;
    }

    pub(super) async fn backup(&self, source: &Cluster) -> String {
        let mut cmd = self.command(source, WRITER_CONFIG);
        cmd.args(["--repo=1", "--type=full", "backup"]);
        run(cmd, "pgBackRest full backup").await;
        let mut cmd = self.command(source, READER_CONFIG);
        cmd.args(["--repo=1", "--output=json", "info"]);
        let info: Value = serde_json::from_str(&run(cmd, "pgBackRest backup label").await).unwrap();
        assert_eq!(info[0]["status"]["code"], 0);
        let backups = info[0]["backup"].as_array().unwrap();
        assert_eq!(backups.len(), 1, "expected one disposable full backup");
        backups[0]["label"].as_str().unwrap().to_owned()
    }

    pub(super) async fn restore(&self, target: &Cluster, label: &str) {
        assert!(
            !target.data().exists(),
            "restore into a fresh data directory"
        );
        self.write_config(target, READER_CONFIG, &self.reader);
        let mut cmd = self.command(target, READER_CONFIG);
        cmd.arg(format!("--set={label}"))
            .arg(format!("--target={POINT}"))
            .args([
                "--repo=1",
                "--type=name",
                "--target-action=promote",
                "--target-timeline=1",
                "restore",
            ]);
        run(cmd, "pgBackRest named-point restore").await;
        assert!(target.data().join("recovery.signal").is_file());
    }

    pub(super) async fn assert_delivery(
        &self,
        source: &Cluster,
        config: &Path,
        installation: Uuid,
        healthy: bool,
    ) {
        let bind = format!("127.0.0.1:{}", port());
        let mut cmd = source.cli(MONITOR, config);
        cmd.env_remove("ZENITH_RELAY_HOSTED_DATABASE_URL_FILE")
            .env(
                "ZENITH_RELAY_HOSTED_BACKUP_MONITOR_DATABASE_URL_FILE",
                source.temp.path().join(MONITOR),
            )
            .args([
                "monitor-backups",
                "--bind",
                &bind,
                "--installation",
                &installation.to_string(),
                "--pgbackrest",
                self.pgbackrest.to_str().unwrap(),
                "--repo-config",
            ])
            .arg(source.temp.path().join(READER_CONFIG))
            .args(["--stanza", STANZA, "--repo", "1"])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        let mut child = Process(cmd.spawn().expect("start real backup delivery monitor"));
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let sample = timeout(Duration::from_secs(16), async {
            loop {
                assert!(
                    child.0.try_wait().unwrap().is_none(),
                    "backup monitor exited"
                );
                if let Ok(response) = client.get(format!("http://{bind}/metrics")).send().await
                    && response.status().is_success()
                    && let Ok(body) = response.text().await
                    && metric(&body, "wal_oldest_pending").is_some()
                {
                    break body;
                }
                sleep(Duration::from_millis(60)).await;
            }
        })
        .await
        .expect("no primary delivery sample");
        if healthy {
            assert!(
                metric(&sample, "backup_completed").is_some_and(|t| t > 0),
                "{sample}"
            );
            assert!(
                metric(&sample, "wal_archived").is_some_and(|t| t > 0),
                "{sample}"
            );
            assert_eq!(metric(&sample, "wal_oldest_pending"), Some(0), "{sample}");
        } else {
            assert_eq!(metric(&sample, "backup_completed"), None, "{sample}");
            assert_eq!(metric(&sample, "wal_archived"), None, "{sample}");
            assert!(
                metric(&sample, "wal_oldest_pending").unwrap() > 0,
                "{sample}"
            );
        }
    }
}

fn metric(body: &str, name: &str) -> Option<u64> {
    let name = format!("relay_hosted_{name}_timestamp_seconds ");
    body.lines()
        .find_map(|line| line.strip_prefix(&name))
        .map(|value| value.parse().unwrap())
}
