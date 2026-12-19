//! org.hearth.Daemon1 on the system bus. The caller is always identified by the bus
//! (its Unix UID), never by anything it sends.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, oneshot};
use zbus::{fdo, interface, message::Header, Connection};

/// Per child: seconds left today, state ("ok"/"over"), and the latest answer to a
/// time request as "<n>|<text>" (n increases with each answer; "" = none yet).
pub type Shared = Arc<Mutex<HashMap<u32, (i64, String, String)>>>;

/// Requests the main loop answers (it owns the children and the relay).
pub enum Event {
    /// A pairing code for a parent's phone, or with `child` for that child's phone.
    Pair { child: Option<String>, reply: oneshot::Sender<Result<String, String>> },
    Phones(oneshot::Sender<Vec<(String, String)>>),
    Unpair { key: String, reply: oneshot::Sender<Result<String, String>> },
    Ask { uid: u32, minutes: u32, reason: String, reply: oneshot::Sender<String> },
    /// The caller's own day and rules, in words (the child's status window).
    MyDay { uid: u32, reply: oneshot::Sender<String> },
    /// A teen sets their own daily goal (minutes; 0 = back to the rules' daily minutes).
    SetGoal { uid: u32, minutes: u32, reply: oneshot::Sender<String> },
    /// Root only (`hearthd grant` / `unlock` / `pin`): work without the phone.
    Grant { user: String, minutes: u32, reply: oneshot::Sender<Result<String, String>> },
    SetLock { user: String, on: bool, reply: oneshot::Sender<Result<String, String>> },
    SetPin { pin: String, reply: oneshot::Sender<Result<String, String>> },
    /// A child's session: the parent typed the PIN there. Returns a sentence to show.
    UsePin { uid: u32, pin: String, minutes: u32, reply: oneshot::Sender<String> },
    /// Modules1.Send, from a module (caller already checked).
    ModuleSend { id: String, payload: String, reply: oneshot::Sender<Result<u32, String>> },
    /// Modules1.Credit, from a module (caller already checked).
    Credit { id: String, user: String, seconds: u32, reason: String, reply: oneshot::Sender<Result<(), String>> },
    /// Events1.Report, from any session; the main loop ignores non-children.
    Report { uid: u32, app: String, kind: String, minutes: u32, detail: String },
}

pub struct Api {
    pub shared: Shared,
    pub tx: mpsc::UnboundedSender<Event>,
}

async fn caller_uid(hdr: &Header<'_>, conn: &Connection) -> fdo::Result<u32> {
    let sender = hdr.sender().ok_or_else(|| fdo::Error::Failed("no sender".into()))?;
    fdo::DBusProxy::new(conn).await?.get_connection_unix_user(sender.clone().into()).await
}

async fn root_only(hdr: &Header<'_>, conn: &Connection) -> fdo::Result<()> {
    match caller_uid(hdr, conn).await? {
        0 => Ok(()),
        _ => Err(fdo::Error::AccessDenied("only root can manage phones".into())),
    }
}

fn clip(s: String, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

async fn ask<T>(tx: &mpsc::UnboundedSender<Event>, ev: impl FnOnce(oneshot::Sender<T>) -> Event) -> fdo::Result<T> {
    let (reply, rx) = oneshot::channel();
    tx.send(ev(reply)).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
    rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))
}

/// org.hearth.Modules1: for module packages (see modules.rs). A call for module `id` is
/// accepted only from the system user `hearth-<id>` or root.
pub struct Modules {
    pub tx: mpsc::UnboundedSender<Event>,
}

async fn module_caller(id: &str, hdr: &Header<'_>, conn: &Connection) -> fdo::Result<()> {
    let uid = caller_uid(hdr, conn).await?;
    if crate::modules::may_act_for(uid, id) {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(format!("only hearth-{id} can act for module {id}")))
    }
}

#[interface(name = "org.hearth.Modules1")]
impl Modules {
    /// Send the parents' phones a message for this module (JSON). Goes only to phones whose
    /// app has the module. Returns how many phones it went to.
    async fn send(
        &self,
        id: String,
        payload: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<u32> {
        module_caller(&id, &hdr, conn).await?;
        if payload.len() > crate::modules::MAX_PAYLOAD {
            return Err(fdo::Error::LimitsExceeded("payload over 32 KiB".into()));
        }
        ask(&self.tx, |reply| Event::ModuleSend { id, payload, reply }).await?.map_err(fdo::Error::Failed)
    }

    /// Give a child extra time today (at most an hour per call), e.g. earned by practice.
    /// `reason` is shown to the child.
    async fn credit(
        &self,
        id: String,
        user: String,
        seconds: u32,
        reason: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        module_caller(&id, &hdr, conn).await?;
        let reason = clip(reason, 120);
        ask(&self.tx, |reply| Event::Credit { id, user, seconds, reason, reply }).await?.map_err(fdo::Error::Failed)
    }
    // ponytail: AllowApp (always-allowed apps) arrives with that core feature in Phase 2.
}

/// org.hearth.Events1: learning apps in a child's session report practice (open schema).
/// The child is the caller's UID; installed modules get it as an `Event` signal.
pub struct Events {
    pub tx: mpsc::UnboundedSender<Event>,
}

#[interface(name = "org.hearth.Events1")]
impl Events {
    /// `app`: who reports (e.g. "org.kde.gcompris"); `kind`: what happened (e.g.
    /// "practice", "mastered"); `minutes`: time spent; `detail`: free text (e.g. "make-ten").
    async fn report(
        &self,
        app: String,
        kind: String,
        minutes: u32,
        detail: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        let uid = caller_uid(&hdr, conn).await?;
        let ev = Event::Report { uid, app: clip(app, 80), kind: clip(kind, 40), minutes: minutes.min(240), detail: clip(detail, 200) };
        self.tx.send(ev).map_err(|_| fdo::Error::Failed("daemon busy".into()))
    }
}

#[interface(name = "org.hearth.Daemon1")]
impl Api {
    /// The caller's own (seconds left today, state, last answer).
    /// (-1, "unlimited", "") if no rule applies.
    async fn status(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<(i64, String, String)> {
        let uid = caller_uid(&hdr, conn).await?;
        Ok(self.shared.lock().unwrap().get(&uid).cloned().unwrap_or((-1, "unlimited".into(), String::new())))
    }

    /// The caller's day and rules in a few plain lines, for the child's own status window.
    async fn my_day(&self, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        let uid = caller_uid(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::MyDay { uid, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))
    }

    /// Teen mode: the caller's own daily goal in minutes (0 = the rules' daily minutes).
    /// Returns a sentence to show.
    async fn set_my_goal(&self, minutes: u32, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        let uid = caller_uid(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::SetGoal { uid, minutes, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))
    }

    /// Root only: extra time for a child today, without the phone.
    async fn grant(&self, user: String, minutes: u32, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::Grant { user, minutes, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))?.map_err(fdo::Error::Failed)
    }

    /// Root only: lock a child for the rest of today, or lift that lock.
    async fn set_lock(&self, user: String, on: bool, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::SetLock { user, on, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))?.map_err(fdo::Error::Failed)
    }

    /// Root only: set the parent PIN (4-12 digits), or remove it with "".
    async fn set_pin(&self, pin: String, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::SetPin { pin, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))?.map_err(fdo::Error::Failed)
    }

    /// The parent typed the PIN in the child's session: more time for the caller.
    async fn use_pin(&self, pin: String, minutes: u32, #[zbus(header)] hdr: Header<'_>, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        let uid = caller_uid(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::UsePin { uid, pin, minutes, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))
    }

    /// Child asks their parent for more time. Returns a sentence to show the child.
    async fn request_extension(
        &self,
        minutes: u32,
        reason: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        let uid = caller_uid(&hdr, conn).await?;
        let reason: String = reason.chars().take(200).collect();
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::Ask { uid, minutes: minutes.clamp(5, 120), reason, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))
    }

    /// Paired phones as (public key, name). Root only.
    async fn list_phones(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<Vec<(String, String)>> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::Phones(reply)).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))
    }

    /// Forget the paired phone whose public key starts with `key`. Returns its full key. Root only.
    async fn unpair(
        &self,
        key: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::Unpair { key, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))?.map_err(fdo::Error::Failed)
    }

    /// New one-time pairing code for a parent's phone (QR payload). Root only.
    /// ponytail: root check; polkit (admin password from the desktop app) comes with M6.
    async fn start_pairing(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::Pair { child: None, reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))?.map_err(fdo::Error::Failed)
    }

    /// New one-time pairing code for `user`'s own phone (Hearth Kid), which may only report
    /// its usage. Root only.
    async fn start_child_pairing(
        &self,
        user: String,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        root_only(&hdr, conn).await?;
        let (reply, rx) = oneshot::channel();
        self.tx.send(Event::Pair { child: Some(user), reply }).map_err(|_| fdo::Error::Failed("daemon busy".into()))?;
        rx.await.map_err(|_| fdo::Error::Failed("no answer".into()))?.map_err(fdo::Error::Failed)
    }
}
