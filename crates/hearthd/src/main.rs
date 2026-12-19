mod accounting;
mod activity;
mod api;
mod apps;
mod child;
mod config;
mod dns;
mod enforce;
mod modules;
mod pin;
mod relay;
mod router;
mod session;
mod setup;
mod store;

use anyhow::Context;
use std::{env, fs, path::PathBuf, time::Duration};
use tracing::{error, info, warn};

/// Everything the running daemon holds. The tick lives in `enforce.rs`, the handling of
/// D-Bus calls and phone messages in `router.rs`.
struct Daemon {
    children: Vec<child::Child>,
    store: store::Store,
    /// Today, "YYYY-MM-DD": the day usage is counted against.
    day: String,
    relay: Option<relay::Relay>,
    status: api::Shared,
    web_path: PathBuf,
    grace: Duration,
    conn: zbus::Connection,
    mgr: session::ManagerProxy<'static>,
    uids: Vec<u32>,
    activity: activity::Activity,
    /// Programs seen running as each app (see apps::running).
    learned: apps::Learned,
    enf: enforce::State,
}

fn today() -> String {
    chrono::Local::now().date_naive().to_string()
}

/// Any sudo rights at all, including grants in /etc/sudoers.d that no group shows
/// (cloud-init, hand-edited sudoers). Needs root; sudo missing = no rights.
fn has_sudo(user: &str) -> bool {
    std::process::Command::new("sudo")
        .args(["-n", "-l", "-U", user])
        .env("LC_ALL", "C")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("may run the following"))
}

/// One-time pairing code from the running daemon, shown as a QR code (and as text).
/// `sudo hearthd phones` / `sudo hearthd unpair <key>`, through the running daemon.
/// Call a root-only daemon method and print its answer.
async fn admin<B: serde::Serialize + zbus::zvariant::DynamicType>(method: &str, args: &B) -> anyhow::Result<()> {
    let conn = zbus::Connection::system().await?;
    let reply = conn.call_method(Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Daemon1"), method, args).await?;
    println!("{}", reply.body().deserialize::<String>()?);
    Ok(())
}

/// A line from the terminal without echoing it.
fn read_secret(prompt: &str) -> anyhow::Result<String> {
    use std::io::Write;
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let _ = std::process::Command::new("stty").arg("-echo").status();
    let mut s = String::new();
    let read = std::io::stdin().read_line(&mut s);
    let _ = std::process::Command::new("stty").arg("echo").status();
    eprintln!();
    read?;
    Ok(s.trim().to_string())
}

async fn manage_phones(unpair: Option<String>) -> anyhow::Result<()> {
    let conn = zbus::Connection::system().await?;
    let call = |method: &'static str| {
        conn.call_method(Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Daemon1"), method, &())
    };
    if let Some(key) = unpair {
        let reply = conn
            .call_method(Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Daemon1"), "Unpair", &(key,))
            .await?;
        let full: String = reply.body().deserialize()?;
        println!("Unpaired {full}. That phone can no longer see or change anything on this PC.");
        return Ok(());
    }
    let phones: Vec<(String, String)> = call("ListPhones").await?.body().deserialize()?;
    if phones.is_empty() {
        println!("No phones paired. Pair one with: sudo hearthd pair");
    }
    for (key, name) in phones {
        println!("{}  {name}", &key[..12.min(key.len())]);
    }
    Ok(())
}

async fn show_pairing_code(text: bool, child: Option<String>) -> anyhow::Result<()> {
    let conn = zbus::Connection::system().await?;
    let d = (Some("org.hearth.Daemon1"), "/org/hearth/Daemon1", Some("org.hearth.Daemon1"));
    let reply = match &child {
        None => conn.call_method(d.0, d.1, d.2, "StartPairing", &()).await?,
        Some(u) => conn.call_method(d.0, d.1, d.2, "StartChildPairing", &(u.as_str(),)).await?,
    };
    let payload: String = reply.body().deserialize()?;
    let qr = qrcode::QrCode::new(payload.as_bytes())?;
    println!("{}", qr.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build());
    match &child {
        None => println!("Scan with the Hearth app on your phone (Pair, on the first screen). The code works once, for 10 minutes."),
        // ponytail: Hearth Kid has no scanner (no dependencies); a camera app copies the text.
        Some(u) => println!("For {u}'s phone: scan with the phone's camera, copy the text, and paste it into Hearth Kid. The code works once, for 10 minutes."),
    }
    println!("No camera? Add --text to print the code, and type it in.");
    if text {
        println!("{payload}");
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().without_time().init(); // journald adds timestamps
    match env::args().nth(1).as_deref() {
        // `sudo hearthd pair`: ask the running daemon for a one-time code, show it as QR.
        Some("pair") => {
            let args: Vec<String> = env::args().collect();
            let child = args.iter().position(|a| a == "--child").map(|i| args.get(i + 1).cloned().ok_or_else(|| anyhow::anyhow!("usage: sudo hearthd pair --child <child>")));
            return show_pairing_code(args.iter().any(|a| a == "--text"), child.transpose()?).await;
        }
        Some("setup") => return setup::run(env::args().any(|a| a == "--kid-pc")).await,
        // For PCs set up before setup offered it.
        Some("browser-policies") => return setup::browser_policies(),
        Some("phones") => return manage_phones(None).await,
        // Everything Hearth keeps on this PC, as JSON (GDPR access; for reviewers).
        Some("export") => {
            let db = PathBuf::from(env::var("HEARTH_DB").unwrap_or("/var/lib/hearth/hearth.db".into()));
            let relay = db.parent().map(|d| d.join("relay.json")).unwrap_or_default();
            let config = env::var("HEARTH_CONFIG").unwrap_or("/etc/hearth/hearthd.toml".into());
            let out = serde_json::json!({
                "exported_at": chrono::Local::now().to_rfc3339(),
                "config": fs::read_to_string(&config).ok(),
                "database": store::export(&db).with_context(|| db.display().to_string())?,
                "relay": relay::export(&relay).ok(),
                "blocked_today": fs::read_to_string("/run/hearth-dns/blocked.json").ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()),
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
            return Ok(());
        }
        // Without the phone (relay down, phone lost): a parent at the PC, as root.
        Some("grant") => match (env::args().nth(2), env::args().nth(3).and_then(|m| m.parse::<u32>().ok())) {
            (Some(user), Some(minutes)) => return admin("Grant", &(user, minutes)).await,
            _ => anyhow::bail!("usage: sudo hearthd grant <child> <minutes>"),
        },
        Some(cmd @ ("lock" | "unlock")) => match env::args().nth(2) {
            Some(user) => return admin("SetLock", &(user, cmd == "lock")).await,
            None => anyhow::bail!("usage: sudo hearthd {cmd} <child>"),
        },
        Some("pin") => {
            let pin = if env::args().any(|a| a == "--remove") {
                String::new()
            } else {
                let a = read_secret("New parent PIN (4-12 digits): ")?;
                anyhow::ensure!(read_secret("Again: ")? == a, "the two PINs differ, nothing changed");
                a
            };
            return admin("SetPin", &(pin,)).await;
        }
        Some("unpair") => match env::args().nth(2) {
            Some(key) if key.len() >= 4 => return manage_phones(Some(key)).await,
            _ => anyhow::bail!("usage: sudo hearthd unpair <key> (at least 4 characters, from `hearthd phones`)"),
        },
        // Unprivileged resolver service: reads only the web rules hearthd hands over, never
        // the config, so a bad or unreadable hearthd.toml can't take DNS away from children.
        Some("dns") => return dns::run(PathBuf::from(env::var("HEARTH_WEB").unwrap_or("/run/hearth/web.json".into()))).await,
        None => {}
        // `--help` or a typo must not start a second daemon next to the real one.
        Some(other) => {
            let usage = "usage: sudo hearthd setup [--kid-pc] | pair [--child <child>] [--text] | phones | unpair <key> | grant <child> <minutes> | lock <child> | unlock <child> | pin [--remove] | export | browser-policies";
            if matches!(other, "-h" | "--help" | "help") {
                println!("{usage}");
                return Ok(());
            }
            anyhow::bail!("unknown command {other:?}\n{usage}");
        }
    }
    let config_path = env::var("HEARTH_CONFIG").unwrap_or("/etc/hearth/hearthd.toml".into());
    let db_path = PathBuf::from(env::var("HEARTH_DB").unwrap_or("/var/lib/hearth/hearth.db".into()));

    let cfg: config::Config = toml::from_str(&fs::read_to_string(&config_path).with_context(|| config_path.clone())?)?;
    let passwd = fs::read_to_string("/etc/passwd")?;
    let grace = Duration::from_secs(cfg.grace_seconds);
    anyhow::ensure!(["pause", "logout"].contains(&cfg.on_limit.as_str()), "on_limit must be \"pause\" or \"logout\"");
    let group = fs::read_to_string("/etc/group")?;

    let store = store::Store::open(&db_path)?;
    let day = today();

    let cfg_relay = cfg.relay.clone();
    let mut children = Vec::new();
    for r in cfg.child {
        let Some(uid) = config::uid_of(&passwd, &r.user) else {
            warn!(user = r.user, "no such user, rule ignored");
            continue;
        };
        if uid == 0 || config::is_admin(&group, &r.user) || has_sudo(&r.user) {
            warn!(user = r.user, "admin account, rule ignored");
            continue;
        }
        match child::load(&store, &day, r, uid) {
            Ok(c) => children.push(c),
            // One broken child mustn't switch limits off for every child.
            Err(e) => error!("{e:#}: child skipped"),
        }
    }
    let uids: Vec<u32> = children.iter().map(|c| c.uid).collect();
    // Our resolver ports are only safe from children while they're privileged.
    if let Ok(start) = fs::read_to_string("/proc/sys/net/ipv4/ip_unprivileged_port_start")
        && start.trim().parse::<u16>().is_ok_and(|s| s <= *dns::PORTS.end())
    {
        warn!(start = start.trim(), "net.ipv4.ip_unprivileged_port_start lets any user take a resolver port: a child could bypass web filtering");
    }
    let web_path = PathBuf::from(env::var("HEARTH_WEB").unwrap_or("/run/hearth/web.json".into()));
    child::apply_web(&children, &web_path).await;

    let activity = activity::Activity::default();
    tokio::spawn(activity.clone().watch());

    let state_dir = db_path.parent().map(PathBuf::from).unwrap_or_default();
    let relay = match &cfg_relay {
        Some(url) => match relay::Relay::open(url, &state_dir.join("relay.json")) {
            Ok(r) => {
                info!(url, phones = r.paired(), "relay on");
                Some(r)
            }
            Err(e) => {
                warn!(%e, "relay off");
                None
            }
        },
        None => None,
    };
    let (relay_tx, mut relay_rx) = tokio::sync::mpsc::unbounded_channel();
    if let Some(r) = &relay {
        r.subscribe(relay_tx);
    }

    let status = api::Shared::default();
    let (api_tx, mut api_rx) = tokio::sync::mpsc::unbounded_channel();
    let conn = zbus::connection::Builder::system()
        .serve_at("/org/hearth/Daemon1", api::Api { shared: status.clone(), tx: api_tx.clone() })
        .serve_at("/org/hearth/Daemon1", api::Modules { tx: api_tx.clone() })
        .serve_at("/org/hearth/Daemon1", api::Events { tx: api_tx })
        .name("org.hearth.Daemon1")
        .build()
        .await?;
    let mgr = session::ManagerProxy::new(&conn).await?;

    let learned = store.load_learned().unwrap_or_else(|e| {
        error!("{e:#}: learned app programs not loaded; apps are matched by unit name only");
        Default::default()
    });
    let mut d = Daemon { children, store, day, relay, status, web_path, grace, conn, mgr, uids, activity, learned, enf: enforce::State::new(cfg.on_limit == "pause") };
    let mut ticker = tokio::time::interval(enforce::TICK);
    loop {
        tokio::select! {
            _ = ticker.tick() => d.tick().await,
            Some(ev) = api_rx.recv() => d.on_api(ev).await,
            Some(text) = relay_rx.recv() => d.on_phone(&text).await,
        }
    }
}
