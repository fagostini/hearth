//! `hearthd dns`: the per-child filtering resolver. Runs as its own unprivileged
//! service (systemd DynamicUser), so DNS parsing never happens as root.
//! nftables (installed by hearthd, see `nft_rules`) redirects each child's port-53
//! traffic to that child's port; the port is how we know whose query it is.
use hickory_proto::{
    op::{Message, ResponseCode},
    rr::{rdata::CNAME, Name, RData, Record},
};
use std::{collections::HashMap, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
};
use anyhow::Context;
use tracing::{error, info, warn};

/// Each child's resolver port: privileged (< 1024), so a child can't bind it first with an
/// unfiltered resolver of their own (unprivileged ports are open to any user, at boot too).
/// hearthd hands the ports to hearth-dns in web.json, so both always agree.
/// ponytail: fixed range; 960-988 is unassigned on desktops. 29 children is plenty.
pub const PORTS: std::ops::RangeInclusive<u16> = 960..=988;

/// Port per child, by UID order so it stays put while the set of children doesn't change.
/// Children past the end of the range get none (and no web filtering; hearthd warns).
pub fn ports(uids: &[u32]) -> HashMap<u32, u16> {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.into_iter().zip(PORTS).collect()
}

/// Firefox checks this name and turns its own DNS-over-HTTPS off if it doesn't resolve.
const DOH_CANARY: &str = "use-application-dns.net";

/// Well-known DNS-over-HTTPS servers. Browsers look these up through system DNS, so blocking
/// them makes Chrome's "secure DNS" and Firefox's max-protection DoH fall back to us.
/// ponytail: hand-kept list; browser policies (DoH off, locked) from setup close it fully.
const DOH_HOSTS: &[&str] = &[
    "dns.google",
    "dns.google.com",
    "cloudflare-dns.com",
    "one.one.one.one",
    "dns.quad9.net",
    "dns.nextdns.io",
    "doh.opendns.com",
    "dns.adguard-dns.com",
    "doh.cleanbrowsing.org",
    "doh.mullvad.net",
    "dns.mullvad.net",
    "doh.dns.sb",
    "dns.controld.com",
    "freedns.controld.com",
];

#[derive(Clone)]
pub struct Policy {
    pub user: String,
    pub block: Vec<String>,
    pub safesearch: bool,
}

/// One child's web rules as hearthd hands them over (/run/hearth/web.json, 0644: the
/// unprivileged resolver can read it; it holds blocklists, nothing secret).
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
pub struct WebPolicy {
    pub user: String,
    pub uid: u32,
    pub port: u16,
    pub safesearch: bool,
    pub block: Vec<String>,
}

pub fn write_policies(path: &std::path::Path, p: &[WebPolicy]) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(p)?)?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub enum Verdict {
    Forward,
    Block,
    Rewrite(&'static str),
}

/// Does `name` equal `domain` or sit under it? Both lower-case, no trailing dot.
fn under(name: &str, domain: &str) -> bool {
    name == domain || name.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
}

/// SafeSearch: the providers' own "forced safe" hostnames.
fn safesearch(name: &str) -> Option<&'static str> {
    let google = name.strip_prefix("www.").unwrap_or(name);
    if google.strip_prefix("google.").is_some_and(|tld| tld.split('.').count() <= 2) {
        return Some("forcesafesearch.google.com");
    }
    match name {
        "www.youtube.com" | "m.youtube.com" | "youtubei.googleapis.com" | "youtube.googleapis.com"
        | "www.youtube-nocookie.com" => Some("restrictmoderate.youtube.com"),
        "www.bing.com" | "bing.com" => Some("strict.bing.com"),
        "duckduckgo.com" | "www.duckduckgo.com" => Some("safe.duckduckgo.com"),
        _ => None,
    }
}

impl Policy {
    pub fn verdict(&self, name: &str) -> Verdict {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        let doh = || DOH_HOSTS.iter().any(|d| under(&name, d));
        if under(&name, DOH_CANARY) || doh() || self.block.iter().any(|d| under(&name, d)) {
            return Verdict::Block;
        }
        match self.safesearch.then(|| safesearch(&name)).flatten() {
            Some(target) => Verdict::Rewrite(target),
            None => Verdict::Forward,
        }
    }
}

/// Answer one query packet. None = drop (unparseable, or upstream silent).
async fn answer(policy: &Policy, upstream: SocketAddr, packet: &[u8]) -> Option<Vec<u8>> {
    let query = Message::from_vec(packet).ok()?;
    // Only the first question is checked, so refuse to forward a packet with more.
    let [q] = query.queries.as_slice() else { return None };
    let q = q.clone();
    match policy.verdict(&q.name().to_ascii()) {
        Verdict::Forward => forward(upstream, packet).await,
        Verdict::Block => {
            info!(user = policy.user, name = %q.name(), "blocked");
            let mut r = Message::response(query.metadata.id, query.metadata.op_code);
            r.metadata.recursion_desired = query.metadata.recursion_desired;
            r.metadata.recursion_available = true;
            r.metadata.response_code = ResponseCode::NXDomain;
            r.add_query(q);
            r.to_vec().ok()
        }
        Verdict::Rewrite(target) => {
            // Ask upstream for the target, then answer "name CNAME target" + its records.
            let target_name = Name::from_ascii(format!("{target}.")).ok()?;
            let mut sub = query.clone();
            let mut tq = q.clone();
            tq.set_name(target_name.clone());
            sub.queries = vec![tq];
            let mut r = Message::from_vec(&forward(upstream, &sub.to_vec().ok()?).await?).ok()?;
            r.queries = vec![q.clone()];
            let cname = Record::from_rdata(q.name().clone(), 300, RData::CNAME(CNAME(target_name)));
            r.answers.insert(0, cname);
            r.to_vec().ok()
        }
    }
}

async fn forward(upstream: SocketAddr, packet: &[u8]) -> Option<Vec<u8>> {
    let bind: SocketAddr = if upstream.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().ok()?;
    let sock = UdpSocket::bind(bind).await.ok()?;
    sock.send_to(packet, upstream).await.ok()?;
    let mut buf = vec![0u8; 4096];
    let (n, from) = tokio::time::timeout(Duration::from_secs(4), sock.recv_from(&mut buf)).await.ok()?.ok()?;
    (from == upstream).then(|| {
        buf.truncate(n);
        buf
    })
}

/// First nameserver in resolv.conf (on systemd-resolved systems, its stub 127.0.0.53).
pub fn upstream(resolv_conf: &str) -> Option<SocketAddr> {
    resolv_conf.lines().find_map(|l| {
        let ip = l.trim().strip_prefix("nameserver")?.trim();
        Some(SocketAddr::new(ip.split('%').next()?.parse().ok()?, 53))
    })
}

/// Listen on 127.0.0.1 and ::1. A failed ::1 bind (IPv6 turned off) is logged and skipped;
/// Err only if 127.0.0.1 failed, and then nothing was spawned.
async fn serve(policy: Shared, port: u16) -> anyhow::Result<()> {
    // Per child: a flood of queries is dropped instead of using up the service's file
    // descriptors, which would break filtering for every child.
    let inflight = Arc::new(tokio::sync::Semaphore::new(MAX_INFLIGHT));
    for ip in ["127.0.0.1", "::1"] {
        let addr = SocketAddr::new(ip.parse()?, port);
        let bound = async { Ok::<_, std::io::Error>((UdpSocket::bind(addr).await?, TcpListener::bind(addr).await?)) };
        let (udp, tcp) = match bound.await {
            Ok(b) => b,
            Err(e) if ip == "::1" => {
                warn!(%addr, %e, "can't listen on IPv6, IPv4 only");
                continue;
            }
            Err(e) => return Err(e).with_context(|| format!("can't listen on {addr}")),
        };
        let udp = Arc::new(udp);
        let (p, sem) = (policy.clone(), inflight.clone());
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                let Ok((n, from)) = udp.recv_from(&mut buf).await else { continue };
                let Ok(permit) = sem.clone().try_acquire_owned() else { continue };
                let (udp, p, pkt) = (udp.clone(), p.clone(), buf[..n].to_vec());
                tokio::spawn(async move {
                    let _permit = permit;
                    let snapshot = p.read().unwrap().clone();
                    if let Some(r) = answer(&snapshot, current_upstream(), &pkt).await {
                        let _ = udp.send_to(&r, from).await;
                    }
                });
            }
        });
        let (p, sem) = (policy.clone(), inflight.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = tcp.accept().await else { continue };
                let Ok(permit) = sem.clone().try_acquire_owned() else { continue };
                let p = p.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    let mut len = [0u8; 2];
                    // ponytail: one query per TCP connection; pipelining if a client ever needs it.
                    let read = async {
                        s.read_exact(&mut len).await?;
                        let mut pkt = vec![0u8; u16::from_be_bytes(len) as usize];
                        s.read_exact(&mut pkt).await?;
                        std::io::Result::Ok(pkt)
                    };
                    let Ok(Ok(pkt)) = tokio::time::timeout(Duration::from_secs(5), read).await else { return };
                    let snapshot = p.read().unwrap().clone();
                    if let Some(r) = answer(&snapshot, current_upstream(), &pkt).await {
                        let _ = s.write_all(&(r.len() as u16).to_be_bytes()).await;
                        let _ = s.write_all(&r).await;
                    }
                });
            }
        });
    }
    Ok(())
}

const MAX_INFLIGHT: usize = 128;

/// Where queries go: the system's nameserver from resolv.conf, re-read every few seconds.
/// One per process (hearth-dns serves every child), so a static is enough.
static UPSTREAM: std::sync::RwLock<SocketAddr> =
    std::sync::RwLock::new(SocketAddr::V4(std::net::SocketAddrV4::new(std::net::Ipv4Addr::new(127, 0, 0, 53), 53)));

fn current_upstream() -> SocketAddr {
    *UPSTREAM.read().unwrap()
}

type Shared = Arc<std::sync::RwLock<Policy>>;

/// Serve every child in hearthd's web.json; re-read it every 3 s so rule changes from
/// the phone apply without a restart. Children who lose their web rules keep a listener,
/// but hearthd stops redirecting their traffic to it.
pub async fn run(path: PathBuf) -> anyhow::Result<()> {
    // At boot NetworkManager may not have written a nameserver yet: wait, don't crash-loop.
    let up = loop {
        match std::fs::read_to_string("/etc/resolv.conf").ok().as_deref().and_then(upstream) {
            Some(u) => break u,
            None => {
                warn!("no nameserver in /etc/resolv.conf yet, waiting");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    };
    *UPSTREAM.write().unwrap() = up;
    info!(%up, "forwarding to");
    // By (uid, port): a child whose port moved (children added or removed) gets a new listener.
    // ponytail: the old one stays bound until hearth-dns restarts; harmless, nothing is sent there.
    let mut live: HashMap<(u32, u16), Shared> = HashMap::new();
    let mut last = None;
    loop {
        match std::fs::read(&path) {
            Ok(bytes) if last.as_ref() != Some(&bytes) => match serde_json::from_slice::<Vec<WebPolicy>>(&bytes) {
                Ok(list) => {
                    let mut all_up = true;
                    for w in list {
                        let p = Policy {
                            user: w.user.clone(),
                            block: w.block.iter().map(|d| d.trim_end_matches('.').to_ascii_lowercase()).collect(),
                            safesearch: w.safesearch,
                        };
                        match live.get(&(w.uid, w.port)) {
                            Some(shared) => *shared.write().unwrap() = p,
                            None => {
                                let shared = Arc::new(std::sync::RwLock::new(p));
                                if let Err(e) = serve(shared.clone(), w.port).await {
                                    // One child's taken port mustn't stop the others; retried
                                    // on the next pass because `last` stays unset.
                                    error!(user = w.user, uid = w.uid, "{e:#}");
                                    all_up = false;
                                    continue;
                                }
                                live.insert((w.uid, w.port), shared);
                                info!(user = w.user, uid = w.uid, port = w.port, "resolver listening");
                            }
                        }
                    }
                    info!(children = live.len(), "web rules loaded");
                    if all_up {
                        last = Some(bytes);
                    }
                }
                Err(e) => warn!(%e, "web.json unreadable, keeping old rules"),
            },
            Ok(_) => {}
            Err(_) if last.is_none() => {} // hearthd hasn't written it yet
            Err(e) => warn!(%e, "web.json missing, keeping old rules"),
        }
        // Follow network changes (a laptop moving between home and school Wi-Fi).
        if let Some(new) = std::fs::read_to_string("/etc/resolv.conf").ok().as_deref().and_then(upstream)
            && new != current_upstream()
        {
            info!(%new, "nameserver changed, forwarding there now");
            *UPSTREAM.write().unwrap() = new;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// nftables ruleset for children with web rules: redirect their DNS (any server, UDP
/// and TCP, IPv4 and IPv6) to their resolver port, and reject DNS-over-TLS.
/// Applied atomically; replaces any previous Hearth table.
pub fn nft_rules(children: &[(u32, u16)]) -> String {
    let mut nat = String::new();
    let mut filter = String::new();
    for &(u, port) in children {
        nat += &format!("    meta skuid {u} meta l4proto {{ tcp, udp }} th dport 53 redirect to :{port}\n");
        filter += &format!("    meta skuid {u} meta l4proto {{ tcp, udp }} th dport 853 reject\n");
    }
    format!(
        "table inet hearth\ndelete table inet hearth\ntable inet hearth {{\n  chain dns {{\n    type nat hook output priority -100; policy accept;\n{nat}  }}\n  chain block {{\n    type filter hook output priority 0; policy accept;\n{filter}  }}\n}}\n"
    )
}

/// Is our table still loaded? (False if `nft` itself can't run; re-applying then just warns.)
pub async fn nft_present() -> bool {
    let out = tokio::process::Command::new("nft").args(["list", "table", "inet", "hearth"]).output().await;
    out.is_ok_and(|o| o.status.success())
}

pub async fn apply_nft(children: &[(u32, u16)]) {
    use tokio::process::Command;
    let rules = nft_rules(children);
    let child = Command::new("nft").args(["-f", "-"]).stdin(std::process::Stdio::piped()).spawn();
    let res = async {
        let mut c = child?;
        c.stdin.take().unwrap().write_all(rules.as_bytes()).await?;
        let st = c.wait().await?;
        anyhow::ensure!(st.success(), "nft exited with {st}");
        anyhow::Ok(())
    };
    match res.await {
        Ok(()) => info!(children = children.len(), "firewall rules applied"),
        Err(e) => warn!(%e, "firewall rules NOT applied: web filtering is off"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Policy {
        Policy { user: "a".into(), block: vec!["tiktok.com".into()], safesearch: true }
    }

    #[test]
    fn verdicts() {
        let v = |n| match p().verdict(n) {
            Verdict::Forward => "fwd".to_string(),
            Verdict::Block => "block".into(),
            Verdict::Rewrite(t) => t.into(),
        };
        assert_eq!(v("www.TikTok.com."), "block");
        assert_eq!(v("tiktok.com"), "block");
        assert_eq!(v("nottiktok.com"), "fwd");
        assert_eq!(v("use-application-dns.net."), "block");
        assert_eq!(v("dns.google"), "block");
        assert_eq!(v("mozilla.cloudflare-dns.com"), "block");
        assert_eq!(v("google.com.dns.google.example"), "fwd");
        assert_eq!(v("www.google.com."), "forcesafesearch.google.com");
        assert_eq!(v("www.google.co.uk"), "forcesafesearch.google.com");
        assert_eq!(v("mail.google.com"), "fwd");
        assert_eq!(v("www.youtube.com"), "restrictmoderate.youtube.com");
        assert_eq!(v("example.org"), "fwd");
        let off = Policy { safesearch: false, ..p() };
        assert!(matches!(off.verdict("www.google.com"), Verdict::Forward));
    }

    #[test]
    fn helpers() {
        let p = ports(&[1003, 1001, 1001, 1002]);
        assert_eq!((p[&1001], p[&1002], p[&1003]), (960, 961, 962));
        assert!(ports(&(1000..1100).collect::<Vec<_>>()).values().all(|&x| x < 1024));
        assert_eq!(upstream("# x\nnameserver 127.0.0.53\noptions edns0\n"), Some("127.0.0.53:53".parse().unwrap()));
        assert_eq!(upstream("nameserver fe80::1%eth0\n"), Some("[fe80::1]:53".parse().unwrap()));
        let r = nft_rules(&[(1001, 960)]);
        assert!(r.contains("meta skuid 1001 meta l4proto { tcp, udp } th dport 53 redirect to :960"));
        assert!(r.contains("dport 853 reject"));
    }

    #[tokio::test]
    async fn block_answer() {
        let mut q = Message::new(7, hickory_proto::op::MessageType::Query, hickory_proto::op::OpCode::Query);
        q.add_query(hickory_proto::op::Query::query(
            Name::from_ascii("www.tiktok.com.").unwrap(),
            hickory_proto::rr::RecordType::A,
        ));
        let r = answer(&p(), "127.0.0.1:9".parse().unwrap(), &q.to_vec().unwrap()).await.unwrap();
        let r = Message::from_vec(&r).unwrap();
        assert_eq!((r.metadata.id, r.metadata.response_code), (7, ResponseCode::NXDomain));
    }
}
