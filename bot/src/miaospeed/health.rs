//! Runs bounded health checks and retries transient failures in smaller batches.
use super::client::MiaoSpeedClient;
use super::request::resolve_invoker;
use futures_util::{StreamExt, stream};
use koipy_core::config::{
    ParsedSlave,
    model::{HealtCheckCfg, MiaoSpeedSlave},
};
use koipy_core::miaospeed::{
    SlaveRequest, SlaveRequestBasics, SlaveRequestConfigs, SlaveRequestMatrixEntry, SlaveRequestOptions,
    transport::MiaoSpeedEndpoint,
};
use koipy_core::types::ipcheck::{NetworkMetrics, NetworkStatus};
use rand::Rng;
use std::time::{Duration, Instant};

fn client(slave: &MiaoSpeedSlave, invoker: &str) -> Option<MiaoSpeedClient> {
    let mut configs = SlaveRequestConfigs::from_option(&slave.option);
    configs.check().ok()?;
    let request = SlaveRequest {
        Basics: SlaveRequestBasics {
            ID: "koipy ping task".into(),
            Slave: slave.id.clone().unwrap_or_default(),
            SlaveName: slave.comment.clone(),
            Invoker: resolve_invoker(slave, invoker),
            Version: koipy_core::VERSION.into(),
        },
        Options: SlaveRequestOptions {
            Filter: String::new(),
            Matrices: vec![SlaveRequestMatrixEntry::ping()],
        },
        Configs: configs,
        ..Default::default()
    };
    MiaoSpeedClient::new(slave.clone(), request, Vec::new(), Default::default()).ok()
}

fn classify(m: &NetworkMetrics) -> &'static str {
    if !m.available() {
        return match m.error.as_str() {
            "configuration" => NetworkStatus::INVAILD,
            "busy" => "⏳",
            "remote_error" | "invalid_response" | "handshake" | "disconnected" | "response_timeout" => "⚠️",
            _ if m.successful_samples > 0 => "⚠️",
            _ => NetworkStatus::DEAD,
        };
    }
    if m.url_test > 1000.0 {
        NetworkStatus::SLOW
    } else if m.url_test > 600.0 {
        NetworkStatus::ALIVE3
    } else if m.url_test > 300.0 || m.retries > 0 || m.failed_samples > 0 {
        NetworkStatus::ALIVE2
    } else {
        NetworkStatus::ALIVE
    }
}

struct Probe<'a> {
    cfg: &'a HealtCheckCfg,
    invoker: &'a str,
    unsupported: &'a str,
    tcp: bool,
}
impl Probe<'_> {
    async fn attempt(&self, slave: &MiaoSpeedSlave, mut m: NetworkMetrics, attempt: u32) -> NetworkMetrics {
        let started = Instant::now();
        let cfg = self.cfg;
        let connect = Duration::from_millis(cfg.connectTimeout.clamp(1, 300000) as u64);
        let endpoint = MiaoSpeedEndpoint::from_slave(slave)
            .ok()
            .filter(|e| (1..=65535).contains(&e.port));
        let client = client(slave, self.invoker).filter(|_| slave.is_reverse() || endpoint.is_some());
        if attempt == 0 {
            if let Some(ep) = endpoint.filter(|_| self.tcp && !slave.is_reverse() && client.is_some()) {
                m = koipy_core::collector::netmetrics::sample_endpoint(
                    &ep.host,
                    ep.port as u16,
                    cfg.numSamples.clamp(1, 1000) as usize,
                    connect,
                    slave.id.as_deref(),
                    Some(&slave.comment),
                    Duration::from_millis(cfg.sampleInterval.clamp(0, 60000) as u64),
                    cfg.maxConsecutiveFailures.clamp(1, 1000) as usize,
                )
                .await;
            } else {
                m.mark_unsupported(self.unsupported);
            }
            m.id = slave.id.clone().unwrap_or_default();
            m.name = if slave.comment.is_empty() {
                m.id.clone()
            } else {
                slave.comment.clone()
            };
        }
        if let Some(client) = client {
            let result = client
                .ping_result(connect, Duration::from_millis(cfg.pingTimeout.clamp(1, 300000) as u64))
                .await;
            m.url_test = result.latency;
            m.connect_ms = result.connect_ms;
            m.error = result.error.into();
            m.version = if result.version.is_empty() {
                "N/A".into()
            } else {
                result.version
            };
        } else {
            m.error = "configuration".into();
        }
        if attempt == 0 {
            m.first_error = m.error.clone();
        }
        m.total_ms += started.elapsed().as_secs_f64() * 1000.0;
        m.timestamp = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        m.retries = attempt;
        m.status = classify(&m).into();
        m
    }
}

pub(crate) async fn check(
    slaves: &[ParsedSlave],
    cfg: &HealtCheckCfg,
    invoker: &str,
    unsupported: &str,
    tcp: bool,
    mut progress: impl FnMut(String),
) -> Vec<NetworkMetrics> {
    let probe = Probe {
        cfg,
        invoker,
        unsupported,
        tcp,
    };
    let mut pending: Vec<_> = slaves
        .iter()
        .filter_map(super::task_types::miaospeed_slave)
        .enumerate()
        .map(|(i, s)| (i, s, NetworkMetrics::na()))
        .collect();
    let total = pending.len();
    let mut metrics = vec![NetworkMetrics::na(); total];
    let mut interval = tokio::time::interval(Duration::from_secs(2));
    interval.tick().await;
    let started = Instant::now();
    let mut done = 0;
    let mut alive = 0;
    let retries = cfg.pingRetries.clamp(0, 5) as u32;
    for attempt in 0..=retries {
        if pending.is_empty() {
            break;
        }
        let limit = cfg.concurrency.clamp(1, 128) as usize;
        let limit = if attempt == 0 { limit } else { (limit / 4).clamp(1, 4) };
        let mut remaining = pending.len();
        let mut round = stream::iter(std::mem::take(&mut pending))
            .map(|(i, slave, m)| {
                let future = probe.attempt(slave, m, attempt);
                async move {
                    if attempt > 0 {
                        let delay = rand::thread_rng().gen_range(100..=400);
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                    (i, slave, future.await)
                }
            })
            .buffer_unordered(limit);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    let active=remaining.min(limit);
                    let queued=total-done-active;
                    let percent=done*100/total;
                    let bar="▰".repeat(percent/10)+&"▱".repeat(10-percent/10);
                    progress(format!("{bar} {percent}% [{done}/{total}]\n✅ {alive}  🔁 {attempt}  🔍 {active}  ⏳ {queued}  {:.1}s",started.elapsed().as_secs_f64()));
                },
                next = round.next() => {
                    let Some((i,slave,m)) = next else { break };
                    remaining-=1;
                    let transient=matches!(m.error.as_str(),"response_timeout" | "connect_timeout" | "unreachable" | "disconnected");
                    if attempt < retries && transient {
                        pending.push((i,slave,m));
                    } else {
                        done+=1;
                        alive+=usize::from(m.available());
                        metrics[i]=m;
                    }
                }
            }
        }
    }
    metrics
}

#[tokio::test]
async fn retries_only_transient_errors_and_preserves_order() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("loopback");
    let addr = listener.local_addr().expect("listener address");
    let slaves = [("slow", Some(addr.to_string())), ("invalid", None)].map(|(id, address)| {
        ParsedSlave::MiaoSpeed(Box::new(MiaoSpeedSlave {
            id: Some(id.into()),
            address,
            token: Some("test".into()),
            tls: false,
            ..Default::default()
        }))
    });
    let config = HealtCheckCfg {
        pingRetries: 1,
        connectTimeout: 50,
        ..Default::default()
    };
    let results = check(&slaves, &config, "100", "-", false, |_| {}).await;
    assert_eq!(results[0].id, "slow");
    assert_eq!(results[0].first_error, "connect_timeout");
    assert_eq!(results[0].retries, 1);
    assert_eq!(results[1].error, "configuration");
    assert_eq!(results[1].retries, 0);
}
