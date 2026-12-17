//! Talking to the parent's phone(s) through an ntfy relay. Everything except pairing
//! requests is end-to-end encrypted with hearth-core; the relay sees envelopes only.
use anyhow::{Context, Result};
use hearth_core::{Body, Channel, Identity, PairOffer, PairRequest, Peer};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Kept in /var/lib/hearth/relay.json (0600, root). Holds the PC's private key.
#[derive(Serialize, Deserialize)]
struct State {
    identity: String,
    topic: String,
    peers: Vec<Peer>,
    /// Phone public key -> UnifiedPush endpoint (wake-ups while the app is closed).
    #[serde(default)]
    push: std::collections::HashMap<String, String>,
    /// Phone public key -> what its last Hello said it understands. A phone missing here
    /// is protocol 1: send it nothing newer than the variants that existed then.
    #[serde(default)]
    caps: std::collections::HashMap<String, Hello>,
}

/// What a phone's Hello said.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Hello {
    pub proto: u16,
    pub caps: Vec<String>,
}



/// The paired phones in relay.json for `hearthd export`: names, public keys, push
/// endpoints and what they understand. The PC's own secret key is left out.
pub fn export(path: &Path) -> anyhow::Result<serde_json::Value> {
    let st: State = serde_json::from_slice(&fs::read(path)?)?;
    Ok(serde_json::json!({
        "topic": st.topic,
        "phones": st.peers.iter().map(|p| serde_json::json!({ "name": p.name, "public_key": p.public })).collect::<Vec<_>>(),
        "push": st.push,
        "caps": st.caps,
    }))
}

pub struct Relay {
    url: String,
    path: PathBuf,
    identity: Identity,
    topic: String,
    peers: Vec<Peer>,
    push: std::collections::HashMap<String, String>,
    caps: std::collections::HashMap<String, Hello>,
    offer: Option<(PairOffer, Instant)>,
}

/// How long a QR code stays valid.
const OFFER_TTL: Duration = Duration::from_secs(10 * 60);

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

impl Relay {
    pub fn open(url: &str, path: &Path) -> Result<Self> {
        let (identity, topic, peers, push, caps) = match fs::read_to_string(path) {
            Ok(s) => {
                let st: State = serde_json::from_str(&s).context("relay.json")?;
                let key = {
                    use base64::Engine;
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&st.identity)?
                };
                (Identity::from_bytes(key.try_into().map_err(|_| anyhow::anyhow!("bad key"))?), st.topic, st.peers, st.push, st.caps)
            }
            Err(_) => {
                let id = Identity::generate();
                let topic = PairOffer::new(&id, url, None).topic;
                (id, topic, Vec::new(), Default::default(), Default::default())
            }
        };
        let r = Self { url: url.trim_end_matches('/').into(), path: path.into(), identity, topic, peers, push, caps, offer: None };
        r.save()?;
        Ok(r)
    }

    fn save(&self) -> Result<()> {
        let st = State { identity: b64(&self.identity.to_bytes()), topic: self.topic.clone(), peers: self.peers.clone(), push: self.push.clone(), caps: self.caps.clone() };
        hearth_core::replace_file(&self.path, &serde_json::to_vec_pretty(&st)?)?; // a crash never leaves half a key file
        Ok(())
    }

    pub fn paired(&self) -> usize {
        self.peers.len()
    }

    /// Paired phones: (public key, name). The name is the phone's own choice and gets printed
    /// in a terminal, so control characters (escape sequences) are dropped and it's capped.
    pub fn phones(&self) -> Vec<(String, String)> {
        self.peers.iter().map(|p| (p.public.clone(), p.name.chars().filter(|c| !c.is_control()).take(40).collect())).collect()
    }

    /// Forget the one phone whose public key starts with `key`. From then on the PC drops
    /// everything it sends and seals nothing for it, so it can neither read nor command.
    /// ponytail: the topic stays; rotating it only stops a removed phone posting junk to the
    /// relay, and would need the remaining phones told the new one.
    pub fn unpair(&mut self, key: &str) -> Result<String, String> {
        let hits: Vec<usize> = (0..self.peers.len()).filter(|&i| self.peers[i].public.starts_with(key)).collect();
        let [i] = hits[..] else {
            return Err(match hits.len() {
                0 => format!("no paired phone with key {key}"),
                _ => format!("{key} matches {} phones, give more of the key", hits.len()),
            });
        };
        let gone = self.peers.remove(i);
        self.push.remove(&gone.public);
        self.caps.remove(&gone.public);
        self.save().map_err(|e| format!("{e:#}"))?;
        info!(phone = gone.name, key = &gone.public[..8.min(gone.public.len())], "phone unpaired");
        Ok(gone.public)
    }

    /// New one-time pairing code (replaces any earlier one). Returns the QR payload.
    pub fn start_pairing(&mut self) -> String {
        let offer = PairOffer::new(&self.identity, &self.url, Some(self.topic.clone()));
        let qr = offer.to_qr();
        self.offer = Some((offer, Instant::now()));
        qr
    }

    /// Send a message to every paired phone.
    pub fn broadcast(&mut self, body: Body) {
        for i in 0..self.peers.len() {
            self.seal_and_send(i, &body);
        }
    }

    /// Send to the phones whose last Hello passes `wanted` (phones that never sent Hello
    /// don't). Returns how many.
    pub fn broadcast_where(&mut self, body: Body, wanted: impl Fn(&Hello) -> bool) -> u32 {
        let mut n = 0;
        for i in 0..self.peers.len() {
            if self.caps.get(&self.peers[i].public).is_some_and(&wanted) {
                self.seal_and_send(i, &body);
                n += 1;
            }
        }
        n
    }

    /// A paired phone's name (cleaned like `phones`), or "a phone".
    pub fn name_of(&self, key: &str) -> String {
        self.phones().into_iter().find(|(k, _)| k == key).map_or_else(|| "a phone".into(), |(_, n)| n)
    }

    /// Like broadcast_where, but not to `except` (the phone that did it already knows).
    pub fn broadcast_others(&mut self, body: Body, except: &str, wanted: impl Fn(&Hello) -> bool) {
        for i in 0..self.peers.len() {
            if self.peers[i].public != except && self.caps.get(&self.peers[i].public).is_some_and(&wanted) {
                self.seal_and_send(i, &body);
            }
        }
    }

    /// Answer one phone only (replies to its questions). Every post counts against the
    /// relay's per-IP rate limit, which the PC and phones often share behind one router.
    pub fn send(&mut self, to: &str, body: Body) {
        if let Some(i) = self.peers.iter().position(|p| p.public == to) {
            self.seal_and_send(i, &body);
        }
    }

    fn seal_and_send(&mut self, i: usize, body: &Body) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        match Channel::new(&self.identity, &mut self.peers[i]).and_then(|mut c| c.seal(body.clone(), now)) {
            Ok(env) => {
                // Counter saved before it leaves: a crash after sending must not make the
                // next run reuse sequence numbers (the phone would drop those as replays).
                self.save_or_warn();
                // Requests also wake a closed app: the same sealed envelope goes to
                // the phone's push endpoint. Nothing readable leaves the PC.
                if matches!(body, Body::ExtensionRequest { .. }) {
                    if let Some(ep) = self.push.get(&self.peers[i].public) {
                        post(ep.clone(), env.clone());
                    }
                }
                publish(&self.url, &self.topic, env)
            }
            Err(e) => warn!(%e, "seal failed"),
        }
    }

    fn save_or_warn(&self) {
        if let Err(e) = self.save() {
            warn!(%e, "relay state not saved");
        }
    }

    /// Handle one message from the relay. Returns the sender's public key and the
    /// decrypted body, for messages from paired phones.
    pub fn receive(&mut self, text: &str) -> Option<(String, Body)> {
        if let Ok(req) = serde_json::from_str::<PairRequest>(text) {
            let Some((offer, at)) = &self.offer else { return None };
            if at.elapsed() > OFFER_TTL {
                self.offer = None;
                return None;
            }
            match offer.verify(&req) {
                Ok(peer) => {
                    info!(phone = peer.name, "phone paired");
                    let from = peer.public.clone();
                self.peers.retain(|p| p.public != peer.public);
                    self.peers.push(peer);
                    self.offer = None; // one-time
                    let _ = self.save();
                    return Some((from, Body::GetStatus)); // greet the new phone with a status
                }
                Err(e) => warn!(%e, "pairing request rejected"),
            }
            return None;
        }
        let from = serde_json::from_str::<hearth_core::Envelope>(text).ok()?.from;
        let me = b64(&self.identity.public());
        if from == me {
            return None; // our own message echoed by the topic
        }
        let peer = self.peers.iter_mut().find(|p| p.public == from)?;
        let res = Channel::new(&self.identity, peer).and_then(|mut c| c.open(text));
        if res.is_ok() {
            // Only for real messages: anyone can post junk "from" a phone's public key.
            let _ = self.save();
        }
        match res {
            Ok(Body::SetPush { endpoint }) => {
                match endpoint.filter(|e| push_endpoint_ok(e)) {
                    Some(e) => {
                        info!(phone = from.get(..8).unwrap_or(""), "push endpoint set");
                        self.push.insert(from, e);
                    }
                    None => {
                        self.push.remove(&from);
                    }
                }
                let _ = self.save();
                None
            }
            Ok(Body::Hello { proto, caps }) => {
                let hello = Hello { proto, caps };
                if self.caps.get(&from) != Some(&hello) {
                    info!(phone = from.get(..8).unwrap_or(""), proto, caps = ?hello.caps, "phone hello");
                    self.caps.insert(from.clone(), hello);
                    let _ = self.save();
                }
                // Only phones that sent Hello get one back: older apps can't open it.
                self.send(&from, Body::Hello { proto: hearth_core::PROTO, caps: crate::modules::caps() });
                None
            }
            Ok(Body::Unknown) => {
                info!(phone = from.get(..8).unwrap_or(""), "message type from a newer app ignored");
                None
            }
            Ok(b) => Some((from, b)),
            Err(e) => {
                warn!(%e, "message from phone rejected");
                None
            }
        }
    }

    /// Subscribe to the topic on a thread (ureq is blocking) and forward messages.
    /// Reconnects with backoff; resumes from the last seen message id so nothing sent
    /// while disconnected is lost (duplicates are rejected by sequence numbers).
    pub fn subscribe(&self, tx: mpsc::UnboundedSender<String>) {
        let url = format!("{}/{}/json", self.url, self.topic);
        std::thread::spawn(move || {
            #[derive(Deserialize)]
            struct Event {
                id: String,
                event: String,
                #[serde(default)]
                message: String,
            }
            // After a restart, catch up on what the phones sent while the PC was off; anything
            // already handled is rejected by the saved sequence numbers.
            let mut since = "12h".to_string();
            let mut backoff = 1;
            loop {
                // Bounded so a half-open connection (suspend, network change) can't hang here
                // forever: the stream is reopened from `since` every few minutes.
                let req = ureq::get(format!("{url}?since={since}")).config().timeout_connect(Some(Duration::from_secs(10)));
                match req.timeout_recv_body(Some(STREAM_MAX)).build().call() {
                    Ok(resp) => {
                        backoff = 1;
                        for line in BufReader::new(resp.into_body().into_reader()).lines() {
                            let Ok(line) = line else { break };
                            if let Ok(ev) = serde_json::from_str::<Event>(&line) {
                                if ev.event == "message" {
                                    since = ev.id;
                                    if tx.send(ev.message).is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => warn!(%e, "relay connection failed"),
                }
                std::thread::sleep(Duration::from_secs(backoff));
                backoff = (backoff * 2).min(60);
            }
        });
    }
}

/// Longest a relay subscription stays open before it's reopened (ntfy keepalives are 45 s).
pub const STREAM_MAX: Duration = Duration::from_secs(5 * 60);

/// A UnifiedPush endpoint is a plain http(s) URL chosen by the phone's distributor.
/// Only a paired (authenticated) phone can set one.
/// ponytail: no private-address filtering; a paired parent is trusted not to aim the
/// PC at its own LAN. Add it if phones ever come from less trusted places.
fn push_endpoint_ok(e: &str) -> bool {
    (e.starts_with("https://") || e.starts_with("http://")) && e.len() <= 2048 && !e.chars().any(char::is_whitespace)
}

fn post(url: String, body: String) {
    std::thread::spawn(move || {
        if let Err(e) = ureq::post(&url).config().timeout_global(Some(Duration::from_secs(15))).build().send(body) {
            warn!(%e, "push wake-up failed");
        }
    });
}

fn publish(url: &str, topic: &str, body: String) {
    let u = format!("{url}/{topic}");
    std::thread::spawn(move || {
        if let Err(e) = ureq::post(&u).config().timeout_global(Some(Duration::from_secs(15))).build().send(body) {
            warn!(%e, "relay publish failed");
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn push_endpoints() {
        assert!(super::push_endpoint_ok("https://ntfy.sh/upAbC123?up=1"));
        assert!(!super::push_endpoint_ok("file:///etc/shadow"));
        assert!(!super::push_endpoint_ok("https://x y"));
    }

    #[test]
    fn hello_is_remembered_per_phone() {
        use hearth_core::{Body, Channel, Identity, Peer};
        let dir = std::env::temp_dir().join(format!("hearth-hello-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relay.json");
        let mut r = super::Relay::open("https://relay.example", &path).unwrap();
        let phone = Identity::generate();
        let peer = |k: &[u8]| Peer { public: super::b64(k), name: "p".into(), sent: 0, received: 0, seen: 0 };
        r.peers.push(peer(&phone.public()));
        let mut to_pc = peer(&r.identity.public());
        let wire = Channel::new(&phone, &mut to_pc).unwrap().seal(Body::Hello { proto: 2, caps: vec!["learning.v1".into()] }, 1).unwrap();
        assert!(r.receive(&wire).is_none(), "Hello is handled by the relay, not passed on");
        let key = super::b64(&phone.public());
        assert_eq!(r.caps[&key], super::Hello { proto: 2, caps: vec!["learning.v1".into()] });
        // Module messages go only to phones whose app has the module.
        let msg = || Body::Module { id: "learning".into(), v: 1, payload: serde_json::json!({}) };
        assert_eq!(r.broadcast_where(msg(), |h| h.caps.iter().any(|c| c.starts_with("learning.v"))), 1);
        assert_eq!(r.broadcast_where(msg(), |h| h.caps.iter().any(|c| c.starts_with("route.v"))), 0);
        // A message type from a newer app is swallowed, not treated as tampering.
        #[derive(serde::Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Future {
            LockNow,
        }
        let wire = Channel::new(&phone, &mut to_pc).unwrap().seal(Future::LockNow, 2).unwrap();
        assert!(r.receive(&wire).is_none());
        assert_eq!(super::Relay::open("https://relay.example", &path).unwrap().caps.len(), 1, "persisted");
        r.unpair(&key).unwrap();
        assert!(r.caps.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unpair_needs_one_match() {
        let dir = std::env::temp_dir().join(format!("hearth-unpair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relay.json");
        let mut r = super::Relay::open("https://relay.example", &path).unwrap();
        let peer = |k: &str| hearth_core::Peer { public: k.into(), name: "p".into(), sent: 0, received: 0, seen: 0 };
        r.peers = vec![peer("abcd1111"), peer("abcd2222"), peer("ffff0000")];
        r.peers[0].name = "Mum\x1b[2J's phone".into();
        assert_eq!(r.phones()[0].1, "Mum[2J's phone"); // no escape reaches the terminal
        r.push.insert("ffff0000".into(), "https://push.example/x".into());
        assert!(r.unpair("abcd").unwrap_err().contains("2 phones"));
        assert!(r.unpair("0000").is_err()); // prefix, not substring
        assert_eq!(r.unpair("ffff").unwrap(), "ffff0000");
        assert!(r.push.is_empty());
        // Persisted: a restart doesn't bring the phone back.
        let again = super::Relay::open("https://relay.example", &path).unwrap();
        assert_eq!(again.phones().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
