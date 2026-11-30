use super::Primary;
use serde::{Deserialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, time};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
const INFO_LIMIT: u64 = 2 * 1024 * 1024;
const LIST_LIMIT: u64 = 32 * 1024;

pub(super) struct Repository {
    program: PathBuf,
    config: OsString,
    stanza: String,
    repo: u16,
}

impl Repository {
    pub(super) fn new(
        program: &Path,
        config: &Path,
        stanza: &str,
        repo: u16,
    ) -> Result<Self, &'static str> {
        if !program.is_absolute() || !program.is_file() {
            return Err("backup monitor requires an absolute pgBackRest executable path");
        }
        #[cfg(windows)]
        if !program
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
        {
            return Err("backup monitor requires an .exe, not a shell script");
        }
        if !config.is_absolute() || !private_file(config) {
            return Err(
                "backup monitor requires an absolute private pgBackRest configuration path",
            );
        }
        if !(1..=256).contains(&repo)
            || stanza.is_empty()
            || stanza.len() > 64
            || !stanza.as_bytes()[0].is_ascii_alphanumeric()
            || !stanza
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("invalid backup monitor stanza or repository number");
        }
        let mut config_arg = OsString::from("--config=");
        config_arg.push(config);
        Ok(Self {
            program: program.to_owned(),
            config: config_arg,
            stanza: stanza.to_owned(),
            repo,
        })
    }

    pub(super) async fn info(&self, db: &Primary) -> Option<Info> {
        let mut cmd = self.command();
        // Full JSON is the default, including on builds without --detail-level.
        cmd.arg("info");
        let stanzas = command_json(&mut cmd, INFO_LIMIT).await?;
        select_info(stanzas, &self.stanza, self.repo, db)
    }

    pub(super) async fn has_manifest(&self, label: &str) -> bool {
        let path = format!("backup/{}/{label}/backup.manifest", self.stanza);
        self.list(&path, None)
            .await
            .is_some_and(|files| files.len() == 1 && files.get(".").is_some_and(Entry::is_file))
    }

    pub(super) async fn segment_time(&self, archive_id: &str, wal: &str) -> Option<i64> {
        let path = format!("archive/{}/{archive_id}/{}", self.stanza, &wal[..16]);
        let filter = format!("--filter=^{wal}-");
        segment_time(&self.list(&path, Some(&filter)).await?, wal)
    }

    async fn list(&self, path: &str, filter: Option<&str>) -> Option<Listing> {
        let mut cmd = self.command();
        // repo-ls is non-recursive by default; pgBackRest rejects --no-recurse.
        cmd.args(filter).args(["repo-ls", path]);
        command_json(&mut cmd, LIST_LIMIT).await
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.env_clear()
            .arg(&self.config)
            .arg(format!("--repo={}", self.repo))
            .arg(format!("--stanza={}", self.stanza))
            .args([
                "--output=json",
                "--log-level-console=off",
                "--log-level-stderr=off",
                "--log-level-file=off",
            ]);
        cmd
    }
}

fn private_file(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return false;
        }
    }
    metadata.is_file()
}

async fn command_json<T: DeserializeOwned>(cmd: &mut Command, limit: u64) -> Option<T> {
    let output = time::timeout(COMMAND_TIMEOUT, async {
        let mut child = cmd
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut output = Vec::new();
        child
            .stdout
            .take()?
            .take(limit + 1)
            .read_to_end(&mut output)
            .await
            .ok()?;
        if output.len() as u64 > limit || !child.wait().await.ok()?.success() {
            return None;
        }
        Some(output)
    })
    .await
    .ok()??;
    serde_json::from_slice(&output).ok()
}

#[derive(Deserialize)]
struct Status {
    code: u32,
}

#[derive(Deserialize, PartialEq, Eq)]
struct DatabaseRef {
    id: u32,
    #[serde(rename = "repo-key")]
    repo: u16,
}

#[derive(Deserialize)]
struct Database {
    #[serde(flatten)]
    reference: DatabaseRef,
    #[serde(rename = "system-id")]
    system_id: u64,
    version: String,
}

#[derive(Deserialize)]
struct Archive {
    id: String,
    database: DatabaseRef,
}

#[derive(Deserialize)]
struct RepoStatus {
    key: u16,
    status: Status,
}

#[derive(Deserialize)]
pub(super) struct Stanza {
    name: String,
    status: Status,
    repo: Vec<RepoStatus>,
    db: Vec<Database>,
    archive: Vec<Archive>,
    backup: Vec<Backup>,
}

#[derive(Deserialize)]
struct Backup {
    label: String,
    database: DatabaseRef,
    error: Option<bool>,
    archive: BackupWal,
    timestamp: Timestamp,
}

#[derive(Deserialize)]
struct BackupWal {
    start: Option<String>,
    stop: Option<String>,
}

#[derive(Deserialize)]
struct Timestamp {
    start: u64,
    stop: u64,
}

pub(super) struct Info {
    archive_id: String,
    backups: Vec<Backup>,
}

pub(super) fn select_info(
    mut stanzas: Vec<Stanza>,
    stanza: &str,
    repo: u16,
    db: &Primary,
) -> Option<Info> {
    if stanzas.len() != 1 {
        return None;
    }
    let entry = stanzas.pop()?;
    let [selected] = entry.repo.as_slice() else {
        return None;
    };
    // Code 2 means "no valid backups"; the archive can still receive WAL.
    if entry.name != stanza
        || selected.key != repo
        || selected.status.code != entry.status.code
        || !matches!(entry.status.code, 0 | 2)
    {
        return None;
    }
    // pgBackRest info orders database history oldest to newest for a single repo.
    let active = entry.db.last()?;
    let version = db.version.to_string();
    if active.reference.repo != repo
        || active.reference.id == 0
        || active.system_id == 0
        // PostgreSQL exposes these same 64 bits through its signed bigint type.
        || active.system_id != db.system_id.cast_unsigned()
        || active.version != version
        || entry
            .db
            .iter()
            .any(|row| row.reference.repo != repo)
        || entry.db[..entry.db.len() - 1]
            .iter()
            .any(|row| row.reference == active.reference)
    {
        return None;
    }
    let mut archives = entry
        .archive
        .into_iter()
        .filter(|archive| archive.database == active.reference);
    // archive.info history IDs need not equal backup.info history IDs.
    let archive_id = archives
        .next()
        .filter(|archive| {
            archives.next().is_none()
                && archive.id.split_once('-').is_some_and(|(major, id)| {
                    major == version
                        && id
                            .parse::<u32>()
                            .is_ok_and(|n| n > 0 && n.to_string() == id)
                })
        })
        .map(|archive| archive.id)?;
    let backups = if entry.status.code == 0 {
        entry
            .backup
            .into_iter()
            .filter(|backup| backup.database == active.reference)
            .collect()
    } else {
        Vec::new()
    };
    Some(Info {
        archive_id,
        backups,
    })
}

impl Info {
    pub(super) fn archive_id(&self) -> &str {
        &self.archive_id
    }

    pub(super) fn backup(&self, now: u64, timeline: &str) -> Option<(&str, u64)> {
        self.backups
            .iter()
            .filter(|backup| {
                backup.error == Some(false)
                    && backup.timestamp.start > 0
                    && backup.timestamp.start <= backup.timestamp.stop
                    && backup.timestamp.stop <= now
                    && valid_label(&backup.label)
                    && backup
                        .archive
                        .start
                        .as_deref()
                        .zip(backup.archive.stop.as_deref())
                        .is_some_and(|(start, stop)| {
                            on_timeline(start, timeline)
                                && on_timeline(stop, timeline)
                                && start <= stop
                        })
            })
            .max_by_key(|backup| backup.timestamp.stop)
            .map(|backup| (backup.label.as_str(), backup.timestamp.stop))
    }
}

fn valid_label(label: &str) -> bool {
    fn dated(bytes: &[u8], kinds: &[u8]) -> bool {
        bytes.len() == 16
            && bytes[..8].iter().all(u8::is_ascii_digit)
            && bytes[8] == b'-'
            && bytes[9..15].iter().all(u8::is_ascii_digit)
            && kinds.contains(&bytes[15])
    }
    let bytes = label.as_bytes();
    dated(bytes, b"F")
        || (bytes.len() == 33
            && dated(&bytes[..16], b"F")
            && bytes[16] == b'_'
            && dated(&bytes[17..], b"DI"))
}

pub(super) fn on_timeline(wal: &str, timeline: &str) -> bool {
    timeline.len() == 8
        && wal.len() == 24
        && wal.starts_with(timeline)
        && wal.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

#[derive(Deserialize)]
pub(super) struct Entry {
    #[serde(rename = "type")]
    kind: String,
    size: Option<u64>,
    time: Option<i64>,
}

type Listing = HashMap<String, Entry>;

impl Entry {
    fn is_file(&self) -> bool {
        self.kind == "file" && self.size.is_some_and(|size| size > 0)
    }
}

pub(super) fn segment_time(files: &Listing, wal: &str) -> Option<i64> {
    let prefix = format!("{wal}-");
    let mut matches = files.iter().filter_map(|(name, entry)| {
        let (digest, extension) = name.strip_prefix(&prefix)?.split_at_checked(40)?;
        (digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && matches!(extension, "" | ".bz2" | ".gz" | ".lz4" | ".zst"))
        .then_some(entry)
    });
    let entry = matches.next()?;
    if matches.next().is_some() || !entry.is_file() {
        return None;
    }
    entry.time
}
