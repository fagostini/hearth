//! hearth-agent: runs in the child's desktop session and shows warnings as desktop
//! notifications. Holds no rules and enforces nothing: killing it changes nothing.
//! It also reports time in known learning apps (GCompris, KTouch, ...) to Events1, for the
//! learning module, without patching those apps.
use std::{collections::HashMap, time::Duration};
use zbus::{proxy, Connection, Variant as Value};

#[proxy(
    interface = "org.hearth.Daemon1",
    default_service = "org.hearth.Daemon1",
    default_path = "/org/hearth/Daemon1"
)]
trait Daemon {
    fn status(&self) -> zbus::Result<(i64, String, String)>;
    fn request_extension(&self, minutes: u32, reason: &str) -> zbus::Result<String>;
    fn my_day(&self) -> zbus::Result<String>;
    fn use_pin(&self, pin: &str, minutes: u32) -> zbus::Result<String>;
    fn set_my_goal(&self, minutes: u32) -> zbus::Result<String>;
}

/// Practice reports (open schema, see hearthd's Events1): the reading log uses it.
#[proxy(interface = "org.hearth.Events1", default_service = "org.hearth.Daemon1", default_path = "/org/hearth/Daemon1")]
trait Events {
    fn report(&self, app: &str, kind: &str, minutes: u32, detail: &str) -> zbus::Result<()>;
}

/// The hearth-learning module, when installed: the child's homework tasks.
#[proxy(interface = "org.hearth.Learning1", default_service = "org.hearth.Module.learning", default_path = "/org/hearth/Learning1")]
trait Learning {
    fn tasks(&self) -> zbus::Result<String>;
    fn done(&self, id: i64) -> zbus::Result<String>;
    fn drill(&self) -> zbus::Result<String>;
    fn answer(&self, id: i64, given: &str) -> zbus::Result<(bool, String)>;
}

/// The hearth-tutor module, when installed: a local model within the parent's topics.
#[proxy(interface = "org.hearth.Tutor1", default_service = "org.hearth.Module.tutor", default_path = "/org/hearth/Tutor1")]
trait Tutor {
    fn topics(&self) -> zbus::Result<String>;
    fn ask(&self, question: &str) -> zbus::Result<String>;
}

#[proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: &[&str],
        hints: HashMap<&str, &Value<'_>>,
        expire_timeout: i32,
    ) -> zbus::Result<u32>;

    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;
}

/// Minutes asked for by the notification button.
const ASK_MINUTES: u32 = 15;

/// Learning apps reported to Events1 while they run: (app id, process name). Matched by the
/// id in the process's cgroup (Flatpak and menu launches), or by name (a terminal start).
const LEARNING_APPS: [(&str, &str); 9] = [
    ("org.kde.gcompris", "gcompris-qt"),
    ("org.kde.ktouch", "ktouch"),
    ("org.tuxpaint.Tuxpaint", "tuxpaint"),
    ("org.kde.kturtle", "kturtle"),
    ("org.kde.kwordquiz", "kwordquiz"),
    ("org.kde.kgeography", "kgeography"),
    ("org.kde.klettres", "klettres"),
    ("org.kde.khangman", "khangman"),
    ("org.kde.kanagram", "kanagram"),
];

/// Ticks (15 s) of an app running per report: 5 minutes.
const REPORT_TICKS: u32 = 20;

fn learning_app(cgroup: &str, comm: &str) -> Option<&'static str> {
    let in_cgroup = |id: &str| ['-', '@', '.'].iter().any(|end| cgroup.contains(&format!("-{id}{end}")));
    LEARNING_APPS.iter().find(|(id, name)| in_cgroup(id) || comm.trim() == *name).map(|(id, _)| *id)
}

/// Learning apps running as this user, once each.
fn running_learning_apps() -> Vec<&'static str> {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else { return vec![] };
    let mut found: Vec<&str> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter(|e| e.metadata().is_ok_and(|m| m.uid() == me))
        .filter_map(|e| {
            let cgroup = std::fs::read_to_string(e.path().join("cgroup")).unwrap_or_default();
            let comm = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default();
            learning_app(&cgroup, &comm)
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

/// Warn when time left first drops to or below these (seconds).
const THRESHOLDS: [i64; 3] = [600, 300, 60];

/// Which warning to show now, if any: the smallest threshold crossed since last check.
fn due(prev: i64, left: i64) -> Option<i64> {
    if left <= 0 {
        return None; // at the limit: the daemon is already locking
    }
    THRESHOLDS.into_iter().filter(|&t| left <= t && prev > t).min()
}

fn mins(s: i64) -> String {
    match (s + 59) / 60 {
        1 => "1 minute".into(),
        m => format!("{m} minutes"),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> zbus::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--status") => {
            let (left, state, answer) = DaemonProxy::new(&Connection::system().await?).await?.status().await?;
            println!("{state} {} {answer}", if left < 0 { "-".into() } else { mins(left) });
            return Ok(());
        }
        Some("--ask") => {
            // hearth-agent --ask [minutes] [reason...]
            let minutes = args.get(2).and_then(|m| m.parse().ok()).unwrap_or(ASK_MINUTES);
            let reason = args.get(3..).map(|r| r.join(" ")).unwrap_or_default();
            println!("{}", DaemonProxy::new(&Connection::system().await?).await?.request_extension(minutes, &reason).await?);
            return Ok(());
        }
        Some("--show") => return show().await,
        Some("--tasks") => return tasks().await,
        Some("--drill") => {
            let t = drill(&Connection::system().await?).await?;
            dialog(&["--info", "--title", DRILL, "--text", &markup(&t)], &["--title", DRILL, "--msgbox", &t]);
            return Ok(());
        }
        Some("--tutor") => return tutor().await,
        Some("--read") => {
            // hearth-agent --read <minutes> [book...]: the reading log, from a terminal.
            let minutes = args.get(2).and_then(|m| m.parse().ok()).unwrap_or(0);
            let book = args.get(3..).map(|r| r.join(" ")).unwrap_or_default();
            EventsProxy::new(&Connection::system().await?).await?.report("reading", "reading", minutes, &book).await?;
            println!("Logged {minutes} minutes of reading.");
            return Ok(());
        }
        _ => {}
    }
    let notes = NotificationsProxy::new(&Connection::session().await?).await?;
    let ask_label = format!("Ask for {ASK_MINUTES} more minutes");
    // Returns the notification id (0 on failure). `ask` adds the "more time" button.
    let notify = |summary: String, body: String, critical: bool, ask: bool| {
        let (notes, label) = (notes.clone(), ask_label.clone());
        async move {
            let urgency = Value::U8(if critical { 2 } else { 1 });
            let hints = HashMap::from([("urgency", &urgency)]);
            let actions: Vec<&str> = if ask { vec!["ask", &label] } else { vec![] };
            notes.notify("Hearth", 0, "appointment-soon", &summary, &body, &actions, hints, -1).await.unwrap_or_else(|e| {
                eprintln!("notify: {e}");
                0
            })
        }
    };

    // Button presses: ask the daemon, show its reply.
    let mut clicks = notes.receive_action_invoked().await?;
    let mut ours: Vec<u32> = Vec::new();

    let (mut prev, mut greeted, mut answered) = (i64::MAX, false, String::new());
    let mut practice: HashMap<&str, u32> = HashMap::new();
    loop {
        // Reconnect each round: hearthd may restart. ponytail: poll every 15 s (the
        // daemon's own tick); a PropertiesChanged signal if this ever matters.
        let status = async { DaemonProxy::new(&Connection::system().await?).await?.status().await };
        match status.await {
            Ok((left, state, answer)) if left >= 0 => {
                if !greeted {
                    greeted = true;
                    answered = answer.clone(); // don't repeat an old answer after login
                    if left > THRESHOLDS[0] {
                        notify(format!("{} of screen time left today", mins(left)), String::new(), false, false).await;
                    }
                }
                if answer != answered {
                    answered = answer.clone();
                    let text = answer.split_once('|').map_or(answer.as_str(), |(_, t)| t).to_string();
                    notify(text, String::new(), false, false).await;
                    prev = left; // a new budget: warnings start over from here
                }
                // No "time's up" message: the screen locks at that moment, so nobody would
                // see it. The 1-minute warning is the last one.
                if state != "over" {
                    if let Some(t) = due(prev, left) {
                        let body = if t <= 60 { "Save your work now. The screen locks in a minute." } else { "Save your work soon." };
                        let id = notify(format!("{} left", mins(left)), body.into(), t <= 60, t <= 300).await;
                        ours.push(id);
                    }
                    prev = left;
                }
            }
            Ok(_) => {} // no rule for this user
            Err(e) => eprintln!("hearthd: {e}"),
        }
        // ponytail: an open learning app counts, used or not; the learning module's daily
        // earn cap bounds what that's worth. App-specific scores (KTouch's stats) if needed.
        if greeted {
            for app in running_learning_apps() {
                let n = practice.entry(app).or_default();
                *n += 1;
                if *n >= REPORT_TICKS {
                    *n = 0;
                    let report = async { EventsProxy::new(&Connection::system().await?).await?.report(app, "practice", 5, "").await };
                    if let Err(e) = report.await {
                        eprintln!("hearthd: {app} not reported: {e}");
                    }
                }
            }
        }
        // Wait 15 s, or less if a notification button is pressed.
        let tick = tokio::time::sleep(Duration::from_secs(15));
        tokio::pin!(tick);
        loop {
            tokio::select! {
                _ = &mut tick => break,
                Some(sig) = futures_util::StreamExt::next(&mut clicks) => {
                    let Ok(a) = sig.args() else { continue };
                    if a.action_key == "ask" && ours.contains(&a.id) {
                        let reply = async {
                            DaemonProxy::new(&Connection::system().await?).await?.request_extension(ASK_MINUTES, "").await
                        };
                        let text = reply.await.unwrap_or_else(|e| format!("Couldn't ask: {e}"));
                        notify(text, String::new(), false, false).await;
                    }
                }
            }
        }
    }
}

/// A desktop dialog through zenity (GNOME and most others) or kdialog (KDE): no GUI toolkit
/// in the agent. Some(stdout) when the child pressed OK; None for Cancel, or neither installed.
fn dialog(zenity: &[&str], kdialog: &[&str]) -> Option<String> {
    for (bin, args) in [("zenity", zenity), ("kdialog", kdialog)] {
        match std::process::Command::new(bin).args(args).output() {
            Ok(out) => return out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                eprintln!("{bin}: {e}");
                return None;
            }
        }
    }
    None
}

/// zenity's --text is Pango markup.
fn markup(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `hearth-agent --tasks`: the child's homework ("My homework" in the app menu). Tick tasks
/// off (a reward arrives as extra time), or log reading.
async fn tasks() -> zbus::Result<()> {
    let sys = Connection::system().await?;
    let title = "My homework";
    let list = match LearningProxy::new(&sys).await?.tasks().await {
        Ok(json) => serde_json::from_str::<serde_json::Value>(&json).unwrap_or_default(),
        Err(e) => {
            eprintln!("hearth-learning: {e}");
            let t = "Homework isn't set up on this PC.";
            dialog(&["--info", "--title", title, "--text", t], &["--title", title, "--msgbox", t]);
            return Ok(());
        }
    };
    let open: Vec<(String, String)> = list
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["done"] == false)
        .map(|t| {
            let reward = t["minutes"].as_u64().unwrap_or(0);
            let extra = if reward > 0 { format!("  (+{reward} min)") } else { String::new() };
            (t["id"].to_string(), format!("{}{extra}", t["text"].as_str().unwrap_or("")))
        })
        .collect();
    let done_today = list.as_array().into_iter().flatten().filter(|t| t["done"] == true).count();
    let head = match (open.len(), done_today) {
        (0, 0) => "No homework right now. Tick \"Log reading\" if you read today.".to_string(),
        (0, d) => format!("All done today ({d})! Tick \"Log reading\" if you read."),
        (n, _) => format!("{n} to do. Tick what you finished."),
    };
    let due = LearningProxy::new(&sys).await?.drill().await.ok().and_then(|j| serde_json::from_str::<Vec<serde_json::Value>>(&j).ok()).map_or(0, |d| d.len());
    let practise = (due > 0).then(|| ("drill".to_string(), format!("Practise words ({due} to do)")));
    let items: Vec<(String, String)> =
        [("read".to_string(), "Log reading".to_string())].into_iter().chain(practise).chain(open).collect();
    let mut z = vec!["--list", "--checklist", "--title", title, "--text", &head, "--column", "Done", "--column", "id", "--column", "Task", "--hide-column", "2", "--width", "460", "--height", "360"];
    let mut k = vec!["--title", title, "--checklist", &head];
    for (id, text) in &items {
        z.extend(["FALSE", id.as_str(), text.as_str()]);
        k.extend([id.as_str(), text.as_str(), "off"]);
    }
    let Some(picked) = dialog(&z, &k) else { return Ok(()) };
    let ids: Vec<&str> = picked.split(['|', ' ', '"']).filter(|s| !s.is_empty()).collect();
    let mut replies = Vec::new();
    let learning = LearningProxy::new(&sys).await?;
    for id in ids.iter().filter(|i| **i != "read" && **i != "drill") {
        if let Ok(n) = id.parse::<i64>() {
            replies.push(learning.done(n).await.unwrap_or_else(|e| format!("Couldn't tick it off: {e}")));
        }
    }
    if ids.contains(&"read") {
        let (q, b) = ("How many minutes did you read?", "Which book? (optional)");
        if let Some(m) = dialog(&["--entry", "--title", title, "--text", q, "--entry-text", "20"], &["--title", title, "--inputbox", q, "20"])
            && let Ok(minutes) = m.trim().parse::<u32>()
        {
            let book = dialog(&["--entry", "--title", title, "--text", b], &["--title", title, "--inputbox", b]).unwrap_or_default();
            replies.push(match EventsProxy::new(&sys).await?.report("reading", "reading", minutes.min(240), &book).await {
                Ok(()) => format!("Logged {minutes} minutes of reading."),
                Err(e) => format!("Couldn't log it: {e}"),
            });
        }
    }
    if ids.contains(&"drill") {
        replies.push(drill(&sys).await?);
    }
    if !replies.is_empty() {
        let t = replies.join("\n");
        dialog(&["--info", "--title", title, "--text", &markup(&t)], &["--title", title, "--msgbox", &t]);
    }
    Ok(())
}

const DRILL: &str = "Practise";
const TUTOR: &str = "Ask the tutor";

/// Ask, read the answer, ask again, until the child closes the window.
async fn tutor() -> zbus::Result<()> {
    let say = |t: &str| {
        dialog(&["--info", "--title", TUTOR, "--width", "480", "--text", &markup(t)], &["--title", TUTOR, "--msgbox", t]);
    };
    let tutor = TutorProxy::new(&Connection::system().await?).await?;
    let topics = match tutor.topics().await {
        Ok(t) if !t.is_empty() => t,
        Ok(_) => {
            say("Your parent hasn't set up the tutor for you yet.");
            return Ok(());
        }
        Err(e) => {
            say(&format!("The tutor isn't set up on this PC ({e})."));
            return Ok(());
        }
    };
    let prompt = format!("Your topics: {topics}\nYour parents can read what you ask.\n\nWhat do you want to know?");
    while let Some(q) = dialog(&["--entry", "--title", TUTOR, "--width", "480", "--text", &markup(&prompt)], &["--title", TUTOR, "--inputbox", &prompt]) {
        if q.trim().is_empty() {
            continue;
        }
        match tutor.ask(&q).await {
            Ok(a) => say(&a),
            Err(e) => say(&format!("The tutor couldn't answer: {e}")),
        }
    }
    Ok(())
}

/// The child's drill: the cards due now, one dialog each. A spelling word is shown, then
/// written from memory (look, cover, write, check). Returns the sentence to show at the end;
/// the practice goes into the learning log through Events1.
async fn drill(sys: &Connection) -> zbus::Result<String> {
    let learning = LearningProxy::new(sys).await?;
    let cards: Vec<serde_json::Value> = match learning.drill().await {
        Ok(j) => serde_json::from_str(&j).unwrap_or_default(),
        Err(e) => return Ok(format!("Practice isn't set up on this PC ({e}).")),
    };
    if cards.is_empty() {
        return Ok("Nothing to practise right now.".into());
    }
    let start = std::time::Instant::now();
    let (mut right, mut total) = (0, 0);
    for c in &cards {
        let (id, prompt, list) = (c["id"].as_i64().unwrap_or(0), c["prompt"].as_str().unwrap_or(""), c["list"].as_str().unwrap_or(""));
        let given = if c["look"] == true {
            let look = format!("{list}\n\nLook at the word. Press OK, then write it from memory.\n\n");
            let z = format!("{}<big><b>{}</b></big>", markup(&look), markup(prompt));
            if dialog(&["--info", "--title", DRILL, "--text", &z], &["--title", DRILL, "--msgbox", &format!("{look}{prompt}")]).is_none() {
                break;
            }
            let w = "Write the word:";
            dialog(&["--entry", "--title", DRILL, "--text", w], &["--title", DRILL, "--inputbox", w])
        } else {
            let q = format!("{list}\n\n{prompt}");
            dialog(&["--entry", "--title", DRILL, "--text", &markup(&q)], &["--title", DRILL, "--inputbox", &q])
        };
        let Some(given) = given else { break };
        match learning.answer(id, &given).await {
            Ok((true, _)) => right += 1,
            Ok((false, answer)) => {
                let t = format!("Not quite. It's: {answer}");
                dialog(&["--info", "--title", DRILL, "--text", &markup(&t)], &["--title", DRILL, "--msgbox", &t]);
            }
            Err(e) => return Ok(format!("Couldn't check the answer: {e}")),
        }
        total += 1;
    }
    if total == 0 {
        return Ok("Practice stopped.".into());
    }
    let minutes = (start.elapsed().as_secs() as u32).div_ceil(60);
    let detail = format!("{right} of {total} right");
    if let Err(e) = EventsProxy::new(sys).await?.report("hearth-drill", "drill", minutes, &detail).await {
        eprintln!("hearthd: {e}");
    }
    Ok(format!("{detail}.{}", if right < total { " The ones you missed come back next time." } else { " Well done!" }))
}

/// `hearth-agent --show`: the child's status window ("My screen time" in the app menu).
async fn show() -> zbus::Result<()> {
    let daemon = DaemonProxy::new(&Connection::system().await?).await?;
    let text = match daemon.my_day().await {
        Ok(t) => t,
        Err(e) => {
            eprintln!("hearthd: {e}");
            "Hearth isn't running on this PC right now.".into() // shown, not just printed
        }
    };
    let limited = !text.starts_with("Hearth doesn't") && !text.starts_with("Hearth isn't");
    let teen = text.starts_with("Teen mode"); // hearthd's my_day starts a teen's text so
    let (title, ask) = ("My screen time", if teen { "Set my goal" } else { "Ask for more time" });
    let z = markup(&text);
    let pressed = if limited {
        dialog(
            &["--question", "--title", title, "--text", &z, "--ok-label", ask, "--cancel-label", "Close", "--width", "420"],
            &["--title", title, "--yes-label", ask, "--no-label", "Close", "--yesno", &text],
        )
    } else {
        dialog(&["--info", "--title", title, "--text", &z], &["--title", title, "--msgbox", &text])
    };
    if pressed.is_none() || !limited {
        if pressed.is_none() && which_dialog().is_none() {
            println!("{text}"); // no dialog program: the terminal at least
        }
        return Ok(());
    }
    if teen {
        let q = "Your own goal for a day: Hearth tells you when you reach it.";
        let Some(goal) = dialog(
            &["--list", "--radiolist", "--title", ask, "--text", q, "--column", "", "--column", "Minutes", "FALSE", "60", "FALSE", "90", "TRUE", "120", "FALSE", "180", "FALSE", "240", "--hide-header"],
            &["--title", ask, "--combobox", q, "60", "90", "120", "180", "240", "--default", "120"],
        ) else {
            return Ok(());
        };
        let reply = daemon.set_my_goal(goal.trim().parse().unwrap_or(120)).await.unwrap_or_else(|e| format!("Couldn't set it: {e}"));
        dialog(&["--info", "--title", ask, "--text", &markup(&reply)], &["--title", ask, "--msgbox", &reply]);
        return Ok(());
    }
    let how_long = "How many more minutes?";
    let Some(minutes) = dialog(
        &["--list", "--radiolist", "--title", ask, "--text", how_long, "--column", "", "--column", "Minutes", "TRUE", "15", "FALSE", "30", "FALSE", "60", "--hide-header"],
        &["--title", ask, "--combobox", how_long, "15", "30", "60", "--default", "15"],
    ) else {
        return Ok(());
    };
    let minutes: u32 = minutes.parse().unwrap_or(ASK_MINUTES);
    // The phone, or (phone not at hand) a parent types the PIN right here.
    let how = "Send the request to your parent's phone, or is a parent here to type the PIN?";
    let (phone, pin) = ("Ask the phone", "Parent PIN");
    let reply = if dialog(
        &["--question", "--title", ask, "--text", how, "--ok-label", phone, "--cancel-label", pin],
        &["--title", ask, "--yes-label", phone, "--no-label", pin, "--yesno", how],
    )
    .is_some()
    {
        let why = "Why? Your parent sees this on their phone (optional).";
        let Some(reason) = dialog(&["--entry", "--title", ask, "--text", why], &["--title", ask, "--inputbox", why]) else {
            return Ok(());
        };
        daemon.request_extension(minutes, &reason).await.unwrap_or_else(|e| format!("Couldn't ask: {e}"))
    } else {
        let Some(code) = dialog(&["--password", "--title", pin], &["--title", pin, "--password", "Parent PIN"]) else {
            return Ok(());
        };
        daemon.use_pin(&code, minutes).await.unwrap_or_else(|e| format!("Couldn't check the PIN: {e}"))
    };
    dialog(&["--info", "--title", ask, "--text", &markup(&reply)], &["--title", ask, "--msgbox", &reply]);
    Ok(())
}

fn which_dialog() -> Option<&'static str> {
    let path = std::env::var_os("PATH")?;
    ["zenity", "kdialog"].into_iter().find(|b| std::env::split_paths(&path).any(|d| d.join(b).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings() {
        assert_eq!(due(i64::MAX, 3600), None);
        assert_eq!(due(615, 600), Some(600));
        assert_eq!(due(600, 585), None); // already warned
        assert_eq!(due(i64::MAX, 250), Some(300)); // login with 4 min left: one warning, not three
        assert_eq!(due(400, 30), Some(60)); // skipped past 5 min (window end): smallest
        assert_eq!(due(i64::MAX, 0), None);
        assert_eq!(mins(59), "1 minute");
        assert_eq!(mins(61), "2 minutes");
        assert_eq!(markup("<b>Tom & Jerry</b>"), "&lt;b&gt;Tom &amp; Jerry&lt;/b&gt;");
        let cg = "0::/user.slice/user-1001.slice/user@1001.service/app.slice/app-flatpak-org.kde.gcompris-4242.scope\n";
        assert_eq!(learning_app(cg, "gcompris-qt\n"), Some("org.kde.gcompris"));
        assert_eq!(learning_app("0::/user.slice/.../app-org.kde.ktouch@abc.service\n", "QSGRenderThread"), Some("org.kde.ktouch"));
        assert_eq!(learning_app("0::/user.slice/.../vte-spawn-1.scope", "tuxpaint\n"), Some("org.tuxpaint.Tuxpaint"));
        assert_eq!(learning_app("0::/.../app-flatpak-org.kde.gcompris_fake-1.scope", "sh"), None);
        assert_eq!(learning_app("0::/.../app-org.mozilla.firefox@x.service", "firefox"), None);
    }
}
