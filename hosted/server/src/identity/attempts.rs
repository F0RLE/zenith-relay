use super::{Nonce, PkceCodeVerifier};
use crate::auth::browser::Token;
use sqlx::{PgConnection, PgPool};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::Mutex,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, SemaphorePermit, watch};

pub(crate) const LIFE: Duration = Duration::from_secs(180);
const BROWSER_WINDOW: Duration = Duration::from_secs(20);
const MAX_STARTS: usize = 64;
const MAX_BROWSER_STARTS: usize = 6;
const MAX_PREPARING: usize = 4;
const MAX_EXCHANGES: usize = 4;
const RETRY_SOON: Duration = Duration::from_secs(1);
type Browser = [u8; 32];

pub(crate) struct OidcExchange {
    pub nonce: Nonce,
    pub verifier: PkceCodeVerifier,
}

pub(crate) struct Pending<T, P> {
    state: Token,
    pub proof: P,
    pub fence: Fence,
    pub context: T,
    pub review_only: bool,
}

pub(crate) struct Fence {
    pub until: Instant,
    cancelled: watch::Receiver<()>,
}

impl Fence {
    pub(crate) fn live_at(&self, now: Instant) -> bool {
        now < self.until && self.cancelled.has_changed().is_ok()
    }

    pub(crate) async fn run<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut cancelled = self.cancelled.clone();
        if !self.live_at(Instant::now()) {
            return None;
        }
        tokio::select! {
            biased;
            _ = cancelled.changed() => None,
            result = tokio::time::timeout_at(self.until.into(), work) =>
                result.ok().filter(|_| self.live_at(Instant::now())),
        }
    }

    pub(crate) async fn write<T>(
        &self,
        pool: &PgPool,
        query: impl AsyncFnOnce(&mut PgConnection) -> Result<T, sqlx::Error>,
    ) -> Option<Result<T, sqlx::Error>> {
        let prepared = self
            .run(async {
                let mut tx = pool.begin().await?;
                let value = query(&mut tx).await?;
                Ok((tx, value))
            })
            .await?;
        let (tx, value) = match prepared {
            Ok(result) => result,
            Err(error) => return Some(Err(error)),
        };
        // Dropping the open transaction rolls back the proof. If COMMIT is
        // already in flight, a cancelled proof still cannot publish a cookie.
        self.run(async move { tx.commit().await.map(|()| value) })
            .await
    }
}

struct Book<T, P> {
    starts: VecDeque<(Instant, Browser)>,
    preparing: HashMap<Browser, bool>,
    pending: HashMap<Browser, Pending<T, P>>,
    live: HashMap<Browser, (Instant, watch::Sender<()>)>,
}

pub(crate) struct Attempts<T, P = OidcExchange> {
    book: Mutex<Book<T, P>>,
    exchanges: Semaphore,
}

impl<T, P> Default for Attempts<T, P> {
    fn default() -> Self {
        Self {
            book: Mutex::new(Book {
                starts: VecDeque::new(),
                preparing: HashMap::new(),
                pending: HashMap::new(),
                live: HashMap::new(),
            }),
            exchanges: Semaphore::new(MAX_EXCHANGES),
        }
    }
}

pub(crate) struct Start<'a, T, P = OidcExchange> {
    book: &'a Mutex<Book<T, P>>,
    pub cookie: Token,
    until: Instant,
}

impl<T, P> Start<'_, T, P> {
    pub fn issue(
        &self,
        now: impl FnOnce() -> Instant,
        state: Token,
        proof: P,
        context: T,
        review_only: bool,
    ) -> bool {
        let mut book = self.book.lock().unwrap();
        if now() >= self.until || book.preparing.get(&*self.cookie) != Some(&false) {
            return false;
        }
        // Keep the sender after claim so logout or a newer proof can close it.
        let (cancel, cancelled) = watch::channel(());
        book.live.insert(*self.cookie, (self.until, cancel));
        book.pending.insert(
            *self.cookie,
            Pending {
                state,
                proof,
                fence: Fence {
                    until: self.until,
                    cancelled,
                },
                context,
                review_only,
            },
        );
        true
    }
}

impl<T, P> Drop for Start<'_, T, P> {
    fn drop(&mut self) {
        self.book.lock().unwrap().preparing.remove(&*self.cookie);
    }
}

pub(crate) enum ClaimError {
    Denied,
    Busy { review_only: bool },
}

type Claim<'a, T, P> = Result<(Pending<T, P>, Option<SemaphorePermit<'a>>), ClaimError>;

impl<T, P> Attempts<T, P> {
    pub fn start(
        &self,
        previous: Option<Token>,
        fresh: Token,
        now: impl FnOnce() -> Instant,
    ) -> Result<Start<'_, T, P>, Duration> {
        let mut book = self.book.lock().unwrap();
        let now = now();
        while book.starts.front().is_some_and(|(at, _)| *at + LIFE <= now) {
            book.starts.pop_front();
        }
        book.live.retain(|_, (until, _)| *until > now);
        book.pending.retain(|_, p| p.fence.live_at(now));
        let cookie = previous
            .filter(|raw| book.starts.iter().any(|(_, key)| key == &**raw))
            .unwrap_or(fresh);
        let service_ready =
            (book.starts.len() >= MAX_STARTS).then(|| book.starts.front().unwrap().0 + LIFE);
        let browser_ready = book
            .starts
            .iter()
            .rev()
            .take_while(|(at, _)| *at + BROWSER_WINDOW > now)
            .filter(|(_, key)| key == &*cookie)
            .nth(MAX_BROWSER_STARTS - 1)
            .map(|(at, _)| *at + BROWSER_WINDOW);
        if let Some(ready) = service_ready.into_iter().chain(browser_ready).max() {
            return Err(ready - now);
        }
        if book.preparing.len() >= MAX_PREPARING || book.preparing.contains_key(&*cookie) {
            return Err(RETRY_SOON);
        }
        book.preparing.insert(*cookie, false);
        book.starts.push_back((now, *cookie));
        Ok(Start {
            book: &self.book,
            cookie,
            until: now + LIFE,
        })
    }

    #[cfg(test)]
    pub fn claim(
        &self,
        cookie: &Token,
        state: &Token,
        exchange: bool,
        now: impl FnOnce() -> Instant,
    ) -> Claim<'_, T, P> {
        self.claim_matching(cookie, state, exchange, |_| true, now)
    }

    pub fn claim_matching(
        &self,
        cookie: &Token,
        state: &Token,
        exchange: bool,
        matches_context: impl FnOnce(&T) -> bool,
        now: impl FnOnce() -> Instant,
    ) -> Claim<'_, T, P> {
        let mut book = self.book.lock().unwrap();
        let now = now();
        let Some(pending) = book
            .pending
            .get(&**cookie)
            .filter(|p| p.fence.live_at(now) && bool::from(p.state.as_ref().ct_eq(state.as_ref())))
        else {
            return Err(ClaimError::Denied);
        };
        if !matches_context(&pending.context) {
            return Err(ClaimError::Denied);
        }
        // A busy exchange must not consume the matching attempt.
        let permit = exchange
            .then(|| self.exchanges.try_acquire())
            .transpose()
            .map_err(|_| ClaimError::Busy {
                review_only: pending.review_only,
            })?;
        Ok((book.pending.remove(&**cookie).unwrap(), permit))
    }

    pub fn cancel(&self, cookie: &Token) {
        let mut book = self.book.lock().unwrap();
        if let Some(cancelled) = book.preparing.get_mut(&**cookie) {
            *cancelled = true;
        }
        book.pending.remove(&**cookie);
        book.live.remove(&**cookie);
    }
}

#[cfg(test)]
mod tests;
