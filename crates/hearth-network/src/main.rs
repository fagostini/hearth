//! hearth-network: an optional Hearth module (see hearthd's modules.rs for the contract).
//! Runs as its own system user, never as root, with its own SQLite database.
//!
//! - Every minute it reads the devices this PC sees on the home network (the kernel's ARP
//!   table) and keeps them: MAC, address, last seen.
//! - Parents (through the phone, `Module` messages with id "network") name a device, give it
//!   to a child (it gets that child's web rules) and set a bedtime (no internet then).
//! - It writes /run/hearth-network/lan.json; hearth-dns (hearthd's resolver) answers the home
//!   network on port 53 of this PC's LAN address with those rules. The parent points the
//!   router's DHCP DNS server at that address.
//!
//! Phone messages (JSON, v1): {"get":true}, {"set":{"mac","name","user","off"}}, {"forget":mac}.
//! Answered with {"state":{"listen","devices":[{mac,name,ip,seen,user,off}]}}, also sent
//! when a new device shows up.
use anyhow::Context;
use futures_util::StreamExt;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};
use zbus::{Connection as Bus, fdo};

const ID: &str = "network";
const LAN_PATH: &str = "/run/hearth-network/lan.json";

struct Devices(Connection);

impl Devices {
    fn open(path: &str) -> anyhow::Result<Self> {
        let db = Connection::open(path).with_context(|| path.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS device (mac TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', user TEXT NOT NULL DEFAULT '',
                 off TEXT NOT NULL DEFAULT '', ip TEXT NOT NULL DEFAULT '', seen INTEGER NOT NULL DEFAULT 0);",
        )?;
        Ok(Self(db))
    }

    /// Record what the ARP table shows. True if a device is new.
    fn seen(&self, arp: &str, now: i64) -> anyhow::Result<bool> {
        let mut new = false;
        for (ip, mac) in arp_entries(arp) {
            let n = self.0.execute("UPDATE device SET ip = ?1, seen = ?2 WHERE mac = ?3", params![ip, now, mac])?;
            if n == 0 {
                self.0.execute("INSERT INTO device (mac, ip, seen) VALUES (?1, ?2, ?3)", params![mac, ip, now])?;
                new = true;
            }
        }
        // ponytail: never-named devices unseen for 30 days go; named ones stay until forgotten.
        self.0.execute("DELETE FROM device WHERE name = '' AND user = '' AND off = '' AND seen < ?1", params![now - 30 * 86400])?;
        Ok(new)
    }

    fn set(&self, mac: &str, name: &str, user: &str, off: &str) -> anyhow::Result<()> {
        let mac = mac.trim().to_ascii_lowercase();
        anyhow::ensure!(valid_mac(&mac), "bad MAC address");
        anyhow::ensure!(name.chars().count() <= 40 && user.len() <= 64, "name or child too long");
        anyhow::ensure!(off.is_empty() || valid_window(off), "bedtime must be HH:MM-HH:MM");
        self.0.execute(
            "INSERT INTO device (mac, name, user, off) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (mac) DO UPDATE SET name = excluded.name, user = excluded.user, off = excluded.off",
            params![mac, name.trim(), user.trim(), off],
        )?;
        Ok(())
    }

    fn forget(&self, mac: &str) -> anyhow::Result<()> {
        self.0.execute("DELETE FROM device WHERE mac = ?1", params![mac.trim().to_ascii_lowercase()])?;
        Ok(())
    }

    fn all(&self) -> anyhow::Result<Vec<Value>> {
        let mut q = self.0.prepare("SELECT mac, name, ip, seen, user, off FROM device ORDER BY name = '', name, seen DESC")?;
        let rows = q.query_map([], |r| {
            Ok(json!({ "mac": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "ip": r.get::<_, String>(2)?,
                       "seen": r.get::<_, i64>(3)?, "user": r.get::<_, String>(4)?, "off": r.get::<_, String>(5)? }))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// What hearth-dns reads: the address to answer on and the devices with a rule.
    fn lan(&self, listen: &str) -> anyhow::Result<Value> {
        let devices: Vec<Value> = self
            .all()?
            .into_iter()
            .filter(|d| d["user"] != "" || d["off"] != "")
            .map(|d| json!({ "mac": d["mac"], "user": d["user"], "off": d["off"] }))
            .collect();
        Ok(json!({ "listen": listen, "devices": devices }))
    }

    fn state(&self, listen: &str) -> anyhow::Result<Value> {
        Ok(json!({ "state": { "listen": listen, "devices": self.all()? } }))
    }
}

/// (ip, mac) of complete entries in /proc/net/arp.
fn arp_entries(arp: &str) -> Vec<(String, String)> {
    arp.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let mac = f.get(3)?.to_ascii_lowercase();
            (f.len() >= 4 && valid_mac(&mac) && mac != "00:00:00:00:00:00").then(|| (f[0].to_string(), mac))
        })
        .collect()
}

fn valid_mac(mac: &str) -> bool {
    mac.len() == 17 && mac.split(':').count() == 6 && mac.split(':').all(|b| b.len() == 2 && b.chars().all(|c| c.is_ascii_hexdigit()))
}

fn valid_window(w: &str) -> bool {
    w.split_once('-').is_some_and(|(a, b)| [a, b].iter().all(|t| chrono::NaiveTime::parse_from_str(t, "%H:%M").is_ok()))
}

/// This PC's IPv4 address on the home network: the source address of the default route
/// (a UDP connect sends nothing). "" if that isn't a private address.
fn lan_address() -> String {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("192.0.2.1:53").map(|()| s));
    match sock.and_then(|s| s.local_addr()).map(|a| a.ip()) {
        Ok(std::net::IpAddr::V4(v)) if v.is_private() => v.to_string(),
        _ => String::new(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum FromPhone {
    Get(serde::de::IgnoredAny),
    Set { mac: String, name: String, user: String, off: String },
    Forget(String),
}

type Shared = Arc<Mutex<Devices>>;

/// hearthd's Modules1.Send.
async fn send(bus: &Bus, payload: String) {
    let r = bus.call_method(Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Modules1"), "Send", &(ID, payload)).await;
    if let Err(e) = r {
        warn!(%e, "state not sent to the phones");
    }
}

/// Write lan.json if it changed from `last` (what was written before).
fn write_lan(devices: &Shared, listen: &str, last: &mut Vec<u8>) {
    let lan = devices.lock().unwrap().lan(listen);
    let bytes = match lan {
        Ok(v) => v.to_string().into_bytes(),
        Err(e) => return warn!("{e:#}: devices not read"),
    };
    if bytes == *last {
        return;
    }
    let tmp = format!("{LAN_PATH}.tmp");
    match std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, LAN_PATH)) {
        Ok(()) => *last = bytes,
        Err(e) => warn!(%e, path = LAN_PATH, "lan.json not written"),
    }
}

async fn send_state(bus: &Bus, devices: &Shared, listen: &str) {
    let state = devices.lock().unwrap().state(listen);
    match state {
        Ok(s) => send(bus, s.to_string()).await,
        Err(e) => warn!("{e:#}: state not read"),
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_target(false).without_time().init();
    let dir = std::env::var("STATE_DIRECTORY").unwrap_or("/var/lib/hearth-network".into());
    let devices: Shared = Arc::new(Mutex::new(Devices::open(&format!("{dir}/network.db"))?));
    let bus = zbus::connection::Builder::system().name(format!("org.hearth.Module.{ID}")).build().await?;
    info!("hearth-network running");

    let (mut listen, mut written) = (lan_address(), Vec::new());
    write_lan(&devices, &listen, &mut written);
    send_state(&bus, &devices, &listen).await;

    let dbus = fdo::DBusProxy::new(&bus).await?;
    let mut stream = zbus::MessageStream::from(&bus);
    let mut minute = tokio::time::interval(std::time::Duration::from_secs(60));
    loop {
        let msg = tokio::select! {
            m = stream.next() => match m { Some(m) => m, None => break },
            _ = minute.tick() => {
                let arp = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();
                let new = devices.lock().unwrap().seen(&arp, now()).unwrap_or_else(|e| { warn!("{e:#}: devices not saved"); false });
                let addr = lan_address(); // follows DHCP changes
                let moved = addr != listen;
                listen = addr;
                write_lan(&devices, &listen, &mut written);
                if new || moved {
                    send_state(&bus, &devices, &listen).await;
                }
                continue;
            }
        };
        let Ok(msg) = msg else { continue };
        let hdr = msg.header();
        if hdr.message_type() != zbus::message::Type::Signal || hdr.interface().map(|i| i.as_str()) != Some("org.hearth.Module1") {
            continue;
        }
        // Only hearthd's signals count.
        let owner = dbus.get_name_owner("org.hearth.Daemon1".try_into()?).await.ok();
        if owner.is_none() || hdr.sender().map(|s| s.as_str()) != owner.as_ref().map(|o| o.as_str()) {
            continue;
        }
        if hdr.member().map(|m| m.as_str()) != Some("Received") {
            continue;
        }
        let Ok((_v, payload)) = msg.body().deserialize::<(u16, String)>() else { continue };
        let res = match serde_json::from_str::<FromPhone>(&payload) {
            Ok(FromPhone::Get(_)) => Ok(()),
            Ok(FromPhone::Set { mac, name, user, off }) => devices.lock().unwrap().set(&mac, &name, &user, &off),
            Ok(FromPhone::Forget(mac)) => devices.lock().unwrap().forget(&mac),
            Err(e) => Err(e.into()),
        };
        if let Err(e) = res {
            warn!("{e:#}: phone message ignored");
        }
        write_lan(&devices, &listen, &mut written);
        send_state(&bus, &devices, &listen).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_and_lan() {
        let d = Devices::open(":memory:").unwrap();
        let arp = "IP address  HW type  Flags  HW address  Mask  Device\n\
                   192.168.1.20  0x1  0x2  AA:BB:CC:00:00:01  *  wlan0\n\
                   192.168.1.22  0x1  0x0  00:00:00:00:00:00  *  wlan0\n";
        assert!(d.seen(arp, 100).unwrap(), "new device");
        assert!(!d.seen(arp, 160).unwrap(), "known now");
        assert_eq!(d.all().unwrap().len(), 1, "incomplete entries skipped");
        assert_eq!(d.all().unwrap()[0]["seen"], 160);
        assert_eq!(d.lan("192.168.1.10").unwrap()["devices"], json!([]), "no rule yet");

        d.set("AA:BB:CC:00:00:01", "Switch", "mia", "21:00-07:00").unwrap();
        assert!(d.set("aa:bb:cc:00:00:01", "x", "mia", "9pm").is_err());
        assert!(d.set("not-a-mac", "x", "", "").is_err());
        d.set("aa:bb:cc:00:00:09", "TV", "", "22:00-06:30").unwrap(); // added by hand, not seen yet
        let lan = d.lan("192.168.1.10").unwrap();
        assert_eq!(lan["listen"], "192.168.1.10");
        assert_eq!(lan["devices"][0], json!({"mac": "aa:bb:cc:00:00:01", "user": "mia", "off": "21:00-07:00"}));
        assert_eq!(d.state("x").unwrap()["state"]["devices"][0]["name"], "Switch");

        d.forget("aa:bb:cc:00:00:09").unwrap();
        assert_eq!(d.all().unwrap().len(), 1);
        d.set("aa:bb:cc:00:00:01", "", "", "").unwrap();
        d.seen("", 100 + 31 * 86400).unwrap();
        assert!(d.all().unwrap().is_empty(), "unnamed, unseen for a month: gone");

        assert!(matches!(serde_json::from_str::<FromPhone>(r#"{"forget":"aa:bb:cc:00:00:01"}"#).unwrap(), FromPhone::Forget(_)));
        assert!(valid_window("21:00-07:00") && !valid_window("21-07"));
    }
}
