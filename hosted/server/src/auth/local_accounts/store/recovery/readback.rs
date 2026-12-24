//! The monitor has a trusted receipt and a separate read-only view of the
//! encrypted objects. It never opens the account workspace or obtains its keys.
use super::*;
use std::path::PathBuf;

const RECEIPT_LIMIT: usize = 4096;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Delivery {
    installation: Uuid,
    system_id: i64,
    schema: i64,
    version: String,
    directory: String,
    inventory_sha256: Vec<u8>,
    index_sha256: Vec<u8>,
}

impl Delivery {
    pub(super) fn directory(path: &Path) -> Result<&str> {
        path.file_name()
            .and_then(|s| s.to_str())
            .filter(|name| {
                name.len() <= 255
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
            .ok_or("published account directory name must use ASCII letters, digits, '-' or '_'")
    }

    pub(super) fn new(binding: &Binding, dir: &Path, index_sha256: Vec<u8>) -> Result<Self> {
        Ok(Self {
            installation: binding.installation,
            system_id: binding.system_id,
            schema: binding.schema,
            version: binding.version.clone(),
            directory: Self::directory(dir)?.to_owned(),
            inventory_sha256: binding.frame.clone(),
            index_sha256,
        })
    }
}

impl AccountPoint {
    /// Publish to a separate, operator-controlled channel only after both
    /// encrypted objects and their WAL chain have passed the capture checks.
    pub fn save_receipt(&self, directory: &Path, backup: &Path) -> Result<()> {
        let proof = self.delivery.as_ref().ok_or(INVALID)?;
        let directory = InventoryFiles::private_directory(directory)?;
        let backup = vault::safe_path(backup).map_err(|_| STORAGE)?;
        let archive = backup.parent().ok_or(STORAGE)?;
        if directory.starts_with(archive) || archive.starts_with(&directory) {
            return Err(STORAGE);
        }
        if self.point.is_nil()
            || self.captured_at.is_none()
            || proof.directory != Delivery::directory(&backup)?
        {
            return Err(INVALID);
        }
        let _writer = super::super::lock_file(
            &directory.join("checkpoint.lock"),
            "account receipt publication is in progress",
        )?;
        let file = directory.join("latest-account-checkpoint.json");
        if present(&file)? {
            let bytes = vault::read_private(&file, RECEIPT_LIMIT).map_err(|_| STORAGE)?;
            let previous: AccountPoint = serde_json::from_slice(&bytes).map_err(|_| STORAGE)?;
            let prior = previous.delivery.as_ref().ok_or(INVALID)?;
            if prior.installation != proof.installation
                || prior.system_id != proof.system_id
                || (previous != *self && previous.captured_at >= self.captured_at)
            {
                return Err(INVALID);
            }
        }
        // A crash between the two writes leaves the previous head usable.
        // Only an identical retry may reuse an existing point's receipt.
        let record = directory.join(format!("account-checkpoint-{}.json", self.point));
        let encoded = serde_json::to_vec(self).map_err(|_| INVALID)?;
        let verify = |path: &Path| {
            let bytes = vault::read_private(path, RECEIPT_LIMIT).map_err(|_| STORAGE)?;
            (bytes.as_slice() == encoded).then_some(()).ok_or(INVALID)
        };
        if !present(&record)? {
            write_new(&record, &encoded)?;
        }
        verify(&record)?;
        vault::write_private(&file, &encoded, atomicwrites::AllowOverwrite).map_err(|_| STORAGE)?;
        verify(&file)
    }
}

#[derive(Clone)]
pub struct AccountReplica {
    receipt: PathBuf,
    archive: PathBuf,
}

impl AccountReplica {
    pub fn new(receipt: &Path, archive: &Path) -> Result<Self> {
        if !receipt.is_absolute() || !archive.is_absolute() || receipt.starts_with(archive) {
            return Err("account monitoring requires separate absolute receipt and archive paths");
        }
        Ok(Self {
            receipt: receipt.to_owned(),
            archive: archive.to_owned(),
        })
    }

    pub(crate) async fn read(&self, installation: Uuid, system_id: i64) -> Option<AccountPoint> {
        let source = self.clone();
        tokio::task::spawn_blocking(move || source.verify(installation, system_id))
            .await
            .ok()?
    }

    fn verify(&self, installation: Uuid, system_id: i64) -> Option<AccountPoint> {
        let receipt = vault::safe_path(&self.receipt).ok()?;
        let archive = InventoryFiles::private_directory(&self.archive).ok()?;
        if receipt.starts_with(&archive) {
            return None;
        }
        let bytes = vault::read_private(&receipt, RECEIPT_LIMIT).ok()?;
        let point: AccountPoint = serde_json::from_slice(&bytes).ok()?;
        let proof = point.delivery.as_ref()?;
        let name = &proof.directory;
        if proof.installation != installation
            || proof.system_id != system_id
            || proof.version != env!("CARGO_PKG_VERSION")
            || proof.schema != db::schema_version()
            || point.point.is_nil()
            || point.backup_label.is_none()
            || Delivery::directory(Path::new(name)).ok()? != name
        {
            return None;
        }
        let dir = InventoryFiles::private_directory(&archive.join(name)).ok()?;
        let index = vault::read_private(&dir.join(INDEX), INDEX_LIMIT + OVERHEAD).ok()?;
        if digest(&SHA256, &index).as_ref() != proof.index_sha256 {
            return None;
        }
        let frame = read_frame(&dir.join("accounts.zhv")).ok()?;
        (digest(&SHA256, &frame).as_ref() == proof.inventory_sha256).then_some(point)
    }
}
