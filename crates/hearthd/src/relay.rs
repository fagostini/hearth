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
    /// Children's phones (Hearth Kid, `hearthd pair --child`). Kept apart from `peers` so
    /// nothing meant for parents (status, rules, requests, alerts) ever reaches them, and
    /// the only thing they may send is their own usage.
    #[serde(default)]
    kids: Vec<Kid>,
    /// Phone public key -> the topic it is still on, after `topic` changed (a phone was
    /// unpaired) and until it says it moved. A phone that never does (older app) stays here.
    #[serde(default)]
    old: std::collections::HashMap<String, String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Kid {
    peer: Peer,
    /// The child this phone belongs to.
    user: String,
    /// When it last reported (unix seconds); 0 = not since this field existed.
    #[serde(default)]
    seen: u64,
    /// The parents were told it went quiet; cleared by its next report.
    #[serde(default)]
    quiet: bool,
}

/// A child's phone reports every 30 minutes when online; this long without one, the parents
/// hear about it (it's off, offline, or Hearth Kid was removed).
/// ponytail: fixed; a phone switched off every night alerts every morning. Per-child setting
/// if that annoys.
pub const QUIET_AFTER: u64 = 6 * 3600;

pub fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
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
        "child_phones": st.kids.iter().map(|k| serde_json::json!({ "name": k.peer.name, "public_key": k.peer.public, "child": k.user })).collect::<Vec<_>>(),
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
    kids: Vec<Kid>,
    old: std::collections::HashMap<String, String>,
    /// The topics to listen on, comma-separated, for the subscriber thread.
    sub: std::sync::Arc<std::sync::Mutex<String>>,
    /// The open pairing code, when it was made, and the child it's for (None: a parent).
    offer: Option<(PairOffer, Instant, Option<String>)>,
}

/// How long a QR code stays valid.
const OFFER_TTL: Duration = Duration::from_secs(10 * 60);

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

impl Relay {
    pub fn open(url: &str, path: &Path) -> Result<Self> {
        let (identity, topic, peers, push, caps, kids, old) = match fs::read_to_string(path) {
            Ok(s) => {
                let st: State = serde_json::from_str(&s).context("relay.json")?;
                let key = {
                    use base64::Engine;
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&st.identity)?
                };
                (Identity::from_bytes(key.try_into().map_err(|_| anyhow::anyhow!("bad key"))?), st.topic, st.peers, st.push, st.caps, st.kids, st.old)
            }
            Err(_) => {
                let id = Identity::generate();
                let topic = PairOffer::new(&id, url, None).topic;
                (id, topic, Vec::new(), Default::default(), Default::default(), Vec::new(), Default::default())
            }
        };
        let r = Self { url: url.trim_end_matches('/').into(), path: path.into(), identity, topic, peers, push, caps, kids, old, sub: Default::default(), offer: None };
        r.sync_sub();
        r.save()?;
        Ok(r)
    }

    fn save(&self) -> Result<()> {
        let st = State { identity: b64(&self.identity.to_bytes()), topic: self.topic.clone(), peers: self.peers.clone(), push: self.push.clone(), caps: self.caps.clone(), kids: self.kids.clone(), old: self.old.clone() };
        hearth_core::replace_file(&self.path, &serde_json::to_vec_pretty(&st)?)?; // a crash never leaves half a key file
        Ok(())
    }

    pub fn paired(&self) -> usize {
        self.peers.len()
    }

    /// Paired phones: (public key, name). The name is the phone's own choice and gets printed
    /// in a terminal, so control characters (escape sequences) are dropped and it's capped.
    pub fn phones(&self) -> Vec<(String, String)> {
        let clean = |n: &str| n.chars().filter(|c| !c.is_control()).take(40).collect::<String>();
        let parents = self.peers.iter().map(|p| (p.public.clone(), clean(&p.name)));
        parents.chain(self.kids.iter().map(|k| (k.peer.public.clone(), format!("{} ({}'s phone)", clean(&k.peer.name), k.user)))).collect()
    }

    /// Forget the one phone whose public key starts with `key`. From then on the PC drops
    /// everything it sends and seals nothing for it, so it can neither read nor command.
    /// The topic changes too, so the removed phone can't post junk where the others listen:
    /// see `rotate`.
    pub fn unpair(&mut self, key: &str) -> Result<String, String> {
        let hits = self.phones().into_iter().filter(|(k, _)| k.starts_with(key)).count();
        if hits != 1 {
            return Err(match hits {
                0 => format!("no paired phone with key {key}"),
                _ => format!("{key} matches {hits} phones, give more of the key"),
            });
        }
        if let Some(i) = self.kids.iter().position(|k| k.peer.public.starts_with(key)) {
            let gone = self.kids.remove(i);
            self.old.remove(&gone.peer.public);
            self.rotate();
            self.save().map_err(|e| format!("{e:#}"))?;
            self.tell_topic();
            info!(phone = gone.peer.name, child = gone.user, "child's phone unpaired");
            return Ok(gone.peer.public);
        }
        let i = self.peers.iter().position(|p| p.public.starts_with(key)).expect("counted above");
        let gone = self.peers.remove(i);
        self.push.remove(&gone.public);
        self.caps.remove(&gone.public);
        self.old.remove(&gone.public);
        self.rotate();
        self.save().map_err(|e| format!("{e:#}"))?;
        self.tell_topic();
        info!(phone = gone.name, key = &gone.public[..8.min(gone.public.len())], "phone unpaired");
        Ok(gone.public)
    }

    /// A new topic. Every phone still paired is served on the one it has (`old`) until it
    /// says it moved; the PC listens on all of them.
    /// ponytail: a phone that never moves (an app from before protocol 12) keeps its old
    /// topic alive, and the removed phone can still post there; the PC drops that unread.
    fn rotate(&mut self) {
        let was = std::mem::replace(&mut self.topic, PairOffer::new(&self.identity, &self.url, None).topic);
        for k in self.peers.iter().map(|p| &p.public).chain(self.kids.iter().map(|k| &k.peer.public)) {
            self.old.entry(k.clone()).or_insert_with(|| was.clone());
        }
        self.offer = None; // an open pairing code names the old topic
        self.sync_sub();
    }

    /// Tell every phone that hasn't moved where to (those that can understand it).
    fn tell_topic(&mut self) {
        let topic = Body::Topic { topic: self.topic.clone() };
        for i in 0..self.peers.len() {
            let key = &self.peers[i].public;
            if self.old.contains_key(key) && self.caps.get(key).is_some_and(|h| h.proto >= 12) {
                self.seal_and_send(i, &topic);
            }
        }
        for k in self.kids.iter().map(|k| k.peer.public.clone()).filter(|k| self.old.contains_key(k)).collect::<Vec<_>>() {
            self.seal_kid(&k, topic.clone());
        }
    }

    fn topic_for(&self, key: &str) -> String {
        self.old.get(key).unwrap_or(&self.topic).clone()
    }

    fn sync_sub(&self) {
        let mut all: Vec<&str> = self.old.values().map(String::as_str).filter(|t| *t != self.topic).collect();
        all.sort_unstable();
        all.dedup();
        all.insert(0, &self.topic);
        *self.sub.lock().unwrap() = all.join(",");
    }

    /// A phone says it listens on `topic` now.
    fn moved(&mut self, from: &str, topic: &str) {
        if topic == self.topic && self.old.remove(from).is_some() {
            info!(phone = from.get(..8).unwrap_or(""), "phone moved to the new topic");
            self.sync_sub();
            self.save_or_warn();
        }
    }

    /// New one-time pairing code (replaces any earlier one) for a parent's phone, or with
    /// `child` for that child's phone. Returns the QR payload.
    pub fn start_pairing(&mut self, child: Option<String>) -> String {
        let offer = PairOffer::new(&self.identity, &self.url, Some(self.topic.clone()));
        let qr = offer.to_qr();
        self.offer = Some((offer, Instant::now(), child));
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

    /// Children whose phone has just gone quiet for QUIET_AFTER: each told once per silence.
    pub fn quiet_kids(&mut self, now: u64) -> Vec<String> {
        let mut out = vec![];
        for k in &mut self.kids {
            if k.seen == 0 {
                k.seen = now; // paired before this was tracked: count from now
            } else if !k.quiet && now.saturating_sub(k.seen) >= QUIET_AFTER {
                k.quiet = true;
                out.push(k.user.clone());
            }
        }
        if !out.is_empty() {
            self.save_or_warn();
        }
        out
    }

    /// The children's phones paired for `user`.
    pub fn kids_of(&self, user: &str) -> Vec<String> {
        self.kids.iter().filter(|k| k.user == user).map(|k| k.peer.public.clone()).collect()
    }

    /// Send to one child's phone. Only KidRules: nothing else is meant for it.
    pub fn send_kid(&mut self, to: &str, rules: hearth_core::KidRules) {
        self.seal_kid(to, Body::KidRules { rules });
    }

    fn seal_kid(&mut self, to: &str, body: Body) {
        for b in hearth_core::parts(body) {
            self.seal_kid_one(to, b);
        }
    }

    fn seal_kid_one(&mut self, to: &str, body: Body) {
        let topic = self.topic_for(to);
        let Some(k) = self.kids.iter_mut().find(|k| k.peer.public == to) else { return };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        match Channel::new(&self.identity, &mut k.peer).and_then(|mut c| c.seal(body, now)) {
            Ok(env) => {
                self.save_or_warn();
                publish(&self.url, &topic, env);
            }
            Err(e) => warn!(%e, "seal failed"),
        }
    }

    /// In parts when it's too long for the relay (phones before protocol 12 ignore those:
    /// they never got such a message whole either).
    fn seal_and_send(&mut self, i: usize, body: &Body) {
        for b in hearth_core::parts(body.clone()) {
            self.seal_one(i, &b);
        }
    }

    fn seal_one(&mut self, i: usize, body: &Body) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        match Channel::new(&self.identity, &mut self.peers[i]).and_then(|mut c| c.seal(body.clone(), now)) {
            Ok(env) => {
                // Counter saved before it leaves: a crash after sending must not make the
                // next run reuse sequence numbers (the phone would drop those as replays).
                self.save_or_warn();
                // Requests also wake a closed app: the same sealed envelope goes to
                // the phone's push endpoint. Nothing readable leaves the PC.
                if matches!(body, Body::ExtensionRequest { .. })
                    && let Some(ep) = self.push.get(&self.peers[i].public) {
                        post(ep.clone(), env.clone());
                    }
                publish(&self.url, &self.topic_for(&self.peers[i].public), env)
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
            let Some((offer, at, child)) = &self.offer else { return None };
            if at.elapsed() > OFFER_TTL {
                self.offer = None;
                return None;
            }
            match offer.verify(&req) {
                Ok(mut peer) if child.is_some() => {
                    let user = child.clone().expect("checked");
                    info!(phone = peer.name, child = user, "child's phone paired");
                    self.offer = None;
                    self.peers.retain(|p| p.public != peer.public);
                    self.kids.retain(|k| k.peer.public != peer.public);
                    // The phone saves its pairing only once the PC answers.
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
                    let hi = Body::Notice { text: format!("Paired as {user}'s phone.") };
                    match Channel::new(&self.identity, &mut peer).and_then(|mut c| c.seal(hi, now)) {
                        Ok(env) => {
                            self.kids.push(Kid { peer, user, seen: unix_now(), quiet: false });
                            let _ = self.save();
                            publish(&self.url, &self.topic, env);
                        }
                        Err(e) => warn!(%e, "seal failed"),
                    }
                    return None;
                }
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
        if let Some(k) = self.kids.iter_mut().find(|k| k.peer.public == from) {
            let res = Channel::new(&self.identity, &mut k.peer).and_then(|mut c| c.open(text));
            let user = k.user.clone();
            if res.is_ok() {
                (k.seen, k.quiet) = (unix_now(), false);
                let _ = self.save();
            }
            return match res {
                Ok(Body::Topic { topic }) => {
                    self.moved(&from, &topic);
                    None
                }
                // Its own usage only, under the child it was paired for.
                Ok(Body::DeviceUsage { day, apps, rules, limits_off, .. }) => {
                    // Still on an old topic (it was offline when the topic changed): again.
                    if self.old.contains_key(&from) {
                        self.seal_kid(&from, Body::Topic { topic: self.topic.clone() });
                    }
                    Some((from, Body::DeviceUsage { user, day, apps, rules, limits_off }))
                }
                Ok(_) => {
                    warn!(child = user, "child's phone sent something other than its usage: ignored");
                    None
                }
                Err(e) => {
                    warn!(%e, "message from child's phone rejected");
                    None
                }
            };
        }
        let peer = self.peers.iter_mut().find(|p| p.public == from)?;
        let res = Channel::new(&self.identity, peer).and_then(|mut c| c.open(text));
        if res.is_ok() {
            // Only for real messages: anyone can post junk "from" a phone's public key.
            let _ = self.save();
        }
        // A long message comes in parts: nothing to do until the last is in.
        let res = match res {
            Ok(b) => Ok(hearth_core::join(&from, b)?),
            e => e,
        };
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
                // Still on an old topic (offline when it changed, or the app was updated since).
                if proto >= 12 && self.old.contains_key(&from) {
                    self.send(&from, Body::Topic { topic: self.topic.clone() });
                }
                None
            }
            Ok(Body::Topic { topic }) => {
                self.moved(&from, &topic);
                None
            }
            Ok(Body::Unknown) => {
                info!(phone = from.get(..8).unwrap_or(""), "message type from a newer app ignored");
                None
            }
            Ok(Body::DeviceUsage { .. }) => {
                warn!(phone = from.get(..8).unwrap_or(""), "usage report from a parent's phone ignored");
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
        let (base, sub) = (self.url.clone(), self.sub.clone());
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
                // The topics may change (a phone unpaired): the stream is reopened within a
                // keepalive (45 s) of that. `since` is a message id, good across topics.
                let topics = sub.lock().unwrap().clone();
                let url = format!("{base}/{topics}/json");
                // Bounded so a half-open connection (suspend, network change) can't hang here
                // forever: the stream is reopened from `since` every few minutes.
                let req = ureq::get(format!("{url}?since={since}")).config().timeout_connect(Some(Duration::from_secs(10)));
                match req.timeout_recv_body(Some(STREAM_MAX)).build().call() {
                    Ok(resp) => {
                        backoff = 1;
                        for line in BufReader::new(resp.into_body().into_reader()).lines() {
                            let Ok(line) = line else { break };
                            if *sub.lock().unwrap() != topics {
                                backoff = 0;
                                break;
                            }
                            if let Ok(ev) = serde_json::from_str::<Event>(&line)
                                && ev.event == "message" {
                                    since = ev.id;
                                    if tx.send(ev.message).is_err() {
                                        return;
                                    }
                                }
                        }
                    }
                    Err(e) => warn!(%e, "relay connection failed"),
                }
                std::thread::sleep(Duration::from_secs(backoff));
                backoff = (backoff * 2).clamp(1, 60);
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
    use hearth_core::{AppUse, Body, Channel, Identity, PairOffer, PairRequest};

    /// A child's phone can only report its own usage, under the child it was paired for,
    /// and nothing for parents is ever sealed for it.
    #[test]
    fn child_phone_only_reports_usage() {
        let dir = std::env::temp_dir().join(format!("hearth-relay-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut r = super::Relay::open("http://127.0.0.1:9", &dir.join("relay.json")).unwrap();
        let offer = PairOffer::from_qr(&r.start_pairing(Some("mia".into()))).unwrap();
        let kid = Identity::generate();
        let (req, mut pc) = PairRequest::new(&kid, &offer, "Mia's Fairphone").unwrap();
        assert!(r.receive(&serde_json::to_string(&req).unwrap()).is_none(), "not greeted like a parent");
        assert_eq!((r.paired(), r.kids.len()), (0, 1));
        assert!(r.phones()[0].1.ends_with("(mia's phone)"));
        let sent_before = r.kids[0].peer.sent;
        r.broadcast(Body::Notice { text: "for parents".into() });
        assert_eq!(r.kids[0].peer.sent, sent_before, "parents' broadcasts never reach it");

        let mut seal = |b: Body, n: u64| Channel::new(&kid, &mut pc).unwrap().seal(b, n).unwrap();
        assert!(r.receive(&seal(Body::Grant { user: "mia".into(), minutes: 60 }, 100)).is_none(), "no parent commands");
        let usage = Body::DeviceUsage { user: "bob".into(), day: "2026-12-19".into(), apps: vec![AppUse { app: "YouTube".into(), seconds: 60 }], rules: String::new(), limits_off: false };
        match r.receive(&seal(usage, 101)) {
            Some((_, Body::DeviceUsage { user, .. })) => assert_eq!(user, "mia", "the PC decides whose usage it is"),
            other => panic!("usage not accepted: {other:?}"),
        }
        // Quiet: told once after QUIET_AFTER without a report, again only after it reported.
        let seen = r.kids[0].seen;
        assert!(r.quiet_kids(seen + super::QUIET_AFTER - 1).is_empty());
        assert_eq!(r.quiet_kids(seen + super::QUIET_AFTER), vec!["mia".to_string()]);
        assert!(r.quiet_kids(seen + 2 * super::QUIET_AFTER).is_empty(), "once per silence");
        r.kids[0].seen = 0;
        assert!(r.quiet_kids(seen).is_empty(), "unknown last report counts from now");
        assert_eq!(r.kids[0].seen, seen);
        let usage = Body::DeviceUsage { user: String::new(), day: "2026-12-19".into(), apps: vec![], rules: String::new(), limits_off: false };
        r.receive(&seal(usage, 102)).unwrap();
        assert!(!r.kids[0].quiet, "a report clears it");

        let key = r.kids[0].peer.public.clone();
        r.unpair(&key[..8]).unwrap();
        assert!(r.kids.is_empty());
        assert!(r.old.is_empty(), "nobody left to keep the old topic for");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unpairing a phone moves the others to a new topic, one by one as they say so.
    #[test]
    fn unpair_changes_the_topic() {
        use hearth_core::Peer;
        let dir = std::env::temp_dir().join(format!("hearth-rotate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relay.json");
        let mut r = super::Relay::open("http://127.0.0.1:9", &path).unwrap();
        let (mum, old_app) = (Identity::generate(), Identity::generate());
        let peer = |k: &[u8], name: &str| Peer { public: super::b64(k), name: name.into(), sent: 0, received: 0, seen: 0 };
        r.peers = vec![peer(&mum.public(), "Mum"), peer(&old_app.public(), "Dad"), peer(b"gone", "Lost phone")];
        let (mum_key, dad_key) = (r.peers[0].public.clone(), r.peers[1].public.clone());
        r.caps.insert(mum_key.clone(), super::Hello { proto: 12, caps: vec![] });
        let was = r.topic.clone();
        r.start_pairing(None);
        r.unpair(&super::b64(b"gone")).unwrap();
        assert_ne!(r.topic, was);
        assert!(r.offer.is_none(), "a code naming the old topic is withdrawn");
        assert_eq!((r.topic_for(&mum_key), r.topic_for(&dad_key)), (was.clone(), was.clone()), "served where they are");
        assert_eq!(*r.sub.lock().unwrap(), format!("{},{was}", r.topic), "listening on both");
        assert_eq!((r.peers[0].sent, r.peers[1].sent), (1, 0), "told only the phone that understands it");

        let mut to_pc = peer(&r.identity.public(), "PC");
        let mut say = |b: Body, n: u64| Channel::new(&mum, &mut to_pc).unwrap().seal(b, n).unwrap();
        assert!(r.receive(&say(Body::Topic { topic: "hearth-made-up".into() }, 1)).is_none());
        assert_eq!(r.topic_for(&mum_key), was, "only the real topic counts");
        let now = r.topic.clone();
        assert!(r.receive(&say(Body::Topic { topic: now.clone() }, 2)).is_none());
        assert_eq!((r.topic_for(&mum_key), r.topic_for(&dad_key)), (now.clone(), was.clone()));
        // Kept across a restart; a second unpair keeps the older app on its first topic.
        let mut again = super::Relay::open("http://127.0.0.1:9", &path).unwrap();
        assert_eq!(again.topic_for(&dad_key), was);
        again.unpair(&mum_key).unwrap();
        assert_eq!(again.topic_for(&dad_key), was);
        assert_eq!(*again.sub.lock().unwrap(), format!("{},{was}", again.topic));
        let _ = std::fs::remove_dir_all(&dir);
    }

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
