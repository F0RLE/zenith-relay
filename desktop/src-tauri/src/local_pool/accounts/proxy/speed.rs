use reqwest::{Client, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio::time::{Instant, sleep_until, timeout};
use zenith_relay_core::scheduler::refresh::http::{HttpClass, HttpPermit, management_http_gate};
use zenith_relay_core::{ProxyConfig, error_codes, unix_time_ms};

pub(crate) mod history;
mod queue;
pub(crate) use queue::{cancel, queued};

const DOWNLOAD_URL: &str = "https://speed.cloudflare.com/__down";
const BUDGET: Duration = Duration::from_secs(20);
const SAMPLE_MS: u64 = 250;
const WARMUP_MS: u64 = 2_000;
const END_MS: u64 = 8_000;
const INVALID: &str = error_codes::PROXY_CHECK_INVALID_RESPONSE;
const UNAVAILABLE: &str = error_codes::PROXY_CHECK_UNAVAILABLE;
const TIMEOUT: &str = error_codes::PROXY_CHECK_TIMEOUT;
const CONNECTION: &str = error_codes::PROXY_CHECK_CONNECTION_FAILED;
type Measurement<T> = Result<T, &'static str>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxySpeedTestResult {
    pub proxy_id: String,
    pub measured_at_ms: u64,
    pub downloaded_bytes: u64,
    pub elapsed_ms: u64,
    pub download_mbps: Option<f64>,
    pub peak_mbps: Option<f64>,
    pub idle_ms: Option<u64>,
    pub loaded_ms: Option<u64>,
    // Each series has its own timestamps, relative to the first payload header.
    pub rates: Vec<(u64, f64)>,
    pub latencies: Vec<(u64, u64)>,
    pub error_code: Option<String>,
    #[serde(default)]
    pub history_unavailable: bool,
}

pub async fn test(
    proxy_id: String,
    proxy: &ProxyConfig,
    limit_mb: u16,
    progress: impl Fn(&ProxySpeedTestResult) -> bool,
) -> ProxySpeedTestResult {
    let mut result = ProxySpeedTestResult {
        proxy_id,
        measured_at_ms: unix_time_ms(),
        ..Default::default()
    };
    let status = if !matches!(limit_mb, 25 | 100 | 250) || !progress(&result) {
        Err(UNAVAILABLE)
    } else {
        timeout(
            BUDGET,
            measure(
                proxy,
                DOWNLOAD_URL,
                u64::from(limit_mb) * 1_000_000,
                &mut result,
                progress,
            ),
        )
        .await
        .unwrap_or(Err(TIMEOUT))
    };
    if let Err(code) = status {
        result.error_code = Some(code.into());
        result.download_mbps = None;
        result.peak_mbps = None;
        result.loaded_ms = None;
    }
    result
}

fn client(proxy: &ProxyConfig) -> Measurement<Client> {
    proxy
        .apply(Client::builder().no_proxy())
        .https_only(!cfg!(test))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(6))
        .timeout(BUDGET)
        .build()
        .map_err(|_| CONNECTION)
}

async fn request(client: &Client, url: &str, bytes: u64) -> Measurement<(Response, HttpPermit)> {
    let (response, permit) = management_http_gate()
        .send(
            client,
            client
                .get(format!("{url}?bytes={bytes}"))
                .header(header::ACCEPT_ENCODING, "identity")
                .header(header::CACHE_CONTROL, "no-store"),
            HttpClass::Ordinary,
        )
        .await
        .map_err(|error| {
            if error.is_timeout() {
                TIMEOUT
            } else {
                CONNECTION
            }
        })?;
    match response.status() {
        StatusCode::PROXY_AUTHENTICATION_REQUIRED => {
            return Err(error_codes::PROXY_CHECK_AUTH_FAILED);
        }
        StatusCode::OK => (),
        _ => return Err(error_codes::PROXY_CHECK_REJECTED),
    }
    let binary = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/octet-stream"));
    let uncompressed = response
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_none_or(|value| value.as_bytes().eq_ignore_ascii_case(b"identity"));
    if (bytes > 0 && !binary)
        || !uncompressed
        || response.content_length().is_some_and(|size| size != bytes)
    {
        return Err(INVALID);
    }
    Ok((response, permit))
}

async fn probe(client: &Client, url: &str) -> Measurement<u64> {
    let start = Instant::now();
    let (mut response, _permit) = request(client, url, 0).await?;
    let elapsed = start.elapsed().as_millis().max(1) as u64;
    if response.chunk().await.map_err(|_| CONNECTION)?.is_some() {
        return Err(INVALID);
    }
    Ok(elapsed)
}

async fn next_probe(client: &Client, url: &str, at: Instant) -> Option<u64> {
    sleep_until(at).await;
    timeout(Duration::from_secs(2), probe(client, url))
        .await
        .ok()?
        .ok()
}

async fn measure(
    proxy: &ProxyConfig,
    url: &str,
    limit: u64,
    result: &mut ProxySpeedTestResult,
    progress: impl Fn(&ProxySpeedTestResult) -> bool,
) -> Measurement<()> {
    // Keep a separate warm connection for the idle and loaded HTTPS probes.
    let probes = client(proxy)?;
    let mut idle = [0; 3];
    for value in &mut idle {
        *value = timeout(Duration::from_secs(3), probe(&probes, url))
            .await
            .map_err(|_| TIMEOUT)??;
    }
    idle.sort_unstable();
    result.idle_ms = Some(idle[1]);
    if !progress(result) {
        return Err(UNAVAILABLE);
    }
    let (response, _permit) = request(&client(proxy)?, url, limit).await?;
    download(response, limit, &probes, url, result, progress).await
}

async fn download(
    mut response: Response,
    limit: u64,
    probes: &Client,
    url: &str,
    result: &mut ProxySpeedTestResult,
    progress: impl Fn(&ProxySpeedTestResult) -> bool,
) -> Measurement<()> {
    let started = Instant::now();
    let mut tick = SAMPLE_MS;
    let mut bytes_at_tick = 0;
    let mut latency = std::pin::pin!(next_probe(probes, url, started));
    loop {
        tokio::select! {
            // A continuously readable socket must not starve the timer or probes.
            biased;
            _ = sleep_until(started + Duration::from_millis(tick)) => {
                let bytes = result.downloaded_bytes - bytes_at_tick;
                result.rates.push((tick, megabits_per_second(bytes, Duration::from_millis(SAMPLE_MS))));
                bytes_at_tick = result.downloaded_bytes;
                result.elapsed_ms = tick;
                if tick == END_MS {
                    // Deliberate time cap, not a truncated body. Do not wait for more bytes.
                    break;
                }
                if !progress(result) {
                    return Err(UNAVAILABLE);
                }
                tick += SAMPLE_MS;
            }
            value = &mut latency => {
                if let Some(ms) = value {
                    result.latencies.push((started.elapsed().as_millis() as u64, ms));
                }
                latency.set(next_probe(probes, url, Instant::now() + Duration::from_millis(500)));
            }
            chunk = response.chunk() => {
                let Some(chunk) = chunk.map_err(|error| if error.is_timeout() { TIMEOUT } else { CONNECTION })? else {
                    if result.downloaded_bytes != limit {
                        return Err(INVALID);
                    }
                    result.elapsed_ms = started.elapsed().as_millis().clamp(1, u128::from(END_MS)) as u64;
                    break;
                };
                result.downloaded_bytes += chunk.len() as u64;
                if result.downloaded_bytes > limit {
                    return Err(INVALID);
                }
            }
        }
    }
    summarize(result)
}

fn megabits_per_second(bytes: u64, elapsed: Duration) -> f64 {
    bytes as f64 * 8.0 / elapsed.as_secs_f64().max(0.001) / 1_000_000.0
}

fn summarize(result: &mut ProxySpeedTestResult) -> Measurement<()> {
    let per_second = (1000 / SAMPLE_MS) as usize;
    let mut windows: Vec<f64> = result
        .rates
        .get((WARMUP_MS / SAMPLE_MS) as usize..)
        .unwrap_or_default()
        .chunks_exact(per_second)
        .map(|window| window.iter().map(|(_, rate)| rate).sum::<f64>() / per_second as f64)
        .collect();
    if windows.len() < 3 {
        return Err("proxy_speed_short");
    }
    // A silent, stalled connection can reach the time cap with a high median.
    if windows.ends_with(&[0.0, 0.0]) {
        return Err(TIMEOUT);
    }
    windows.sort_by(f64::total_cmp);
    let median = (windows[(windows.len() - 1) / 2] + windows[windows.len() / 2]) / 2.0;
    if median <= 0.0 {
        return Err(TIMEOUT);
    }
    result.download_mbps = Some(median);
    result.peak_mbps = windows.last().copied();
    let mut loaded: Vec<_> = result
        .latencies
        .iter()
        .filter(|(at, _)| *at >= WARMUP_MS)
        .map(|(_, ms)| *ms)
        .collect();
    loaded.sort_unstable();
    if !loaded.is_empty() {
        result.loaded_ms = Some((loaded[(loaded.len() - 1) / 2] + loaded[loaded.len() / 2]) / 2);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
