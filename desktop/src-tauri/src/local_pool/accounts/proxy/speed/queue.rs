use crate::local_pool::error::{LocalPoolError, Result};
use futures_util::future::{AbortHandle, Abortable};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use tokio::sync::Semaphore;

static SLOTS: Semaphore = Semaphore::const_new(1);
static JOBS: LazyLock<Mutex<HashMap<String, (String, AbortHandle)>>> =
    LazyLock::new(Mutex::default);

struct Registration<'a>(&'a str);

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        JOBS.lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.0);
    }
}

pub(crate) fn cancel(proxy_id: &str, run_id: &str) -> bool {
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((id, handle)) = jobs.get(proxy_id)
        && id == run_id
    {
        handle.abort();
        return true;
    }
    false
}

pub(crate) async fn queued<T>(
    proxy_id: &str,
    run_id: String,
    work: impl Future<Output = Result<T>>,
) -> Result<Option<T>> {
    let (handle, abort) = AbortHandle::new_pair();
    {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if !super::super::is_proxy_id(proxy_id)
            || uuid::Uuid::parse_str(&run_id).is_err()
            || jobs.contains_key(proxy_id)
            || jobs.len() >= super::super::MAX_PROXY_POOL_ENTRIES
        {
            return Err(LocalPoolError::invalid_state(
                "invalid or duplicate proxy measurement",
            ));
        }
        jobs.insert(proxy_id.to_owned(), (run_id, handle));
    }
    let _registration = Registration(proxy_id);
    // Dropping the future releases either the FIFO waiter or the live body and HTTP permits.
    Abortable::new(
        async {
            let _permit = SLOTS
                .acquire()
                .await
                .map_err(|_| LocalPoolError::invalid_state("measurement queue unavailable"))?;
            work.await
        },
        abort,
    )
    .await
    .ok()
    .transpose()
}
