use super::{Error, Purpose, Result, Vault, WebUpload, lock_transaction};
use sqlx::{Postgres, Transaction};
use std::collections::HashSet;
use uuid::Uuid;
use zenith_relay_core::proxy::{parse_proxy_url, proxy_endpoint};
use zeroize::Zeroizing;

const MAX_ENTRIES: usize = 1000;
const MAX_IMPORT: usize = 200;

pub(crate) enum ProxyImport {
    Saved { added: usize, duplicates: usize },
    Invalid { lines: Vec<usize> },
    Full,
}

struct Entry {
    route: Zeroizing<String>,
    endpoint: String,
}

impl Entry {
    fn parse(raw: &str) -> Option<Self> {
        let url = parse_proxy_url(raw).ok()?;
        let endpoint = proxy_endpoint(&url).filter(|endpoint| {
            endpoint.len() <= 300
                && url.port() != Some(0)
                && url.host_str().is_some_and(|host| {
                    host.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-[]:".contains(&b)
                    })
                })
        });
        let route = Zeroizing::new(url.into());
        Some(Self {
            route,
            endpoint: endpoint?,
        })
    }
}

fn parse_list(body: &[u8]) -> std::result::Result<Vec<Entry>, Vec<usize>> {
    let body = std::str::from_utf8(body).map_err(|_| Vec::new())?;
    let mut entries = Vec::new();
    let mut invalid = Vec::new();
    for (line, raw) in body.lines().enumerate() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        if entries.len() + invalid.len() >= MAX_IMPORT {
            return Err(Vec::new());
        }
        match Entry::parse(raw) {
            Some(entry) => entries.push(entry),
            None => invalid.push(line + 1),
        }
    }
    if !invalid.is_empty() || entries.is_empty() {
        return Err(invalid);
    }
    Ok(entries)
}

impl Vault {
    pub(crate) async fn import_proxies(
        &self,
        origin: &str,
        operation: Uuid,
        upload: &WebUpload,
    ) -> Result<Option<ProxyImport>> {
        let digest = upload.verifier_digest();
        let mut tx = self.begin_web_upload(origin, operation, true).await?;
        let mac: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT relay_hosted.take_owner_proxy_import($1,$2,$3,$4)")
                .bind(origin)
                .bind(self.installation)
                .bind(operation)
                .bind(digest.as_ref())
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| Error::Database)?;
        let Some(mac) = mac else {
            return Ok(None);
        };
        let body = upload.verified_body(&mac)?;
        let result = match parse_list(body) {
            Ok(entries) => self.store_proxy_list(&mut tx, entries).await?,
            Err(lines) => ProxyImport::Invalid { lines },
        };
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok(Some(result))
    }

    async fn store_proxy_list(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        entries: Vec<Entry>,
    ) -> Result<ProxyImport> {
        lock_transaction(tx, true).await?;
        self.verify_marker()?;
        let mut known: HashSet<Vec<u8>> = sqlx::query_scalar(
            "SELECT route_tag FROM relay_hosted.owner_saved_proxies WHERE installation_id=$1",
        )
        .bind(self.installation)
        .fetch_all(&mut **tx)
        .await
        .map_err(|_| Error::Database)?
        .into_iter()
        .collect();
        let original_count = entries.len();
        let mut new = Vec::new();
        for entry in entries {
            let tag = self.files.saved_proxy_tag(entry.route.as_bytes())?;
            if known.insert(tag.to_vec()) {
                new.push((entry, tag));
            }
        }
        if known.len() > MAX_ENTRIES {
            return Ok(ProxyImport::Full);
        }
        let added = new.len();
        for (entry, tag) in new {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO relay_hosted.owner_saved_proxies(installation_id,id,endpoint,route_tag)
                 VALUES ($1,$2,$3,$4)",
            )
            .bind(self.installation)
            .bind(id)
            .bind(entry.endpoint)
            .bind(tag.as_slice())
            .execute(&mut **tx)
            .await
            .map_err(|_| Error::Database)?;
            self.put_slot(tx, id, Purpose::Proxy, 0, entry.route.as_bytes())
                .await?;
        }
        Ok(ProxyImport::Saved {
            added,
            duplicates: original_count - added,
        })
    }

    /// Intake owns the exclusive vault lock; the exact selected proxy is pinned to the source.
    pub(super) async fn read_saved_proxy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        proxy: Uuid,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM relay_hosted.owner_saved_proxies WHERE (installation_id,id)=($1,$2))",
        )
        .bind(self.installation)
        .bind(proxy)
        .fetch_one(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        if !exists {
            return Err(Error::Invalid);
        }
        self.slot(tx, proxy, Purpose::Proxy)
            .await?
            .ok_or(Error::Invalid)?
            .unseal(&self.files, proxy, Purpose::Proxy)
    }

    pub(super) async fn bind_saved_proxy(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        source: Uuid,
        proxy: Uuid,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO relay_hosted.owner_proxy_sources(installation_id,source_id,proxy_id) VALUES ($1,$2,$3)",
        )
        .bind(self.installation)
        .bind(source)
        .bind(proxy)
        .execute(&mut **tx)
        .await
        .map_err(|_| Error::Database)?;
        Ok(())
    }

    pub(crate) async fn proxy_for_local_account(
        &self,
        selected: Option<Uuid>,
        assignments: &std::collections::HashMap<Uuid, usize>,
    ) -> Result<(Uuid, Zeroizing<Vec<u8>>)> {
        let mut tx = super::lock(&self.pool, false).await?;
        self.verify_marker()?;
        let id = if let Some(id) = selected {
            id
        } else {
            sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM relay_hosted.owner_saved_proxies WHERE installation_id=$1 ORDER BY created_at,id",
            )
            .bind(self.installation)
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| Error::Database)?
            .into_iter()
            .min_by_key(|id| assignments.get(id).copied().unwrap_or(0))
            .ok_or(Error::Invalid)?
        };
        let route = self.read_saved_proxy(&mut tx, id).await?;
        tx.commit().await.map_err(|_| Error::Database)?;
        Ok((id, route))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_desktop_formats_without_echoing_authentication() {
        let list = parse_list(
            b"proxy.example:8080:user:pass\r\nuser:pass@proxy.example:8080\nhttps://user:pass@[2001:0db8::1]:8443",
        )
        .unwrap();
        assert_eq!(
            list[0].route.as_str(),
            "http://user:pass@proxy.example:8080/"
        );
        assert_eq!(list[0].route.as_str(), list[1].route.as_str());
        assert_eq!(list[0].endpoint, "http://proxy.example:8080");
        assert_eq!(
            list[2].route.as_str(),
            "https://user:pass@[2001:db8::1]:8443/"
        );
        assert_eq!(list[2].endpoint, "https://[2001:db8::1]:8443");
    }

    #[test]
    fn rejects_the_whole_batch_and_reports_line_numbers_only() {
        let lines = parse_list(
            b"\nproxy.example:8080\nsocks5://proxy.example:1080\nhttps://proxy.example\nhttps://proxy.example:0\nhttp://proxy!name.example:8080",
        )
        .err();
        assert_eq!(lines, Some(vec![3, 4, 5, 6]));
        assert!(parse_list("proxy.example:8080\n".repeat(MAX_IMPORT + 1).as_bytes()).is_err());
    }

    #[cfg(feature = "local-account-workspace")]
    #[tokio::test]
    #[ignore = "requires a disposable PostgreSQL cluster; set RELAY_TEST_PG_BIN"]
    async fn local_account_saved_proxy_selection_uses_sealed_routes_and_load() {
        use crate::{db, test_cluster::Cluster};
        use std::collections::HashMap;

        let origin = "https://localhost:14742";
        let cluster = Cluster::new();
        let admin = sqlx::PgPool::connect(&cluster.dsn("fixture_boot"))
            .await
            .unwrap();
        db::migrate(&admin, origin).await.unwrap();
        let vault = Vault::local_fixture(&cluster, &admin, origin).await;
        let mut assignments = HashMap::new();
        assert_eq!(
            vault
                .proxy_for_local_account(None, &assignments)
                .await
                .err(),
            Some(Error::Invalid)
        );
        let fixtures = b"http://fixture:first@one.example.test:8080/\nhttp://fixture:second@two.example.test:8080/";
        let mut tx = vault.pool.begin().await.unwrap();
        assert!(matches!(
            vault
                .store_proxy_list(&mut tx, parse_list(fixtures).unwrap())
                .await
                .unwrap(),
            ProxyImport::Saved { added: 2, .. }
        ));
        tx.commit().await.unwrap();
        let (first, route) = vault
            .proxy_for_local_account(None, &assignments)
            .await
            .unwrap();
        assert_eq!(
            route.as_slice(),
            fixtures.split(|b| *b == b'\n').next().unwrap()
        );
        assignments.insert(first, 1);
        let (second, route) = vault
            .proxy_for_local_account(None, &assignments)
            .await
            .unwrap();
        assert_ne!(second, first);
        assert_eq!(
            route.as_slice(),
            fixtures.rsplit(|b| *b == b'\n').next().unwrap()
        );
        assert_eq!(
            vault
                .proxy_for_local_account(Some(first), &assignments)
                .await
                .unwrap()
                .0,
            first
        );
        assert_eq!(
            vault
                .proxy_for_local_account(Some(Uuid::new_v4()), &assignments)
                .await
                .err(),
            Some(Error::Invalid)
        );
    }
}
