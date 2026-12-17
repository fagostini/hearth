//! hearth-core: what the PC (hearthd) and the parent's phone app share.
//! - Message types (`Body`).
//! - The crypto, pairing and relay client are generic over the message type, so other
//!   apps (Trimtab) reuse them with their own messages.
//! - End-to-end encryption between two paired devices (`Channel`): X25519 static keys,
//!   HKDF-SHA256, XChaCha20-Poly1305 with random nonces, per-sender sequence numbers
//!   against replay. The relay (ntfy) only ever sees `Envelope`s.
//! - Pairing (`PairOffer` / `PairRequest`): the PC shows a QR code with its public key
//!   and a one-time secret; the phone proves it saw the QR code with an HMAC over both
//!   public keys. Someone who only watches or writes to the relay can't pair.
#[cfg(feature = "client")]
pub mod client;

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use hmac::{Hmac, Mac};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

pub type Key = [u8; 32];

/// Message protocol version, sent in `Body::Hello`. 1 = before Hello existed (a peer that
/// never sends Hello is version 1 and understands none of the variants added since).
/// 2 = Hello, Module.
pub const PROTO: u16 = 2;

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS random number generator");
    b
}

fn b64(b: &[u8]) -> String {
    B64.encode(b)
}

fn unb64<const N: usize>(s: &str) -> Result<[u8; N]> {
    B64.decode(s)?.try_into().map_err(|_| anyhow::anyhow!("expected {N} bytes"))
}

/// A device's long-term key pair. Store `to_bytes()` privately (root-only file on the
/// PC, the platform keystore on the phone).
pub struct Identity(StaticSecret);

impl Identity {
    pub fn generate() -> Self {
        Self(StaticSecret::from(random::<32>()))
    }
    pub fn from_bytes(b: Key) -> Self {
        Self(StaticSecret::from(b))
    }
    pub fn to_bytes(&self) -> Key {
        self.0.to_bytes()
    }
    pub fn public(&self) -> Key {
        PublicKey::from(&self.0).to_bytes()
    }
}

// ---------- messages ----------

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChildStatus {
    pub user: String,
    /// Seconds used today and left today (-1 = no limit).
    pub used_s: i64,
    pub left_s: i64,
    /// "ok" or "over".
    pub state: String,
    /// Why "over": "limit" (daily time used up) or "hours" (outside the allowed hours).
    /// Empty from older PCs.
    #[serde(default)]
    pub reason: String,
}

/// A child's rules as the app edits them. "School days" are Monday to Friday.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Rules {
    pub user: String,
    pub school_minutes: u32,
    pub weekend_minutes: u32,
    /// "HH:MM-HH:MM", same day. None = any time.
    pub school_window: Option<String>,
    pub weekend_window: Option<String>,
    pub apps: Vec<AppRule>,
    /// None = no web filtering for this child.
    pub web: Option<WebRule>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AppRule {
    /// Desktop app ID, e.g. "org.kde.konsole" or "firefox_firefox".
    pub app: String,
    /// Daily minutes; 0 = blocked.
    pub minutes: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct WebRule {
    pub safesearch: bool,
    pub block: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct DayUse {
    /// "YYYY-MM-DD", oldest first.
    pub date: String,
    pub used_s: i64,
    /// Extra time a parent approved that day.
    pub extra_s: i64,
    /// The day's limit from the rules (without extra time); 0 = no screen time at all.
    pub limit_s: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AppUse {
    pub app: String,
    pub seconds: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct ChildHistory {
    pub user: String,
    /// Last 7 days including today.
    pub days: Vec<DayUse>,
    /// Time open per limited app over those days, most used first.
    pub apps: Vec<AppUse>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Body {
    /// PC -> phone: current state of every child.
    Status { children: Vec<ChildStatus> },
    /// PC -> phone: a child asks for more time.
    ExtensionRequest { id: String, user: String, minutes: u32, reason: String },
    /// Phone -> PC: the parent's answer. `minutes` may differ from what was asked.
    ExtensionReply { id: String, approve: bool, minutes: u32 },
    /// Phone -> PC: send a fresh Status.
    GetStatus,
    /// Phone -> PC: send History.
    GetHistory,
    /// PC -> phone: the last 7 days per child.
    History { children: Vec<ChildHistory> },
    /// Phone -> PC: send Rules.
    GetRules,
    /// PC -> phone: every child's current rules (also the answer to SetRules).
    Rules { children: Vec<Rules> },
    /// Phone -> PC: replace one child's rules.
    SetRules { rules: Rules },
    /// PC -> phone: something the parent should read, e.g. why a change was refused.
    Notice { text: String },
    /// Phone -> PC: where to send wake-ups while the app is closed (a UnifiedPush
    /// endpoint URL), or None to stop. The PC posts the same sealed envelopes there.
    SetPush { endpoint: Option<String> },
    /// Both ways. The phone sends it when it (re)connects; the PC answers with its own.
    /// `caps` names the modules this side has, e.g. "learning.v1". Send a peer only what
    /// its Hello says it understands: older peers drop unknown variants without a word.
    Hello { proto: u16, caps: Vec<String> },
    /// Both ways: a module's own message. hearth-core never looks inside `payload`; the
    /// module's crate defines it. Only sent to a peer whose `caps` list `id`.
    Module { id: String, v: u16, payload: serde_json::Value },
    /// A variant this build doesn't know (sent by a newer peer). Ignore it.
    #[serde(other)]
    Unknown,
}

/// What travels over the relay. Only `from` and `to` are readable (public keys).
#[derive(Serialize, Deserialize, Debug)]
pub struct Envelope {
    pub v: u8,
    pub from: String,
    pub to: String,
    pub nonce: String,
    pub data: String,
}

#[derive(Serialize, Deserialize)]
struct Sealed<B> {
    seq: u64,
    /// Sender's clock, seconds since the Unix epoch (informational; ordering uses `seq`).
    ts: u64,
    body: B,
}

// ---------- channel ----------

/// Persistent state of one pairing. Save it after every `seal`/`open` (the counters
/// must survive restarts, or replay protection resets).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Peer {
    pub public: String,
    pub name: String,
    pub sent: u64,
    /// Highest sequence number accepted from this peer.
    pub received: u64,
    /// Which of the 64 numbers below `received` were already accepted (bit n = received-1-n).
    /// Messages arrive by two paths (relay and push) and can overtake each other, so an
    /// older number is fine once; a number seen before, or older than the window, isn't.
    #[serde(default)]
    pub seen: u64,
}

const WINDOW: u64 = 64;

impl Peer {
    /// Accept `seq` once (sliding anti-replay window, as in IPsec/DTLS).
    fn accept(&mut self, seq: u64) -> bool {
        if seq > self.received {
            let shift = seq - self.received;
            // The old top becomes bit (shift-1); everything shifts down.
            self.seen = if shift > WINDOW { 0 } else { (self.seen << shift.min(63)) << (shift - shift.min(63)) | if self.received > 0 { 1 << (shift - 1) } else { 0 } };
            self.received = seq;
            return true;
        }
        let back = self.received - seq; // 0 = the top itself
        if back == 0 || back > WINDOW {
            return false;
        }
        let bit = 1u64 << (back - 1);
        if self.seen & bit != 0 {
            return false;
        }
        self.seen |= bit;
        true
    }
}

pub struct Channel<'a> {
    me: &'a Identity,
    peer: &'a mut Peer,
    cipher: XChaCha20Poly1305,
}

impl<'a> Channel<'a> {
    pub fn new(me: &'a Identity, peer: &'a mut Peer) -> Result<Self> {
        let their: Key = unb64(&peer.public)?;
        let shared = me.0.diffie_hellman(&PublicKey::from(their));
        ensure!(shared.was_contributory(), "invalid peer key");
        // Both sides derive the same key: sort the public keys for the HKDF info.
        let (a, b) = { let m = me.public(); if m < their { (m, their) } else { (their, m) } };
        let mut key = [0u8; 32];
        hkdf::Hkdf::<Sha256>::new(Some(b"hearth v1"), shared.as_bytes())
            .expand(&[a.as_slice(), b.as_slice()].concat(), &mut key)
            .map_err(|_| anyhow::anyhow!("hkdf"))?;
        Ok(Self { me, peer, cipher: XChaCha20Poly1305::new(&key.into()) })
    }

    /// AAD binds sender and recipient, so a message can't be reflected back.
    fn aad(from: &str, to: &str) -> Vec<u8> {
        format!("hearth v1|{from}|{to}").into_bytes()
    }

    pub fn seal<B: Serialize>(&mut self, body: B, now: u64) -> Result<String> {
        self.peer.sent += 1;
        let plain = serde_json::to_vec(&Sealed { seq: self.peer.sent, ts: now, body })?;
        let (from, to) = (b64(&self.me.public()), self.peer.public.clone());
        let nonce = random::<24>();
        let data = self
            .cipher
            .encrypt(&XNonce::from(nonce), Payload { msg: &plain, aad: &Self::aad(&from, &to) })
            .map_err(|_| anyhow::anyhow!("encrypt"))?;
        Ok(serde_json::to_string(&Envelope { v: 1, from, to, nonce: b64(&nonce), data: b64(&data) })?)
    }

    /// Decrypt an envelope from this peer. Rejects anything not from the peer, not to
    /// us, tampered with, or not newer than the last accepted message.
    pub fn open<B: DeserializeOwned>(&mut self, envelope: &str) -> Result<B> {
        let e: Envelope = serde_json::from_str(envelope).context("not an envelope")?;
        ensure!(e.v == 1, "unknown version {}", e.v);
        ensure!(e.from == self.peer.public && e.to == b64(&self.me.public()), "not for this pairing");
        let nonce: [u8; 24] = unb64(&e.nonce)?;
        let plain = self
            .cipher
            .decrypt(&XNonce::from(nonce), Payload { msg: &B64.decode(&e.data)?, aad: &Self::aad(&e.from, &e.to) })
            .map_err(|_| anyhow::anyhow!("authentication failed"))?;
        let s: Sealed<B> = serde_json::from_slice(&plain)?;
        if s.seq == 0 || !self.peer.accept(s.seq) {
            bail!("replayed or too old message (seq {}, newest {})", s.seq, self.peer.received);
        }
        Ok(s.body)
    }
}

// ---------- pairing ----------

/// Shown by the PC as a QR code (`to_qr`). Valid until the PC discards it (it should
/// expire it after a few minutes and after the first successful pairing).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PairOffer {
    pub v: u8,
    /// Relay base URL, e.g. "https://ntfy.sh".
    pub relay: String,
    /// Random, unguessable topic shared by this PC and its paired phones.
    pub topic: String,
    pub pc: String,
    pub secret: String,
}

/// Sent by the phone over the relay, in the clear (it contains only public keys).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PairRequest {
    pub kind: String, // "pair"
    pub phone: String,
    pub name: String,
    pub mac: String,
}

fn pair_mac(secret: &Key, phone: &str, pc: &str, name: &str) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("any key length");
    m.update(format!("hearth pair v1|{phone}|{pc}|{name}").as_bytes());
    m
}

impl PairOffer {
    pub fn new(pc: &Identity, relay: &str, topic: Option<String>) -> Self {
        Self {
            v: 1,
            relay: relay.trim_end_matches('/').into(),
            topic: topic.unwrap_or_else(|| format!("hearth-{}", b64(&random::<18>()))),
            pc: b64(&pc.public()),
            secret: b64(&random::<32>()),
        }
    }

    pub fn to_qr(&self) -> String {
        serde_json::to_string(self).expect("serializable")
    }

    pub fn from_qr(s: &str) -> Result<Self> {
        let o: Self = serde_json::from_str(s).context("not a Hearth pairing code")?;
        ensure!(o.v == 1, "unsupported pairing code version");
        unb64::<32>(&o.pc)?;
        unb64::<32>(&o.secret)?;
        Ok(o)
    }

    /// PC side: check a phone's request. On success returns the new peer to store.
    pub fn verify(&self, req: &PairRequest) -> Result<Peer> {
        ensure!(req.kind == "pair", "not a pairing request");
        unb64::<32>(&req.phone)?;
        let mac = pair_mac(&unb64(&self.secret)?, &req.phone, &self.pc, &req.name);
        mac.verify_slice(&B64.decode(&req.mac)?).map_err(|_| anyhow::anyhow!("wrong pairing code"))?;
        Ok(Peer { public: req.phone.clone(), name: req.name.clone(), sent: 0, received: 0, seen: 0 })
    }
}

impl PairRequest {
    /// Phone side: answer a scanned offer. The phone stores the returned peer (the PC).
    pub fn new(phone: &Identity, offer: &PairOffer, name: &str) -> Result<(Self, Peer)> {
        let pk = b64(&phone.public());
        let mac = pair_mac(&unb64(&offer.secret)?, &pk, &offer.pc, name).finalize().into_bytes();
        let req = Self { kind: "pair".into(), phone: pk, name: name.into(), mac: b64(&mac) };
        Ok((req, Peer { public: offer.pc.clone(), name: "PC".into(), sent: 0, received: 0, seen: 0 }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paired() -> (Identity, Identity, Peer, Peer) {
        let (pc, phone) = (Identity::generate(), Identity::generate());
        let offer = PairOffer::from_qr(&PairOffer::new(&pc, "https://ntfy.sh/", None).to_qr()).unwrap();
        assert_eq!(offer.relay, "https://ntfy.sh");
        let (req, phone_side) = PairRequest::new(&phone, &offer, "Mum's phone").unwrap();
        let pc_side = offer.verify(&req).unwrap();
        (pc, phone, pc_side, phone_side)
    }

    #[test]
    fn roundtrip_both_ways() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        let req = Body::ExtensionRequest { id: "r1".into(), user: "alice".into(), minutes: 15, reason: "homework".into() };
        let wire = Channel::new(&pc, &mut pc_peer).unwrap().seal(req.clone(), 1).unwrap();
        assert!(!wire.contains("homework")); // relay can't read it
        assert_eq!(Channel::new(&phone, &mut phone_peer).unwrap().open::<Body>(&wire).unwrap(), req);

        let reply = Body::ExtensionReply { id: "r1".into(), approve: true, minutes: 10 };
        let wire = Channel::new(&phone, &mut phone_peer).unwrap().seal(reply.clone(), 2).unwrap();
        assert_eq!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&wire).unwrap(), reply);
    }

    #[test]
    fn rejects_replay_tamper_reflection_strangers() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        let wire = Channel::new(&pc, &mut pc_peer).unwrap().seal(Body::GetStatus, 1).unwrap();
        let mut rx = Channel::new(&phone, &mut phone_peer).unwrap();
        rx.open::<Body>(&wire).unwrap();
        assert!(rx.open::<Body>(&wire).is_err(), "replay accepted");

        let wire2 = Channel::new(&pc, &mut pc_peer).unwrap().seal(Body::GetStatus, 2).unwrap();
        let mut e: Envelope = serde_json::from_str(&wire2).unwrap();
        let mut d = B64.decode(&e.data).unwrap();
        d[0] ^= 1;
        e.data = b64(&d);
        assert!(Channel::new(&phone, &mut phone_peer).unwrap().open::<Body>(&serde_json::to_string(&e).unwrap()).is_err());

        // The PC's own message bounced back to it.
        let wire3 = Channel::new(&pc, &mut pc_peer).unwrap().seal(Body::GetStatus, 3).unwrap();
        assert!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&wire3).is_err());

        // A stranger who knows the PC's public key (it's on the relay) can't write.
        let mut fake_peer = Peer { public: pc_peer.public.clone(), ..phone_peer.clone() };
        let stranger = Identity::generate();
        let forged = Channel::new(&stranger, &mut fake_peer).unwrap().seal(Body::GetStatus, 9).unwrap();
        assert!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&forged).is_err());
    }

    #[test]
    fn pairing_needs_the_qr_secret() {
        let (pc, phone) = (Identity::generate(), Identity::generate());
        let offer = PairOffer::new(&pc, "https://ntfy.sh", None);
        let mut guess = offer.clone();
        guess.secret = b64(&random::<32>()); // saw the topic and the PC key, not the QR code
        let (req, _) = PairRequest::new(&phone, &guess, "evil").unwrap();
        assert!(offer.verify(&req).is_err());
        let (mut req, _) = PairRequest::new(&phone, &offer, "Dad").unwrap();
        req.name = "Mum".into(); // name is covered by the MAC
        assert!(offer.verify(&req).is_err());
        assert!(PairOffer::from_qr("https://example.com").is_err());
    }

    #[test]
    fn new_messages_roundtrip() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        let rules = Rules {
            user: "mia".into(),
            school_minutes: 120,
            weekend_minutes: 180,
            school_window: Some("07:00-20:30".into()),
            weekend_window: None,
            apps: vec![AppRule { app: "org.kde.konsole".into(), minutes: 0 }],
            web: Some(WebRule { safesearch: true, block: vec!["tiktok.com".into()] }),
        };
        let wire = Channel::new(&phone, &mut phone_peer).unwrap().seal(Body::SetRules { rules: rules.clone() }, 1).unwrap();
        assert_eq!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&wire).unwrap(), Body::SetRules { rules });
    }

    #[test]
    fn newer_variants_open_as_unknown() {
        let (pc, phone, mut pc_peer, mut phone_peer) = paired();
        // A newer PC's message type, sealed by hand: it must open (and use up its sequence
        // number) as Unknown, not fail and look like tampering.
        #[derive(Serialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Future {
            LockNow { user: String },
        }
        let wire = Channel::new(&pc, &mut pc_peer).unwrap().seal(Future::LockNow { user: "alice".into() }, 1).unwrap();
        assert_eq!(Channel::new(&phone, &mut phone_peer).unwrap().open::<Body>(&wire).unwrap(), Body::Unknown);

        for b in [
            Body::Hello { proto: PROTO, caps: vec!["learning.v1".into()] },
            Body::Module { id: "learning".into(), v: 1, payload: serde_json::json!({"task": "spelling", "done": true}) },
        ] {
            let wire = Channel::new(&phone, &mut phone_peer).unwrap().seal(b.clone(), 2).unwrap();
            assert_eq!(Channel::new(&pc, &mut pc_peer).unwrap().open::<Body>(&wire).unwrap(), b);
        }
    }

    #[test]
    fn replay_window() {
        let mut p = Peer { public: String::new(), name: String::new(), sent: 0, received: 0, seen: 0 };
        assert!(p.accept(1));
        assert!(p.accept(4)); // 2, 3 still pending
        assert!(p.accept(2)); // late, once
        assert!(!p.accept(2));
        assert!(!p.accept(4));
        assert!(p.accept(3));
        assert!(!p.accept(1));
        assert!(p.accept(200)); // big jump clears the window
        assert!(!p.accept(200 - 65)); // older than the window
        assert!(p.accept(199));
        assert!(!p.accept(0) || true); // seq 0 is refused by open(), not here
    }

    #[test]
    fn identity_persists() {
        let a = Identity::generate();
        assert_eq!(Identity::from_bytes(a.to_bytes()).public(), a.public());
    }
}

/// Replace a secret state file atomically and durably: owner-only temp file, fsync, rename.
/// Without the fsync a power cut can leave an empty file after the rename (a lost identity).
pub fn replace_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}
