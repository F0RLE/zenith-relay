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
// One WAL directory spans 4 GiB of LSNs, at most 4096 one-MiB segments.
const LIST_LIMIT: u64 = 1024 * 1024;
// Bound even a bogus repository listing. A WAL segment can be up to 1 GiB
// before framing/compression; no object is buffered in memory or on disk.
const OBJECT_LIMIT: u64 = 1_100 * 1024 * 1024;

pub struct Repository {
    program: PathBuf,
    config: OsString,
    stanza: String,
    repo: u16,
}

impl Repository {
    pub fn new(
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
        cmd.args(["--output=json", "info"]);
        let stanzas = command_json(&mut cmd, INFO_LIMIT).await?;
        select_info(stanzas, &self.stanza, self.repo, db)
    }

    pub(super) async fn has_manifest(&self, label: &str) -> bool {
        let path = format!("backup/{}/{label}/backup.manifest", self.stanza);
        let Some(files) = self.list(&path).await else {
            return false;
        };
        let Some(entry) = files.get(".") else {
            return false;
        };
        files.len() == 1 && self.readable(&path, entry).await
    }

    pub(super) async fn segment_time(
        &self,
        archive_id: &str,
        base: Option<BackupPoint<'_>>,
        wal: &str,
        segment_bytes: i64,
        now: u64,
    ) -> Option<i64> {
        // Before the first backup, delivery can still be observed independently.
        // Once a base exists, a newer segment must not hide a hole after it.
        let first = base.map_or(wal, |b| b.start);
        let last = base.map_or(wal, |b| b.stop);
        let range = WalRange::new(first, last, wal, segment_bytes)?;
        for (prefix, low, high) in range.directories() {
            let path = format!("archive/{}/{archive_id}/{prefix}", self.stanza);
            let files = self.list(&path).await?;
            let (name, entry, at) = listed(&files, &prefix, low, high, now)?;
            if prefix == wal[..16] {
                return self
                    .readable(&format!("{path}/{name}"), entry)
                    .await
                    .then_some(at);
            }
        }
        None
    }

    // A list-only credential can see the right object and still be unable
    // to retrieve it. Read the stored bytes, never decrypted WAL or secrets.
    async fn readable(&self, path: &str, entry: &Entry) -> bool {
        let Some(size) = entry.size.filter(|&n| n <= OBJECT_LIMIT && entry.is_file()) else {
            return false;
        };
        let mut cmd = self.command();
        cmd.args(["--raw", "repo-get", path]);
        time::timeout(COMMAND_TIMEOUT, async {
            let mut child = cmd.spawn().ok()?;
            let mut stream = child.stdout.take()?.take(size + 1);
            let count = tokio::io::copy(&mut stream, &mut tokio::io::sink())
                .await
                .ok()?;
            (count == size && child.wait().await.ok()?.success()).then_some(())
        })
        .await
        .is_ok_and(|result| result.is_some())
    }

    async fn list(&self, path: &str) -> Option<Listing> {
        let mut cmd = self.command();
        // repo-ls is non-recursive by default; pgBackRest rejects --no-recurse.
        cmd.args(["--output=json", "repo-ls", path]);
        command_json(&mut cmd, LIST_LIMIT).await
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.env_clear()
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .arg(&self.config)
            .arg(format!("--repo={}", self.repo))
            .arg(format!("--stanza={}", self.stanza))
            .args([
                "--log-level-console=off",
                "--log-level-stderr=off",
                "--log-level-file=off",
            ]);
        cmd
    }
}

fn private_file(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && crate::file_mode::owner_only(&metadata))
}

async fn command_json<T: DeserializeOwned>(cmd: &mut Command, limit: u64) -> Option<T> {
    let output = time::timeout(COMMAND_TIMEOUT, async {
        let mut child = cmd.spawn().ok()?;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BackupPoint<'a> {
    pub label: &'a str,
    pub at: u64,
    pub start: &'a str,
    pub stop: &'a str,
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

    pub(super) fn backup(&self, now: u64, timeline: &str) -> Option<BackupPoint<'_>> {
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
            .and_then(|backup| {
                Some(BackupPoint {
                    label: &backup.label,
                    at: backup.timestamp.stop,
                    start: backup.archive.start.as_deref()?,
                    stop: backup.archive.stop.as_deref()?,
                })
            })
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
    timeline.len() == 8 && wal.len() == 24 && wal.starts_with(timeline) && wal_hex(wal)
}

fn wal_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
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

pub(super) struct WalRange<'a> {
    timeline: &'a str,
    first: (u32, u32),
    last: (u32, u32),
    per_log: u32,
}

impl<'a> WalRange<'a> {
    pub(super) fn new(start: &str, stop: &str, wal: &'a str, bytes: i64) -> Option<Self> {
        let timeline = wal.get(..8)?;
        let bytes = u64::try_from(bytes).ok()?;
        if !bytes.is_power_of_two() || !(1 << 20..=1 << 30).contains(&bytes) {
            return None;
        }
        let per_log = ((1_u64 << 32) / bytes) as u32;
        let position = |value: &str| {
            if !on_timeline(value, timeline) {
                return None;
            }
            let log = u32::from_str_radix(&value[8..16], 16).ok()?;
            let segment = u32::from_str_radix(&value[16..], 16).ok()?;
            (segment < per_log).then_some((log, segment))
        };
        let (first, end, last) = (position(start)?, position(stop)?, position(wal)?);
        (first <= end && end <= last).then_some(Self {
            timeline,
            first,
            last,
            per_log,
        })
    }

    pub(super) fn directories(&self) -> impl Iterator<Item = (String, u32, u32)> {
        (self.first.0..=self.last.0).map(|log| {
            let low = if log == self.first.0 { self.first.1 } else { 0 };
            let high = if log == self.last.0 {
                self.last.1
            } else {
                self.per_log - 1
            };
            (format!("{}{:08X}", self.timeline, log), low, high)
        })
    }
}

// Scan the directory once; unrelated partial files and other timelines do not
// count. Conflicting digests for the same required segment are ambiguous.
pub(super) fn listed<'a>(
    files: &'a Listing,
    prefix: &str,
    low: u32,
    high: u32,
    now: u64,
) -> Option<(&'a str, &'a Entry, i64)> {
    let mut seen = vec![false; (high - low + 1) as usize];
    let mut newest = None;
    for (name, entry) in files {
        let Some((number, rest)) = name.strip_prefix(prefix).and_then(|s| s.split_once('-')) else {
            continue;
        };
        if number.len() != 8 || !wal_hex(number) {
            continue;
        }
        let index = u32::from_str_radix(number, 16).ok()?;
        if !(low..=high).contains(&index) {
            continue;
        }
        let (digest, extension) = rest.split_at_checked(40)?;
        if !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || !matches!(extension, "" | ".bz2" | ".gz" | ".lz4" | ".zst")
            || !entry.is_file()
            || entry.size? > OBJECT_LIMIT
            || std::mem::replace(&mut seen[(index - low) as usize], true)
        {
            return None;
        }
        let at = entry.time?;
        super::epoch(at, now)?;
        if index == high {
            newest = Some((name.as_str(), entry, at));
        }
    }
    newest.filter(|_| seen.into_iter().all(|item| item))
}
