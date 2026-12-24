//! The phone side of a pairing: one PC, reached through its ntfy topic.
//! Used by the parent app (through flutter_rust_bridge) and by `examples/phone.rs`.
//! State (the phone's private key, relay, topic, counters) lives in one file the caller
//! chooses, encrypted with a 32-byte key the caller keeps somewhere safer (the app keeps
//! it in Android Keystore / iOS Keychain); `None` = plain JSON (command-line tools).
//! Every read-modify-write holds a process-wide lock so a listener and a sender in the
//! same process never lose each other's counter updates.
use crate::{Channel, Envelope, Identity, PairOffer, PairRequest, Peer};
use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{io::BufRead, path::Path, sync::Mutex, time::Duration};

static LOCK: Mutex<()> = Mutex::new(());
/// One per state file (PC), held across sealing and posting, so this phone's messages
/// reach the relay in counter order (the PC drops one older than the newest it has seen).
/// Per PC: one PC's slow relay must not hold up sends to the others.
static SEND: Mutex<Vec<(std::path::PathBuf, std::sync::Arc<Mutex<()>>)>> = Mutex::new(Vec::new());
/// Relays whose last post failed, and when. Sends to them fail at once for a while instead of
/// each waiting out the timeout: queued sends to a dead relay would tie up the app's worker
/// threads, and every other PC's sends and listeners with them.
static DOWN: Mutex<Vec<(String, std::time::Instant)>> = Mutex::new(Vec::new());
const DOWN_FOR: Duration = Duration::from_secs(30);
/// The newest listener per state file. An older one (the app restarts its listener on every
/// resume, and the old thread is still blocked reading) must stop before opening a message:
/// opening advances the replay counter, so the new listener would drop it as a replay.
static NEWEST: Mutex<Vec<(std::path::PathBuf, u64)>> = Mutex::new(Vec::new());

#[derive(Serialize, Deserialize)]
struct State {
    key: String,
    /// Last relay message seen (listen or poll), so the hourly poll only fetches news.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<String>,
    relay: String,
    topic: String,
    pc: Peer,
}

/// Key that encrypts the state file.
pub type StateKey = [u8; 32];

fn decode<T: DeserializeOwned>(bytes: &[u8], key: Option<&StateKey>) -> Result<T> {
    use chacha20poly1305::{aead::{Aead, KeyInit}, XChaCha20Poly1305, XNonce};
    // Plain JSON: written by a command-line tool, or by an app version before
    // encryption (the next save encrypts it). Tried only after decryption fails: a
    // random nonce starts with '{' once in 256 saves.
    let plain_json = || -> Result<T> { Ok(serde_json::from_slice(bytes)?) };
    let Some(key) = key else { return plain_json() };
    let opened = (bytes.len() > 24).then(|| bytes.split_at(24)).and_then(|(nonce, data)| {
        XChaCha20Poly1305::new(key.into()).decrypt(&XNonce::from(<[u8; 24]>::try_from(nonce).ok()?), data).ok()
    });
    match opened {
        Some(plain) => Ok(serde_json::from_slice(&plain)?),
        None if bytes.first() == Some(&b'{') => plain_json(),
        None => anyhow::bail!("pairing file can't be decrypted (wrong key or damaged)"),
    }
}

fn encode<T: Serialize>(st: &T, key: Option<&StateKey>) -> Result<Vec<u8>> {
    use chacha20poly1305::{aead::{Aead, KeyInit}, XChaCha20Poly1305, XNonce};
    let json = serde_json::to_vec_pretty(st)?;
    let Some(key) = key else { return Ok(json) };
    let mut nonce = [0u8; 24];
    getrandom::fill(&mut nonce).expect("OS random number generator");
    let data = XChaCha20Poly1305::new(key.into())
        .encrypt(&XNonce::from(nonce), json.as_slice())
        .map_err(|_| anyhow::anyhow!("encrypt"))?;
    Ok([nonce.as_slice(), &data].concat())
}

/// Any other small file the app keeps beside the pairing (e.g. the last status), encrypted
/// with the same key.
pub fn save_file<T: Serialize>(path: &Path, key: Option<&StateKey>, value: &T) -> Result<()> {
    crate::replace_file(path, &encode(value, key)?)?;
    Ok(())
}

pub fn load_file<T: DeserializeOwned>(path: &Path, key: Option<&StateKey>) -> Result<T> {
    decode(&std::fs::read(path)?, key)
}

fn load(path: &Path, key: Option<&StateKey>) -> Result<(State, Identity)> {
    let st: State = decode(&std::fs::read(path).context("not paired")?, key)?;
    let key: [u8; 32] = B64.decode(&st.key)?.try_into().map_err(|_| anyhow::anyhow!("bad key"))?;
    Ok((st, Identity::from_bytes(key)))
}

fn save(path: &Path, st: &State, key: Option<&StateKey>) -> Result<()> {
    crate::replace_file(path, &encode(st, key)?)?;
    Ok(())
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn is_paired(path: &Path, key: Option<&StateKey>) -> bool {
    load(path, key).is_ok()
}

/// How long `pair` waits for the PC's first message.
const PAIR_WAIT: Duration = Duration::from_secs(30);

/// Pair with the PC whose QR payload was scanned, and wait until the PC answers (it sends
/// its status to a newly paired phone). Only then is the pairing saved, overwriting any
/// earlier one: an expired or used code (the PC ignores it) or a PC that's off must not
/// replace a working pairing with a dead one.
pub fn pair(path: &Path, key: Option<&StateKey>, qr: &str, phone_name: &str) -> Result<()> {
    let offer = PairOffer::from_qr(qr.trim())?;
    let me = Identity::generate();
    let (req, mut pc) = PairRequest::new(&me, &offer, phone_name)?;
    let url = format!("{}/{}", offer.relay, offer.topic);
    let since = now().saturating_sub(5); // a little slack for clock skew with the relay
    post(&url, serde_json::to_string(&req)?).map_err(relay_err)?;
    let deadline = std::time::Instant::now() + PAIR_WAIT;
    let last = loop {
        if let Some(id) = first_answer(&url, since, &me, &mut pc)? {
            break id;
        }
        anyhow::ensure!(std::time::Instant::now() < deadline, "no answer from the PC: the code may have expired or been used, or the PC is off");
        std::thread::sleep(Duration::from_secs(2));
    };
    let _g = LOCK.lock().unwrap();
    save(path, &State { since: Some(last), key: B64.encode(me.to_bytes()), relay: offer.relay, topic: offer.topic, pc }, key)
}

/// The relay id of the first message on the topic since `since` (Unix time) that the PC
/// sent to `me` and that opens. Opening it advances `pc`'s counters, as a saved pairing needs.
fn first_answer(url: &str, since: u64, me: &Identity, pc: &mut Peer) -> Result<Option<String>> {
    let resp = ureq::get(format!("{url}/json?poll=1&since={since}"))
        .config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .call()
        .map_err(relay_err)?;
    let mine = B64.encode(me.public());
    for line in std::io::BufReader::new(resp.into_body().into_reader()).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line?) else { continue };
        let (Some("message"), Some(id), Some(text)) = (v["event"].as_str(), v["id"].as_str(), v["message"].as_str()) else { continue };
        let for_me = serde_json::from_str::<Envelope>(text).is_ok_and(|e| e.from == pc.public && e.to == mine);
        if for_me && Channel::new(me, pc)?.open::<serde_json::Value>(text).is_ok() {
            return Ok(Some(id.to_string()));
        }
    }
    Ok(None)
}

/// A relay error in words. ntfy.sh answers 429 once the day's message quota is used up, and
/// counts every device on one internet connection together, so say so instead of "can't reach".
fn relay_err(e: ureq::Error) -> anyhow::Error {
    match e {
        ureq::Error::StatusCode(429) => anyhow::anyhow!(
            "the relay's daily message limit is reached (ntfy.sh counts every device on your internet connection together); it resets within a day, or use your own relay"
        ),
        e => anyhow::Error::new(e).context("can't reach the relay"),
    }
}

/// Post to the relay with a deadline: an unreachable relay must fail, not hang while
/// holding LOCK (which would block every later call in the app).
fn post(url: &str, body: String) -> Result<(), ureq::Error> {
    ureq::post(url).config().timeout_global(Some(Duration::from_secs(15))).build().send(body).map(|_| ())
}

/// Encrypt and send one message to the PC.
pub fn send<B: Serialize>(path: &Path, key: Option<&StateKey>, body: B) -> Result<()> {
    let order = {
        let mut all = SEND.lock().unwrap();
        match all.iter().find(|(p, _)| p == path) {
            Some((_, l)) => l.clone(),
            None => {
                let l = std::sync::Arc::new(Mutex::new(()));
                all.push((path.to_path_buf(), l.clone()));
                l
            }
        }
    };
    let _order = order.lock().unwrap();
    let _g = LOCK.lock().unwrap();
    let (mut st, me) = load(path, key)?;
    let relay = st.relay.clone();
    let down = |set: Option<bool>| {
        let mut d = DOWN.lock().unwrap();
        d.retain(|(r, t)| r != &relay || (set.is_none() && t.elapsed() < DOWN_FOR));
        if set == Some(true) {
            d.push((relay.clone(), std::time::Instant::now()));
        }
        d.iter().any(|(r, _)| r == &relay)
    };
    anyhow::ensure!(!down(None), "can't reach the relay (failed moments ago)");
    let env = Channel::new(&me, &mut st.pc)?.seal(body, now())?;
    save(path, &st, key)?; // counter first: a lost send is fine, a reused counter is not
    let url = format!("{}/{}", st.relay, st.topic);
    drop(_g);
    let sent = post(&url, env);
    down(Some(sent.is_err()));
    sent.map_err(relay_err)?;
    Ok(())
}

/// The PC moved to another topic (it does when a phone is unpaired): send and listen there
/// from now on. A running `listen` follows at its next message.
pub fn set_topic(path: &Path, key: Option<&StateKey>, topic: &str) -> Result<()> {
    let ok = (8..=64).contains(&topic.len()) && topic.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    anyhow::ensure!(ok, "not a topic name");
    let _g = LOCK.lock().unwrap();
    let (mut st, _) = load(path, key)?;
    st.topic = topic.to_string();
    save(path, &st, key)
}

/// Open one envelope that arrived by push (the app was woken while closed). Same checks
/// as the live listener: only from the paired PC, addressed to us, newer than the last.
pub fn open_push<B: DeserializeOwned>(path: &Path, key: Option<&StateKey>, payload: &[u8]) -> Result<B> {
    let text = std::str::from_utf8(payload).context("push payload isn't text")?;
    let env: Envelope = serde_json::from_str(text).context("push payload isn't a Hearth message")?;
    let _g = LOCK.lock().unwrap();
    let (mut st, me) = load(path, key)?;
    anyhow::ensure!(env.from == st.pc.public && env.to == B64.encode(me.public()), "not for this pairing");
    let body = Channel::new(&me, &mut st.pc)?.open(text)?;
    save(path, &st, key)?;
    Ok(body)
}

/// One line of the relay's JSON stream. Returns the message id and, if the message is
/// from the PC to us and opens (not tampered or replayed), its body. Records the id.
fn take<B: DeserializeOwned>(path: &Path, key: Option<&StateKey>, line: &str, live: &dyn Fn() -> bool) -> Result<Option<(String, Option<B>)>> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return Ok(None) };
    let (Some("message"), Some(id)) = (v["event"].as_str(), v["id"].as_str()) else { return Ok(None) };
    let text = v["message"].as_str().unwrap_or_default();
    let _g = LOCK.lock().unwrap();
    if !live() {
        return Ok(None); // a newer listener has it; checked under LOCK so only one opens it
    }
    let (mut st, me) = load(path, key)?;
    st.since = Some(id.to_string());
    // The topic is shared by every phone paired with this PC: skip what isn't from the
    // PC to us (our own sends, other phones' mail).
    // ponytail: messages that fail to open are dropped silently; count them if it matters.
    let body = serde_json::from_str::<Envelope>(text)
        .ok()
        .filter(|env| env.from == st.pc.public && env.to == B64.encode(me.public()))
        .and_then(|_| Channel::new(&me, &mut st.pc).and_then(|mut c| c.open(text)).ok());
    save(path, &st, key)?;
    Ok(Some((id.to_string(), body)))
}

/// Fetch what the PC sent since the last listen or poll, without staying connected
/// (the hourly background check). The relay keeps messages for 12 hours.
pub fn poll<B: DeserializeOwned>(path: &Path, key: Option<&StateKey>) -> Result<Vec<B>> {
    let (st, _) = load(path, key)?;
    let since = st.since.as_deref().unwrap_or("12h");
    let url = format!("{}/{}/json?poll=1&since={since}", st.relay, st.topic);
    let resp = ureq::get(&url).config().timeout_global(Some(Duration::from_secs(30))).build().call().map_err(relay_err)?;
    let mut out = Vec::new();
    for line in std::io::BufReader::new(resp.into_body().into_reader()).lines() {
        if let Some((_, Some(body))) = take(path, key, &line?, &|| true)? {
            out.push(body);
        }
    }
    Ok(out)
}

/// Receive messages from the PC until `on_message` returns false. Reconnects with
/// backoff and resumes from the last message id. `on_link` hears the connection
/// state: `None` when connected, `Some(reason)` when not. Either callback returns false
/// to stop: a quiet or unreachable relay may never deliver a message to stop on.
/// Messages that fail to open (tampered, replayed) are dropped.
pub fn listen<B: DeserializeOwned>(path: &Path, key: Option<&StateKey>, mut on_message: impl FnMut(B) -> bool, mut on_link: impl FnMut(Option<String>) -> bool) -> Result<()> {
    let me = {
        let mut n = NEWEST.lock().unwrap();
        let g = n.iter().map(|(_, g)| *g).max().unwrap_or(0) + 1;
        n.retain(|(p, _)| p != path);
        n.push((path.to_path_buf(), g));
        g
    };
    let live = || NEWEST.lock().unwrap().iter().any(|(p, g)| p == path && *g == me);
    let (relay, mut topic, mut since) = {
        let (st, _) = load(path, key)?;
        (st.relay, st.topic, st.since)
    };
    let mut backoff = 1;
    loop {
        if !live() {
            return Ok(());
        }
        // Never without `since`: replies the PC sends before this connection opens (a fresh
        // pairing asks for everything at once) would be lost. Old ones fail to open and drop.
        let url = format!("{relay}/{topic}/json?since={}", since.as_deref().unwrap_or("12h"));
        // Bounded: a half-open connection would otherwise keep showing "Online" forever.
        let req = ureq::get(&url).config().timeout_connect(Some(Duration::from_secs(10)));
        match req.timeout_recv_body(Some(Duration::from_secs(5 * 60))).build().call() {
            Ok(resp) => {
                backoff = 1;
                if !on_link(None) {
                    return Ok(());
                }
                for line in std::io::BufReader::new(resp.into_body().into_reader()).lines() {
                    let Ok(line) = line else { break };
                    if !live() {
                        return Ok(());
                    }
                    let Some((id, body)) = take(path, key, &line, &live)? else { continue };
                    since = Some(id);
                    if let Some(body) = body {
                        if !on_message(body) {
                            return Ok(());
                        }
                        // `on_message` may have moved us (set_topic): reconnect there.
                        let now = load(path, key)?.0.topic;
                        if now != topic {
                            topic = now;
                            backoff = 0;
                            break;
                        }
                    }
                }
            }
            Err(e) => {
                if !on_link(Some(format!("{:#}", relay_err(e)))) {
                    return Ok(());
                }
            }
        }
        std::thread::sleep(Duration::from_secs(backoff));
        backoff = (backoff * 2).clamp(1, 60);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_limit_said_plainly() {
        assert!(format!("{:#}", relay_err(ureq::Error::StatusCode(429))).contains("daily message limit"));
        assert!(format!("{:#}", relay_err(ureq::Error::StatusCode(502))).starts_with("can't reach the relay"));
    }

    #[test]
    fn topic_change() {
        let path = std::env::temp_dir().join(format!("relay-topic-{}.json", std::process::id()));
        let st = State { since: None, key: B64.encode([1u8; 32]), relay: "https://r".into(), topic: "hearth-old-topic".into(), pc: Peer { public: "p".into(), name: "PC".into(), sent: 0, received: 0, seen: 0 } };
        save(&path, &st, None).unwrap();
        assert!(set_topic(&path, None, "x/../y").is_err() && set_topic(&path, None, "short").is_err());
        set_topic(&path, None, "hearth-New_topic-1").unwrap();
        assert_eq!(load(&path, None).unwrap().0.topic, "hearth-New_topic-1");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn state_file_encryption() {
        let st = State { since: None, key: "k".into(), relay: "https://r".into(), topic: "t".into(), pc: Peer { public: "p".into(), name: "PC".into(), sent: 3, received: 4, seen: 0 } };
        let key = [7u8; 32];
        let sealed = encode(&st, Some(&key)).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("https://r"));
        assert_eq!(decode::<State>(&sealed, Some(&key)).unwrap().pc.sent, 3);
        assert!(decode::<State>(&sealed, Some(&[8u8; 32])).is_err());
        assert!(decode::<State>(&sealed, None).is_err());
        // An old plain file still opens, with or without a key.
        let plain = encode(&st, None).unwrap();
        assert_eq!(decode::<State>(&plain, Some(&key)).unwrap().topic, "t");
        // The random nonce sometimes starts with '{'; that must not look like plain JSON.
        let brace = std::iter::repeat_with(|| encode(&st, Some(&key)).unwrap()).find(|b| b[0] == b'{').unwrap();
        assert_eq!(decode::<State>(&brace, Some(&key)).unwrap().pc.received, 4);
    }
}
