//! `hearthd dns`: the per-child filtering resolver. Runs as its own unprivileged
//! service (systemd DynamicUser), so DNS parsing never happens as root.
//! nftables (installed by hearthd, see `nft_rules`) redirects each child's port-53
//! traffic to that child's port; the port is how we know whose query it is.
//! With the hearth-network module, it also answers the home network on port 53 of the LAN
//! address: a device (by MAC) assigned to a child gets that child's web rules, and a device
//! with a bedtime gets no answers then (see `LAN_PATH`).
use hickory_proto::{
    op::{Message, ResponseCode},
    rr::{rdata::CNAME, Name, RData, Record},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};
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
    /// Ready-made lists on top of `block` (hearth_core::CATEGORIES).
    pub categories: Vec<String>,
    /// Allowlist mode: only names under `allow` resolve.
    pub allow_only: bool,
    pub allow: Vec<String>,
}

/// AI chat services (category "ai", hand-kept): blocked when a child has the category, and
/// otherwise noted as used ("which ones today", never what was said).
/// ponytail: hand-kept list; a downloaded one if it goes stale.
pub const AI_HOSTS: &[&str] = &[
    "chatgpt.com",
    "openai.com",
    "character.ai",
    "gemini.google.com",
    "claude.ai",
    "meta.ai",
    "copilot.microsoft.com",
    "perplexity.ai",
    "poe.com",
    "grok.com",
    "deepseek.com",
    "chat.mistral.ai",
    "pi.ai",
    "replika.com",
    "janitorai.com",
    "chai-research.com",
    "talkie-ai.com",
];

fn ai_host(name: &str) -> Option<&'static str> {
    AI_HOSTS.iter().copied().find(|d| under(name, d))
}

/// Where each category's list comes from: StevenBlack/hosts (MIT), hosts-file format,
/// refreshed daily. "malware" is the project's main list (malware, scams and ads).
const LIST_URLS: &[(&str, &str)] = &[
    ("adult", "https://raw.githubusercontent.com/StevenBlack/hosts/master/alternates/porn-only/hosts"),
    ("gambling", "https://raw.githubusercontent.com/StevenBlack/hosts/master/alternates/gambling-only/hosts"),
    ("social", "https://raw.githubusercontent.com/StevenBlack/hosts/master/alternates/social-only/hosts"),
    ("malware", "https://raw.githubusercontent.com/StevenBlack/hosts/master/hosts"),
];
const LIST_REFRESH: Duration = Duration::from_secs(24 * 3600);
const LIST_RETRY: Duration = Duration::from_secs(10 * 60);

/// Category -> its hosts. One per process, like UPSTREAM.
static LISTS: RwLock<BTreeMap<String, Arc<HashSet<String>>>> = RwLock::new(BTreeMap::new());

/// Hosts from a hosts file: "0.0.0.0 example.com" lines only (comments and the file's own
/// localhost lines skipped). The file comes from the internet: anything odd is dropped.
fn parse_hosts(text: &str) -> HashSet<String> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.split('#').next()?.split_whitespace();
            let (ip, host) = (it.next()?, it.next()?.to_ascii_lowercase());
            let ok = ip == "0.0.0.0"
                && host.contains('.')
                && host.len() <= 253
                && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                && host.parse::<std::net::IpAddr>().is_err();
            ok.then_some(host)
        })
        .collect()
}

/// The entry of `list` that `name` equals or sits under.
fn listed<'a>(list: &'a HashSet<String>, name: &str) -> Option<&'a String> {
    let mut n = name;
    while n.contains('.') {
        if let Some(hit) = list.get(n) {
            return Some(hit);
        }
        n = n.split_once('.')?.1;
    }
    None
}

fn list_cache(cat: &str) -> Option<PathBuf> {
    std::env::var_os("STATE_DIRECTORY").map(|d| PathBuf::from(d).join(format!("{cat}.hosts")))
}

/// Download one category's list (blocking: run off the async threads). Until the first
/// download works, the cached copy from an earlier run is used. True on success.
fn refresh_list(cat: &str, url: &str) -> bool {
    let cache = list_cache(cat);
    if !LISTS.read().unwrap().contains_key(cat)
        && let Some(text) = cache.as_ref().and_then(|p| std::fs::read_to_string(p).ok())
    {
        let set = parse_hosts(&text);
        info!(cat, hosts = set.len(), "list loaded from cache");
        LISTS.write().unwrap().insert(cat.into(), Arc::new(set));
    }
    let got = ureq::get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .call()
        .and_then(|r| r.into_body().read_to_string()); // ureq's default cap: 10 MB
    let text = match got {
        Ok(t) => t,
        Err(e) => {
            warn!(cat, %e, "list download failed, keeping the old one");
            return false;
        }
    };
    let set = parse_hosts(&text);
    // A broken or truncated download must not empty a list that worked.
    if set.len() < 100 {
        warn!(cat, hosts = set.len(), "downloaded list looks broken, keeping the old one");
        return false;
    }
    info!(cat, hosts = set.len(), "list updated");
    LISTS.write().unwrap().insert(cat.into(), Arc::new(set));
    if let Some(p) = cache {
        let tmp = p.with_extension("tmp");
        if let Err(e) = std::fs::write(&tmp, &text).and_then(|()| std::fs::rename(&tmp, &p)) {
            warn!(cat, %e, "list not cached");
        }
    }
    true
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
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub allow_only: bool,
    #[serde(default)]
    pub allow: Vec<String>,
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
    /// The blocklist entry it matched; None for the DNS-over-HTTPS hosts (blocked for every
    /// filtered child, not counted: browsers look them up on their own).
    Block(Option<String>),
    Rewrite(&'static str),
}

/// Where hearth-dns leaves today's blocked lookups for hearthd (its RuntimeDirectory).
pub const BLOCKED_PATH: &str = "/run/hearth-dns/blocked.json";
/// Different sites counted per child a day; more are dropped (a flood can't grow the file).
const MAX_SITES: usize = 200;

/// One child's blocked lookups today: blocklist entry -> lookups; and AI chat services used.
#[derive(serde::Serialize, serde::Deserialize, Default, Clone, PartialEq, Debug)]
pub struct DayBlocks {
    pub day: String,
    pub sites: BTreeMap<String, u32>,
    #[serde(default)]
    pub ai: BTreeSet<String>,
}

/// User -> today's blocked lookups. One per process, like UPSTREAM.
static BLOCKED: Mutex<BTreeMap<String, DayBlocks>> = Mutex::new(BTreeMap::new());

fn count(all: &mut BTreeMap<String, DayBlocks>, day: &str, user: &str, site: String) {
    let d = all.entry(user.into()).or_default();
    if d.day != day {
        *d = DayBlocks { day: day.into(), ..Default::default() };
    }
    if d.sites.len() < MAX_SITES || d.sites.contains_key(&site) {
        *d.sites.entry(site).or_default() += 1;
    }
}

fn count_ai(all: &mut BTreeMap<String, DayBlocks>, day: &str, user: &str, host: &str) {
    let d = all.entry(user.into()).or_default();
    if d.day != day {
        *d = DayBlocks { day: day.into(), ..Default::default() };
    }
    d.ai.insert(host.into()); // at most AI_HOSTS.len() entries
}

/// For hearthd: AI chat services each child used today (only names from AI_HOSTS count).
pub fn ai_today(path: &Path, day: &str) -> HashMap<String, Vec<String>> {
    let Ok(bytes) = std::fs::read(path) else { return HashMap::new() };
    let Ok(all) = serde_json::from_slice::<BTreeMap<String, DayBlocks>>(&bytes) else { return HashMap::new() };
    all.into_iter()
        .filter(|(_, d)| d.day == day)
        .map(|(user, d)| (user, d.ai.into_iter().filter(|h| AI_HOSTS.contains(&h.as_str())).collect()))
        .collect()
}

/// For hearthd: today's blocked sites per child, most looked up first, and how many different
/// ones. The file comes from the unprivileged resolver, so sizes are checked.
pub fn blocked_today(path: &Path, day: &str) -> HashMap<String, (Vec<String>, u32)> {
    let Ok(bytes) = std::fs::read(path) else { return HashMap::new() };
    let Ok(all) = serde_json::from_slice::<BTreeMap<String, DayBlocks>>(&bytes) else { return HashMap::new() };
    all.into_iter()
        .filter(|(_, d)| d.day == day)
        .map(|(user, d)| {
            let mut sites: Vec<_> = d.sites.into_iter().filter(|(s, _)| s.len() <= 255).collect();
            sites.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            let n = sites.len().min(MAX_SITES) as u32;
            (user, (sites.into_iter().take(10).map(|(s, _)| s).collect(), n))
        })
        .collect()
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
        // Allowlist mode: anything else is blocked, and counted under its own name, so the
        // parent sees in "Blocked today" what an allowed site also needs (its CDN, fonts).
        if self.allow_only && !self.allow.iter().any(|d| under(&name, d)) {
            return Verdict::Block(Some(name));
        }
        let doh = || DOH_HOSTS.iter().any(|d| under(&name, d));
        if let Some(d) = self.block.iter().find(|d| under(&name, d)) {
            return Verdict::Block(Some(d.clone()));
        }
        if self.categories.iter().any(|c| c == "ai")
            && let Some(host) = ai_host(&name)
        {
            return Verdict::Block(Some(host.into()));
        }
        let lists = LISTS.read().unwrap();
        for c in &self.categories {
            if let Some(hit) = lists.get(c).and_then(|l| listed(l, &name)) {
                return Verdict::Block(Some(hit.clone()));
            }
        }
        drop(lists);
        if under(&name, DOH_CANARY) || doh() {
            return Verdict::Block(None);
        }
        match self.safesearch.then(|| safesearch(&name)).flatten() {
            Some(target) => Verdict::Rewrite(target),
            None => Verdict::Forward,
        }
    }
}

/// Whose rules a query gets.
enum Who {
    Child(Policy),
    /// A home-network device with no child's rules: forwarded as is.
    Open,
    /// A home-network device in its bedtime: no answers.
    Off,
}

/// Answer one query packet. None = drop (unparseable, or upstream silent).
async fn answer(who: &Who, upstream: SocketAddr, packet: &[u8]) -> Option<Vec<u8>> {
    let query = Message::from_vec(packet).ok()?;
    // Only the first question is checked, so refuse to forward a packet with more.
    let [q] = query.queries.as_slice() else { return None };
    let q = q.clone();
    let verdict = match who {
        Who::Child(policy) => policy.verdict(&q.name().to_ascii()),
        Who::Open => Verdict::Forward,
        Who::Off => Verdict::Block(None),
    };
    if let (Who::Child(policy), Verdict::Forward | Verdict::Rewrite(_)) = (who, &verdict)
        && let Some(host) = ai_host(&q.name().to_ascii().trim_end_matches('.').to_ascii_lowercase())
    {
        count_ai(&mut BLOCKED.lock().unwrap(), &crate::today(), &policy.user, host);
    }
    match verdict {
        Verdict::Forward => forward(upstream, packet).await,
        Verdict::Block(site) => {
            if let Who::Child(policy) = who {
                info!(user = policy.user, name = %q.name(), "blocked");
                if let Some(site) = site {
                    count(&mut BLOCKED.lock().unwrap(), &crate::today(), &policy.user, site);
                }
            }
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

/// Who a query from this address is for.
type Pick = Arc<dyn Fn(IpAddr) -> Option<Who> + Send + Sync>;

/// One child's resolver: 127.0.0.1 and ::1 on their port.
async fn serve(policy: Shared, port: u16) -> anyhow::Result<()> {
    let pick: Pick = Arc::new(move |_| Some(Who::Child(policy.read().unwrap().clone())));
    listen(&["127.0.0.1", "::1"], port, pick).await
}

/// Listen on each of `ips` (UDP and TCP). A failed ::1 bind (IPv6 turned off) is logged and
/// skipped; Err if any other failed, and then nothing more was spawned. `pick` None = drop.
async fn listen(ips: &[&str], port: u16, pick: Pick) -> anyhow::Result<()> {
    // Per listener: a flood of queries is dropped instead of using up the service's file
    // descriptors, which would break filtering for every child.
    let inflight = Arc::new(tokio::sync::Semaphore::new(MAX_INFLIGHT));
    for ip in ips {
        let addr = SocketAddr::new(ip.parse()?, port);
        let bound = async { Ok::<_, std::io::Error>((UdpSocket::bind(addr).await?, TcpListener::bind(addr).await?)) };
        let (udp, tcp) = match bound.await {
            Ok(b) => b,
            Err(e) if *ip == "::1" => {
                warn!(%addr, %e, "can't listen on IPv6, IPv4 only");
                continue;
            }
            Err(e) => return Err(e).with_context(|| format!("can't listen on {addr}")),
        };
        let udp = Arc::new(udp);
        let (p, sem) = (pick.clone(), inflight.clone());
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                let Ok((n, from)) = udp.recv_from(&mut buf).await else { continue };
                let Ok(permit) = sem.clone().try_acquire_owned() else { continue };
                let Some(who) = p(from.ip()) else { continue };
                let (udp, pkt) = (udp.clone(), buf[..n].to_vec());
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Some(r) = answer(&who, current_upstream(), &pkt).await {
                        let _ = udp.send_to(&r, from).await;
                    }
                });
            }
        });
        let (p, sem) = (pick.clone(), inflight.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut s, from)) = tcp.accept().await else { continue };
                let Ok(permit) = sem.clone().try_acquire_owned() else { continue };
                let Some(who) = p(from.ip()) else { continue };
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
                    if let Some(r) = answer(&who, current_upstream(), &pkt).await {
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

/// Written by the hearth-network module: the LAN address to answer on, and the devices it
/// knows. Absent = no home-network resolver.
pub const LAN_PATH: &str = "/run/hearth-network/lan.json";

#[derive(serde::Deserialize, Clone, Default, PartialEq)]
pub struct Lan {
    /// IPv4 address of this machine on the home network.
    pub listen: String,
    pub devices: Vec<LanDevice>,
}

#[derive(serde::Deserialize, Clone, Default, PartialEq)]
pub struct LanDevice {
    /// "aa:bb:cc:dd:ee:ff", lower case.
    pub mac: String,
    /// The child whose web rules it gets ("" = none).
    #[serde(default)]
    pub user: String,
    /// "HH:MM-HH:MM", may cross midnight: no answers then ("" = none).
    #[serde(default)]
    pub off: String,
}

/// The LAN devices and every child's web rules, for the home-network listener.
static LAN: RwLock<(Vec<LanDevice>, Vec<Policy>)> = RwLock::new((Vec::new(), Vec::new()));

/// MAC of `ip` from the kernel's ARP table (/proc/net/arp), lower case.
fn mac_of(arp: &str, ip: &str) -> Option<String> {
    arp.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() >= 4 && f[0] == ip && f[3] != "00:00:00:00:00:00").then(|| f[3].to_ascii_lowercase())
    })
}

/// `now` inside "HH:MM-HH:MM" (which may cross midnight, 21:00-07:00).
fn in_window(window: &str, now: chrono::NaiveTime) -> bool {
    let Some((a, b)) = window.split_once('-') else { return false };
    let t = |s: &str| chrono::NaiveTime::parse_from_str(s.trim(), "%H:%M").ok();
    match (t(a), t(b)) {
        (Some(a), Some(b)) if a <= b => now >= a && now < b,
        (Some(a), Some(b)) => now >= a || now < b,
        _ => false,
    }
}

/// Only the home network gets answers (not a resolver open to the internet).
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_link_local() || v.is_loopback(),
        IpAddr::V6(_) => false, // ponytail: IPv4 only; the MAC comes from the ARP table
    }
}

/// Whose rules a home-network query gets: by its MAC, the device's bedtime, then its child.
fn lan_who(ip: IpAddr, arp: &str, devices: &[LanDevice], policies: &[Policy], now: chrono::NaiveTime) -> Option<Who> {
    if !private(ip) {
        return None;
    }
    let mac = mac_of(arp, &ip.to_string());
    let Some(d) = mac.and_then(|m| devices.iter().find(|d| d.mac == m)) else { return Some(Who::Open) };
    if !d.off.is_empty() && in_window(&d.off, now) {
        return Some(Who::Off);
    }
    Some(policies.iter().find(|p| p.user == d.user && !d.user.is_empty()).map_or(Who::Open, |p| Who::Child(p.clone())))
}

async fn serve_lan(addr: &str) -> anyhow::Result<()> {
    let pick: Pick = Arc::new(|ip| {
        let arp = std::fs::read_to_string("/proc/net/arp").unwrap_or_default(); // ponytail: read per query; small
        let lan = LAN.read().unwrap();
        lan_who(ip, &arp, &lan.0, &lan.1, chrono::Local::now().time())
    });
    listen(&[addr], 53, pick).await
}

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
    let mut written = Vec::new();
    // Categories some child uses, and when each is due for download.
    let mut wanted = BTreeSet::new();
    let next: Arc<Mutex<HashMap<&'static str, Instant>>> = Default::default();
    let (mut lan_last, mut lan_listening) = (None::<Vec<u8>>, String::new());
    loop {
        // The home-network resolver (hearth-network module): devices change, the listener
        // starts once there is an address. ponytail: a changed address gets a new listener;
        // the old one stays bound until a restart.
        if let Ok(bytes) = std::fs::read(LAN_PATH)
            && lan_last.as_ref() != Some(&bytes)
        {
            match serde_json::from_slice::<Lan>(&bytes) {
                Ok(lan) => {
                    LAN.write().unwrap().0 = lan.devices;
                    if !lan.listen.is_empty() && lan.listen != lan_listening {
                        match serve_lan(&lan.listen).await {
                            Ok(()) => {
                                info!(listen = lan.listen, "home-network resolver listening");
                                lan_listening = lan.listen.clone();
                            }
                            Err(e) => error!("{e:#}: home-network resolver not listening"),
                        }
                    }
                    if lan_listening == lan.listen || lan.listen.is_empty() {
                        lan_last = Some(bytes);
                    }
                }
                Err(e) => warn!(%e, "lan.json unreadable"),
            }
        }
        for &(cat, url) in LIST_URLS {
            let due = next.lock().unwrap().get(cat).is_none_or(|t| Instant::now() >= *t);
            if wanted.contains(cat) && due {
                next.lock().unwrap().insert(cat, Instant::now() + LIST_RETRY); // also: in flight
                let next = next.clone();
                tokio::task::spawn_blocking(move || {
                    if refresh_list(cat, url) {
                        next.lock().unwrap().insert(cat, Instant::now() + LIST_REFRESH);
                    }
                });
            }
        }
        // Hand today's counts to hearthd when they changed.
        let now = serde_json::to_vec(&*BLOCKED.lock().unwrap()).unwrap_or_default();
        if now != written {
            let tmp = Path::new(BLOCKED_PATH).with_extension("tmp");
            match std::fs::write(&tmp, &now).and_then(|()| std::fs::rename(&tmp, BLOCKED_PATH)) {
                Ok(()) => {}
                Err(e) => warn!(%e, path = BLOCKED_PATH, "blocked counts not written"),
            }
            written = now; // tried again at the next change, not every 3 s
        }
        match std::fs::read(&path) {
            Ok(bytes) if last.as_ref() != Some(&bytes) => match serde_json::from_slice::<Vec<WebPolicy>>(&bytes) {
                Ok(list) => {
                    wanted = list.iter().flat_map(|w| w.categories.iter().cloned()).collect();
                    let mut all_up = true;
                    let mut lan_policies = Vec::new();
                    for w in list {
                        let p = Policy {
                            user: w.user.clone(),
                            block: w.block.iter().map(|d| d.trim_end_matches('.').to_ascii_lowercase()).collect(),
                            safesearch: w.safesearch,
                            categories: w.categories.clone(),
                            allow_only: w.allow_only,
                            allow: w.allow.iter().map(|d| d.trim_end_matches('.').to_ascii_lowercase()).collect(),
                        };
                        lan_policies.push(p.clone());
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
                    LAN.write().unwrap().1 = lan_policies;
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
        Policy { user: "a".into(), block: vec!["tiktok.com".into()], safesearch: true, categories: vec![], allow_only: false, allow: vec![] }
    }

    #[test]
    fn home_network() {
        let arp = "IP address       HW type     Flags       HW address            Mask     Device\n\
                   192.168.1.20     0x1         0x2         AA:BB:CC:00:00:01     *        wlan0\n\
                   192.168.1.21     0x1         0x2         aa:bb:cc:00:00:02     *        wlan0\n\
                   192.168.1.22     0x1         0x0         00:00:00:00:00:00     *        wlan0\n";
        assert_eq!(mac_of(arp, "192.168.1.20").as_deref(), Some("aa:bb:cc:00:00:01"));
        assert_eq!(mac_of(arp, "192.168.1.22"), None, "incomplete entry");
        let t = |h, m| chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert!(in_window("21:00-07:00", t(23, 0)) && in_window("21:00-07:00", t(6, 59)) && !in_window("21:00-07:00", t(7, 0)));
        assert!(in_window("12:00-13:00", t(12, 30)) && !in_window("12:00-13:00", t(13, 0)));
        assert!(!in_window("", t(12, 0)) && !in_window("nonsense", t(12, 0)));

        let devices = vec![
            LanDevice { mac: "aa:bb:cc:00:00:01".into(), user: "a".into(), off: "21:00-07:00".into() },
            LanDevice { mac: "aa:bb:cc:00:00:02".into(), user: "nobody".into(), off: String::new() },
        ];
        let pol = vec![p()];
        let who = |ip: &str, h| lan_who(ip.parse().unwrap(), arp, &devices, &pol, t(h, 0));
        assert!(matches!(who("192.168.1.20", 12), Some(Who::Child(c)) if c.user == "a"), "the child's rules");
        assert!(matches!(who("192.168.1.20", 22), Some(Who::Off)), "bedtime");
        assert!(matches!(who("192.168.1.21", 12), Some(Who::Open)), "a child without web rules");
        assert!(matches!(who("192.168.1.99", 12), Some(Who::Open)), "unknown device");
        assert!(who("8.8.8.8", 12).is_none(), "not the home network");
    }

    #[test]
    fn verdicts() {
        let v = |n| match p().verdict(n) {
            Verdict::Forward => "fwd".to_string(),
            Verdict::Block(Some(site)) => format!("block {site}"),
            Verdict::Block(None) => "block".into(),
            Verdict::Rewrite(t) => t.into(),
        };
        assert_eq!(v("www.TikTok.com."), "block tiktok.com");
        assert_eq!(v("tiktok.com"), "block tiktok.com");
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
        let only = Policy { allow_only: true, allow: vec!["pbskids.org".into(), "google.com".into()], ..p() };
        assert!(matches!(only.verdict("www.pbskids.org"), Verdict::Forward));
        assert!(matches!(only.verdict("Example.org."), Verdict::Block(Some(ref s)) if s == "example.org"), "counted by name");
        assert!(matches!(only.verdict("www.google.com"), Verdict::Rewrite("forcesafesearch.google.com")), "SafeSearch still applies");
        let empty = Policy { allow_only: true, ..p() };
        assert!(matches!(empty.verdict("pbskids.org"), Verdict::Block(_)), "an empty allowlist allows nothing");
    }

    #[test]
    fn category_lists() {
        let text = "# Title: x\n127.0.0.1 localhost.localdomain\n0.0.0.0 0.0.0.0\n0.0.0.0 Bad.Example # comment\n0.0.0.0 1.2.3.4\n0.0.0.0 evil site.com\n0.0.0.0 x/../y.com\n0.0.0.0 casino.test\n";
        let set = parse_hosts(text);
        assert_eq!(set, HashSet::from(["bad.example".to_string(), "casino.test".to_string()]));
        assert_eq!(listed(&set, "www.bad.example").map(String::as_str), Some("bad.example"));
        assert_eq!(listed(&set, "notbad.example"), None);
        assert_eq!(listed(&set, "example"), None);
        LISTS.write().unwrap().insert("gambling".into(), Arc::new(set));
        let on = Policy { categories: vec!["gambling".into()], ..p() };
        assert!(matches!(on.verdict("live.casino.test"), Verdict::Block(Some(ref s)) if s == "casino.test"));
        assert!(matches!(p().verdict("live.casino.test"), Verdict::Forward), "only for children with the category");
        let missing = Policy { categories: vec!["adult".into()], ..p() };
        assert!(matches!(missing.verdict("example.org"), Verdict::Forward), "a list not downloaded yet blocks nothing");
    }

    #[test]
    fn blocked_counts() {
        let mut all = BTreeMap::new();
        for _ in 0..3 {
            count(&mut all, "2026-12-17", "mia", "tiktok.com".into());
        }
        count(&mut all, "2026-12-17", "mia", "roblox.com".into());
        count(&mut all, "2026-12-16", "leo", "tiktok.com".into());
        for i in 0..MAX_SITES + 5 {
            count(&mut all, "2026-12-17", "flood", format!("s{i}.example"));
        }
        assert_eq!(all["flood"].sites.len(), MAX_SITES);
        let path = std::env::temp_dir().join(format!("hearth-blocked-{}.json", std::process::id()));
        std::fs::write(&path, serde_json::to_vec(&all).unwrap()).unwrap();
        let today = blocked_today(&path, "2026-12-17");
        assert_eq!(today["mia"], (vec!["tiktok.com".to_string(), "roblox.com".to_string()], 2));
        assert!(!today.contains_key("leo"), "yesterday's counts are not today's");
        assert_eq!(today["flood"].0.len(), 10);
        count(&mut all, "2026-12-18", "mia", "roblox.com".into());
        assert_eq!(all["mia"].sites.len(), 1, "a new day starts from zero");
        std::fs::remove_file(path).unwrap();
        assert!(blocked_today(Path::new("/nonexistent"), "2026-12-17").is_empty());
    }

    #[test]
    fn ai_chat() {
        let mut pol = p();
        assert!(matches!(pol.verdict("chatgpt.com"), Verdict::Forward), "noted, not blocked, without the category");
        pol.categories = vec!["ai".into()];
        assert!(matches!(pol.verdict("ab.Chat.Mistral.AI."), Verdict::Block(Some(s)) if s == "chat.mistral.ai"));
        assert!(matches!(pol.verdict("mistral.ai"), Verdict::Forward), "only the chat host");
        let mut all = BTreeMap::new();
        count_ai(&mut all, "2026-12-18", "mia", "claude.ai");
        count_ai(&mut all, "2026-12-18", "mia", "claude.ai");
        all.get_mut("mia").unwrap().ai.insert("evil.example".into()); // a tampered file
        let path = std::env::temp_dir().join(format!("hearth-ai-{}.json", std::process::id()));
        std::fs::write(&path, serde_json::to_vec(&all).unwrap()).unwrap();
        assert_eq!(ai_today(&path, "2026-12-18")["mia"], vec!["claude.ai".to_string()]);
        assert!(ai_today(&path, "2026-12-19").is_empty());
        std::fs::remove_file(path).unwrap();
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
        let r = answer(&Who::Child(p()), "127.0.0.1:9".parse().unwrap(), &q.to_vec().unwrap()).await.unwrap();
        let r = Message::from_vec(&r).unwrap();
        assert_eq!((r.metadata.id, r.metadata.response_code), (7, ResponseCode::NXDomain));
    }
}
