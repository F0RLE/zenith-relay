//! Closed-loop controls, not offered load. Each route gets a new installation,
//! one first request and 32 more on the same client. No supplier credentials.
pub(crate) use super::stream_reply;
use super::*;

pub(crate) const STARTS: usize = 33;
pub(crate) const INPUT: usize = BASE.input;
pub(crate) const PAUSE_MS: u64 = 2;

pub(crate) fn input(n: usize, bytes: usize) -> String {
    format!("{}op:{n:08}", "x".repeat(bytes - 11))
}

pub(crate) fn verify_waits(peer: &Provider, streaming: bool) {
    verify_deliveries(peer, streaming, 1);
}

pub(crate) fn verify_deliveries(peer: &Provider, streaming: bool, width: usize) {
    let mut waits = std::mem::take(&mut *peer.reply_waits.lock().unwrap());
    assert_eq!(waits.len(), STARTS);
    if width > 1 {
        assert_eq!(waits[0].0, 0);
        waits[1..].sort_unstable_by_key(|w| w.0);
    }
    for (n, &(tag, stream, _)) in waits.iter().enumerate() {
        assert_eq!((tag, stream), (n, streaming));
    }
    println!(
        "first_pause_us={} warm_pause_us={:?}",
        waits[0].2.as_micros(),
        percentiles(waits[1..].iter().map(|w| w.2.as_micros()).collect())
    );
}

#[derive(Default)]
pub(crate) struct Series {
    ids: Vec<Uuid>,
    first: Outcomes,
    warm: Outcomes,
    top_up: i64,
}

pub(crate) struct Bill {
    pub tokens: [i64; 3], // input, cached input, output
    pub charge: i64,
    pub purchase: i64,
}

impl Series {
    pub(crate) fn turn(&mut self, id: Uuid, useful: Duration, elapsed: Duration) {
        self.record(Delivery {
            request_id: Some(id),
            result: Ok(()),
            useful: Some(useful),
            elapsed,
        });
    }

    fn record(&mut self, delivery: Delivery) {
        let n = self.ids.len();
        let group = if n == 0 {
            &mut self.first
        } else {
            &mut self.warm
        };
        group.observe(&delivery);
        assert_eq!(delivery.result, Ok(()), "start {n} of {STARTS}");
        assert!(delivery.useful.is_some_and(|at| at <= delivery.elapsed));
        let id = delivery.request_id.unwrap();
        assert!(!self.ids.contains(&id), "duplicate request at start {n}");
        self.ids.push(id);
    }

    pub(crate) async fn verify(
        self,
        f: &Fixture,
        source: Uuid,
        item: Uuid,
        streaming: bool,
        bill: Bill,
    ) {
        assert_eq!(self.ids.len(), STARTS);
        let [input, cached, output] = bill.tokens;
        let receipts: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT r.id,(extract(epoch FROM (r.claimed_at-r.started_at))*1000000)::bigint
             FROM unnest($1::uuid[]) WITH ORDINALITY AS client(id,n)
             JOIN relay_hosted.text_requests r ON r.id=client.id
             JOIN relay_hosted.text_purchase_attempts a USING(attempt_id)
             JOIN relay_hosted.text_purchase_results v USING(attempt_id)
             WHERE r.workspace_id=$2 AND r.key_id=$3 AND a.item=$4 AND r.streaming=$5
               AND r.execution='completed' AND r.accounting='settled' AND r.closed_at IS NOT NULL
               AND (r.input_tokens,r.cached_tokens,r.output_tokens)=($6::bigint,$7::bigint,$8::bigint)
               AND (v.input_tokens,v.cached_tokens,v.output_tokens)=(r.input_tokens,r.cached_tokens,r.output_tokens)
               AND r.charged=$9 AND v.valued_micro_usd=$10::bigint AND v.valued_micro_usd<=a.bound_micro_usd
               AND (SELECT count(*) FROM relay_hosted.journal_transactions j WHERE j.request_id=r.id)=2
             ORDER BY client.n",
        )
        .bind(&self.ids)
        .bind(f.space)
        .bind(f.key)
        .bind(item)
        .bind(streaming)
        .bind(input)
        .bind(cached)
        .bind(output)
        .bind(bill.charge)
        .bind(bill.purchase)
        .fetch_all(&f.admin)
        .await
        .unwrap();
        assert_eq!(receipts.len(), STARTS, "settled receipts");
        assert!(receipts.iter().map(|r| r.0).eq(self.ids));
        payment::assert_wallet(
            &f.admin,
            f.space,
            CREDIT + self.top_up - bill.charge * STARTS as i64,
            1 + i64::from(self.top_up > 0) + 2 * STARTS as i64,
        )
        .await;
        assert!(!source_busy(f, source).await);
        assert_eq!(proxy_capacity_cases::occupied(f).await, 0);
        println!(
            "settled={STARTS} charge={} purchase={} first_claim_us={} warm_claim_us={:?}",
            bill.charge,
            bill.purchase,
            receipts[0].1,
            percentiles(receipts[1..].iter().map(|r| r.1).collect())
        );
        self.first.report("first");
        self.warm.report("warm");
    }
}

pub(crate) async fn http(f: &Fixture, url: &str, model: &str, streaming: bool) -> Series {
    Workload::short(model, streaming)
        .run(f, url, 1, |_| {})
        .await
}

pub(crate) struct Workload {
    body: client::Template,
    expected: Option<ExpectedStream>,
    top_up: i64,
}

impl Workload {
    pub(crate) fn short(model: &str, streaming: bool) -> Self {
        Self {
            body: BASE.body(model, streaming),
            expected: streaming.then(|| ExpectedStream::new(model, INPUT, b"")),
            top_up: 0,
        }
    }

    pub(crate) async fn large_json(f: &Fixture, bytes: Vec<u8>, input_bytes: usize) -> Self {
        // A reservation covers the whole body, not just the fixture's reported usage.
        let top_up = 20 * CREDIT;
        payment::invoice(&f.admin, f.space, f.merchant.binding, "tools", top_up).await;
        reconcile_paid(&f.pay, &f.merchant, &f.merchant.paid("tools-paid", "tools"))
            .await
            .unwrap();
        payment::assert_wallet(&f.admin, f.space, CREDIT + top_up, 2).await;
        Self {
            body: client::Template::new(bytes, input_bytes),
            expected: None,
            top_up,
        }
    }

    pub(crate) fn long_stream(model: &str, bytes: Bytes) -> Self {
        Self {
            body: BASE.body(model, true),
            expected: Some(ExpectedStream::from_bytes(bytes)),
            top_up: 0,
        }
    }

    async fn run(
        self,
        f: &Fixture,
        url: &str,
        width: usize,
        mut boundary: impl FnMut(usize),
    ) -> Series {
        let mut series = Series {
            top_up: self.top_up,
            ..Series::default()
        };
        let send = |n| {
            let request = f
                .http
                .post(url)
                .bearer_auth(&f.bearer)
                .header("idempotency-key", format!("route-{n}"))
                .header("content-type", "application/json")
                .body(self.body.numbered(n));
            let expected = self.expected.clone();
            async move { client::receive(request, tokio::time::Instant::now(), INPUT, expected).await }
        };
        boundary(0);
        series.record(send(0).await);
        boundary(1);
        if width == 1 {
            for n in 1..STARTS {
                series.record(send(n).await);
            }
        } else {
            assert_eq!((STARTS - 1) % width, 0);
            for start in (1..STARTS).step_by(width) {
                let batch = (start..start + width).map(send);
                for delivery in futures_util::future::join_all(batch).await {
                    series.record(delivery);
                }
            }
        }
        boundary(STARTS);
        series
    }

    pub(crate) async fn isolated(self, f: &Fixture, url: &str, pid: u32, width: usize) -> Series {
        let synchronized = std::env::var_os("RELAY_TEST_WORKER_SAMPLER").is_some();
        let streaming = self.expected.is_some();
        assert_ne!(pid, std::process::id());
        let initial = f.server.bytes.accepted();
        let mark = |phase: &str, completed: usize| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            println!(
                "isolated_worker sync={synchronized} pid={pid} streaming={streaming} phase={phase} \
                 completed={completed} unix_us={}",
                now.as_micros()
            );
            // A fast observer can still miss the start of the next request.
            // Only pause the driver, never the process being measured.
            if synchronized {
                let mut ack = String::new();
                std::io::stdin().read_line(&mut ack).unwrap();
                assert_eq!(ack.trim(), "sampled");
            }
        };
        let series = self.run(f, url, width, |n| mark("run", n)).await;
        // Measure background work separately, before the harness checks the DB.
        tokio::time::sleep(Duration::from_secs(2)).await;
        mark("idle", STARTS);
        assert_eq!(f.server.bytes.accepted(), initial);
        series
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone with --nocapture"]
async fn isolated_api_worker() {
    for streaming in [false, true] {
        let path = ApiPath::new(false, streaming, INPUT as i32).await;
        let (mut worker, url) = workspace_dispatch_cases::text_worker(&path.f).await;
        let series = Workload::short(MODEL, streaming)
            .isolated(&path.f, &url, worker.0.id(), 1)
            .await;
        path.verify_http(series, streaming).await;
        assert!(worker.0.try_wait().unwrap().is_none());
    }
}

pub(crate) struct ApiPath {
    pub f: Fixture,
    via: Option<(Source, Source)>,
    initial: usize,
}

impl ApiPath {
    pub(crate) async fn new(proxied: bool, streaming: bool, input_bound: i32) -> Self {
        let f = Fixture::setup_with_input_bound(ORIGIN, false, input_bound).await;
        limit(&f.admin, f.b.id, Some(0)).await;
        let via = if proxied {
            limit(&f.admin, f.a.id, Some(0)).await;
            let proxy = Source::new().await;
            let source =
                proxy_capacity_cases::stock_proxied_with_bound(&f, &proxy, input_bound).await;
            Some((source, proxy))
        } else {
            None
        };
        let mut path = Self { f, via, initial: 0 };
        let (source, peer) = path.ends();
        if streaming {
            let q = qualifier(&path.f).await;
            text_stream_fixture::qualify_via(&path.f, &q, source, peer).await;
        }
        assert_eq!(peer.provider.sends.load(SeqCst), usize::from(streaming));
        peer.provider.reply_delay_ms.store(PAUSE_MS, SeqCst);
        *peer.provider.stream_override.lock().unwrap() =
            Some(Box::new(|| stream_reply(MODEL, INPUT)));
        path.initial = peer.listener.bytes.accepted();
        path
    }

    pub(crate) fn ends(&self) -> (&Source, &Source) {
        match &self.via {
            Some((source, proxy)) => (source, proxy),
            None => (&self.f.a, &self.f.a),
        }
    }

    pub(crate) fn check_path(&self) {
        let (source, peer) = self.ends();
        assert_eq!(self.f.b.listener.bytes.accepted(), 0);
        if self.via.is_some() {
            assert_eq!(self.f.a.listener.bytes.accepted(), 0);
            assert_eq!(source.listener.bytes.accepted(), 0);
        }
        println!(
            "proxied={} peer_tcp={}",
            self.via.is_some(),
            peer.listener.bytes.accepted() - self.initial
        );
    }

    pub(crate) async fn verify_http(&self, series: Series, streaming: bool) {
        self.check_path();
        let (source, peer) = self.ends();
        let sends = peer.provider.sends.load(SeqCst);
        assert_eq!(sends, STARTS + usize::from(streaming));
        assert_eq!(peer.provider.websocket.upgraded.load(SeqCst), 0);
        verify_waits(&peer.provider, streaming);
        let cached = if streaming { 100 } else { 0 };
        let bill = Bill {
            tokens: [INPUT as i64, cached, 100],
            charge: if streaming { 3240 } else { 3500 },
            purchase: match (self.via.is_some(), streaming) {
                (false, false) => 2300,
                (false, true) => 2140,
                (true, false) => 350,
                (true, true) => 330,
            },
        };
        series
            .verify(&self.f, source.id, source.item, streaming, bill)
            .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires disposable PostgreSQL; run alone"]
async fn api_routes() {
    for proxied in [false, true] {
        for streaming in [false, true] {
            println!("api http streaming={streaming} proxied={proxied}");
            let path = ApiPath::new(proxied, streaming, INPUT as i32).await;
            let server = &path.f.server;
            let before = server.bytes.accepted();
            let url = format!("{}/v1/responses", server.url);
            let series = http(&path.f, &url, MODEL, streaming).await;
            println!("client_tcp={}", server.bytes.accepted() - before);
            path.verify_http(series, streaming).await;
        }
    }
}
