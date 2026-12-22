//! The host role: a `CoClaude` approval room run through
//! [`crate::host::start`], and a pump that turns the host's frames into
//! feed events, keeps the mirror `/v1/state` serves and fills the chat and
//! row stores the read routes serve.
//!
//! The host's own rows and activity come back to it as the room broadcast
//! them, like everyone else's: that is what fills its row store and puts
//! `row` and `session` events on its feed.
//!
//! Exposure notices ([`Exposure`]) are feed `notice`s with `exposure: true`
//! and a `code`, and stand in [`Mirror::exposure`] (one entry per code, the
//! newest `ts`) until what they announce is undone or the room ends.
//!
//! Code sharing ([`set_grant`], [`sync_host`](super::sync_host)) is on by
//! itself. The person's two switches ([`Want`], both on) say what they
//! want; the room's grant is that, less what can't be shared now (no usable
//! repository: nothing; an uncommitted level refused there: commits only).
//! It is worked out at share and again every [`HEAD_POLL`], so a merge
//! finished brings the uncommitted level back with no one asking. The same
//! tick reads HEAD and tells the room when it moved (never where to), and
//! sends the guests that watch for them the paths of commits it moved on by
//! ([`changes`](super::changes)). The
//! standing `shared` notice says what an admitted guest gets with the grant
//! as it is; it is announced again when that widens and corrected in place
//! when it narrows. Guests' offers ([`offer_host`](super::offer_host)) are
//! taken exactly while the grant has commits. Whether a given guest is answered at all is
//! [`CodeHost`]'s (`Relation`); while full clones are allowed
//! ([`set_clones`], one box for the whole room), a `copy` notice stands. Each change of the grant, the switches, HEAD or a guest's
//! standing becomes a `code` feed event, all of `code` as state has it.
//! Ending the role deletes the room's snapshot ref
//! (`refs/coroh/<room>/wip`) and its ledger entry, after the room's
//! transfers are cut.
//!
//! Shared ports ([`forward_host`](super::forward_host)): every
//! `HostMsg::Ports` the room broadcasts becomes a `ports` feed event; the
//! list itself, with each port's counters, is read from the room's forward
//! counters ([`HostCtl::fwd`]), which the room loop keeps in step with it.
//! While ports are shared, each join request in state and in the
//! `requests` event names them (what admitting gives; while anyone waits,
//! each change of the list sends the `requests` event again, after the
//! `ports` event, so the latest one is never stale), and the `admitted`
//! notice says the guest got them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use coroh_proto::crypto::{Verified, verify_entry};
use coroh_proto::{
    Activity, ChatEntry, ChatKind, CodeGrant, Doing, EndpointId, HostMsg, IdentityId, JoinRequest,
    Member, Role, RoomKind, SessionStatus,
};
use coroh_room::{
    HostAction, HostActionError, KnownPeer, NewRow, RoomInput, RowKey, RowsError, RowsOutcome,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::feed::{Feed, event};
use super::forward_host;
use super::changes::{Changes, May, Tips};
use super::offer_host::{OfferHost, TakeConfig};
use super::limit::SizeWarning;
use super::spill::Spill;
use super::store::{ChatStore, RowStore, activity_event, keep_rows};
use super::watch::{Room, Watching, overlap_event, watches_event};
use super::sync_host::{Code, CodeHost, Head, Relation};
use crate::host::{self, FwdShared, HostHandle, HostSetup, LoopIn, RoomSnapshot, SyncServer};
use crate::identity;

/// Exposure notice texts (each widens what guests can read).
pub(crate) const SHARED: &str = "sharing this session: anyone you admit can read this conversation from this point on, including the rest of a turn that is running now";
/// What [`SHARED`] gains while commits are shared, and then uncommitted
/// changes.
pub(crate) const SHARED_COMMITS: &str = ", copy the commits your checkout is on, and offer you commits";
pub(crate) const SHARED_UNCOMMITTED: &str = ", and read your uncommitted changes, including new files that .gitignore does not exclude; they are not checked for secrets";
pub(crate) const ADMITTED: &str =
    "a guest was let in: they can read this conversation since you started sharing";
/// [`ADMITTED`] while code is shared.
pub(crate) const ADMITTED_CODE: &str = "a guest was let in: they can read this conversation since you started sharing, and the code you share";
pub(crate) const COPY: &str = "anyone in this session can take a full clone of this repository, with its history";

/// How often the grant is worked out again, and HEAD read while the person
/// wants code shared.
pub(crate) const HEAD_POLL: Duration = Duration::from_secs(5);
pub(crate) const UNLOCKED: &str =
    "the room is unlocked: anyone with the ticket can ask to join again";

/// A change that widens what guests can read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Exposure {
    /// `POST /v1/share` succeeded; stands until the room ends, its text
    /// following the grant.
    Shared(CodeGrant),
    /// `POST /v1/admit` succeeded; stands until the room ends. `code`:
    /// while code was shared; `ports`: the ports shared then.
    Admitted { code: bool, ports: Vec<u16> },
    /// The room went from locked to unlocked; stands until it is locked.
    Unlocked,
    /// Full clones are allowed (`POST /v1/sync/clones`); stands exactly
    /// while they are.
    Copy,
    /// Ports are shared, these now (`POST /v1/forward`); each port added
    /// announces it again, stopping one corrects the standing text, and it
    /// stands until the last is stopped.
    Ports(Vec<u16>),
}

impl Exposure {
    pub fn code(&self) -> &'static str {
        match self {
            Exposure::Shared(_) => "shared",
            Exposure::Admitted { .. } => "admitted",
            Exposure::Unlocked => "unlocked",
            Exposure::Copy => "copy",
            Exposure::Ports(_) => "ports",
        }
    }

    pub fn text(&self) -> String {
        match self {
            Exposure::Shared(g) => format!(
                "{SHARED}{}{}",
                if g.commits { SHARED_COMMITS } else { "" },
                if g.uncommitted { SHARED_UNCOMMITTED } else { "" },
            ),
            Exposure::Admitted { code, ports } => match (code, ports.is_empty()) {
                (false, true) => ADMITTED.to_string(),
                (true, true) => ADMITTED_CODE.to_string(),
                (false, false) => format!("{ADMITTED}, and your local {}", forward_host::list_text(ports)),
                (true, false) => {
                    format!("{ADMITTED}, the code you share, and your local {}", forward_host::list_text(ports))
                }
            },
            Exposure::Unlocked => UNLOCKED.into(),
            Exposure::Copy => COPY.into(),
            Exposure::Ports(ports) => forward_host::exposure_text(ports),
        }
    }
}

/// The person's two switches for code sharing. Both start on; only a person
/// moves them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Want {
    pub code: bool,
    pub uncommitted: bool,
}

impl Default for Want {
    fn default() -> Self {
        Want { code: true, uncommitted: true }
    }
}

/// What `/v1/state` serves, kept from the host's frames and the room loop's
/// answers.
#[derive(Debug, Default)]
pub(crate) struct Mirror {
    pub locked: bool,
    pub members: Vec<Member>,
    pub requests: Vec<JoinRequest>,
    pub chat_seq: u64,
    /// The room is over (stopped, lease, or its loop ended).
    pub ended: bool,
    /// The standing exposure notices, oldest first, one per kind, with the
    /// time (ms) of the newest.
    pub exposure: Vec<(Exposure, u64)>,
    /// What each member's Claude is doing (host first), the row seq and the
    /// host's last row, as last read from the room loop.
    pub sessions: Vec<(EndpointId, Activity)>,
    pub row_seq: u64,
    pub last_row: Option<RowKey>,
    /// What the person wants shared of the code.
    pub want: Want,
    /// The room's code grant: `want`, less what can't be shared now.
    pub grant: CodeGrant,
    /// The host's HEAD and branch, as last read.
    pub head: Head,
}

impl Mirror {
    /// `exposure` as `/v1/state` serves it.
    pub fn exposure_json(&self) -> Vec<Value> {
        self.exposure
            .iter()
            .map(|(x, ts)| json!({ "code": x.code(), "text": x.text(), "ts": ts }))
            .collect()
    }
}

/// What a request handler needs to act on the room (cheap to clone).
#[derive(Clone)]
pub(crate) struct HostCtl {
    pub loop_tx: mpsc::UnboundedSender<LoopIn>,
    pub ticket: String,
    pub me: EndpointId,
    pub identity: IdentityId,
    /// The name of this person's own identity the room runs as (an
    /// identity label: own-machine, strict charset).
    pub identity_name: Arc<str>,
    pub mirror: Arc<Mutex<Mirror>>,
    pub chat: Arc<Mutex<ChatStore>>,
    pub rows: Arc<Mutex<RowStore>>,
    /// The share point the client gave `POST /v1/share` (opaque: the
    /// newest transcript id at share time), fixed for the room's life and
    /// served by `/v1/state`; never sent to guests.
    pub anchor: Option<String>,
    feed: Arc<Feed>,
    /// Held across a `/v1/session` round trip, so the mirror follows the
    /// order the room applied the changes in.
    session_lock: Arc<tokio::sync::Mutex<()>>,
    /// The same for `/v1/sync/grant`.
    grant_lock: Arc<tokio::sync::Mutex<()>>,
    /// The same for the port routes (and an admit, whose notice names the
    /// ports shared).
    pub(super) ports_lock: Arc<tokio::sync::Mutex<()>>,
    /// The room's forward counters: the shared ports (kept in step with
    /// the room's list by the room loop), each with its connections, bytes
    /// and the family it keeps to.
    pub fwd: Arc<FwdShared>,
    /// The repository the share named, or why there is none.
    pub code: Code,
    /// The key the share was made with (`grant_key`): turning code sharing
    /// back on, or allowing full clones, needs it; narrowing does
    /// not. Only the client that shared
    /// holds it (the mod, in memory); it is in no answer, no state, no file
    /// and no log, so the token the info file gives every process of this
    /// user is not enough to widen the grant. `None`: nothing widens after the share.
    pub grant_key: Option<Arc<str>>,
    /// Guests' offers back, and taking them (`offer_host`).
    pub offers: Arc<OfferHost>,
    /// The host's own watches, everyone else's, and the updates that wait.
    pub watching: Arc<Watching>,
    /// What this session changed in the repository.
    pub changes: Arc<Changes>,
    /// This daemon's files: they go with the room.
    spill: Arc<Spill>,
}

impl HostCtl {
    /// The shared ports now, ascending (none once the room has ended).
    pub fn ports(&self) -> Vec<u16> {
        if self.mirror.lock().unwrap().ended {
            return Vec::new();
        }
        self.fwd.listed()
    }

    /// Announce `x` on the feed and keep it in the standing list.
    pub fn expose(&self, x: Exposure) {
        expose(&self.feed, &self.mirror, x);
    }

    /// Put `code` on the feed as it is now.
    fn push_code(&self) {
        push_code(&self.feed, &self.code, &self.mirror);
    }

    /// Take down the standing notice `code`.
    pub fn unexpose(&self, code: &str) {
        self.mirror.lock().unwrap().exposure.retain(|(x, _)| x.code() != code);
    }
}

/// The running host role.
pub(crate) struct HostRole {
    pub ctl: HostCtl,
    handle: Option<HostHandle>,
    pump: tokio::task::JoinHandle<()>,
    head_poll: Option<tokio::task::JoinHandle<()>>,
}

/// Open the room as `me_id` (the share route picked it: `as`, else the
/// default identity): approval, `CoClaude`, with the repository the share
/// named and its grant key ([`HostCtl::grant_key`]), each guest's outbound
/// byte budget, the forward and PUSH streams' time bounds and a take's
/// bounds. `on_end` is called if the room loop ends by itself.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start(
    feed: Arc<Feed>,
    me_id: identity::Identity,
    name: Option<String>,
    anchor: Option<String>,
    no_relay: bool,
    (guest_queue_bytes, fwd_limits, push_limits, take_cfg): (usize, host::FwdLimits, host::PushLimits, TakeConfig),
    (code, grant_key, spill, limit): (Code, Option<String>, Arc<Spill>, Arc<SizeWarning>),
    on_end: impl FnOnce() + Send + 'static,
) -> Result<HostRole> {
    let identity = me_id.id();
    let offers = OfferHost::new(take_cfg, feed.clone(), code.clone(), limit);
    let identity_name = me_id.name.clone();
    let host_name = name.unwrap_or_else(|| me_id.display.clone());
    let known: HashMap<IdentityId, KnownPeer> = identity::peers()?
        .into_iter()
        .map(|p| {
            (
                p.id,
                KnownPeer {
                    label: p.label,
                    kind: p.kind,
                },
            )
        })
        .collect();
    let handle = host::start(HostSetup {
        me_id,
        room_key: None,
        room_lock: None,
        host_name,
        allow: Default::default(),
        known,
        join_code: false,
        no_relay,
        ticket_file: None,
        kind: RoomKind::CoClaude,
        guest_queue_bytes,
        sync_request_timeout: coroh_proto::sync::REQUEST_TIMEOUT,
        sync_server: code
            .host()
            .map(|h| h.clone() as Arc<dyn SyncServer>),
        sync_idle: coroh_proto::sync::IDLE,
        sync_min_rate: host::SYNC_MIN_RATE,
        fwd_limits,
        fwd_notify: Some(forward_host::notifier(feed.clone())),
        push_server: code.host().map(|_| offers.clone() as Arc<dyn host::PushServer>),
        push_limits,
    })
    .await?;
    attach(feed, handle, (identity, identity_name), anchor, (code, grant_key, offers, spill), on_end).await
}

/// The rest of [`start`] once the room is open: the mirror, the pump and
/// the HEAD poll around `handle`, a room hosted by `identity` (saved here
/// as `identity_name`), whose PUSH server is `offers`.
pub(crate) async fn attach(
    feed: Arc<Feed>,
    mut handle: HostHandle,
    (identity, identity_name): (IdentityId, String),
    anchor: Option<String>,
    (code, grant_key, offers, spill): (Code, Option<String>, Arc<OfferHost>, Arc<Spill>),
    on_end: impl FnOnce() + Send + 'static,
) -> Result<HostRole> {
    if let Some(h) = code.host() {
        h.set_room(handle.me);
    }
    offers.set_room(handle.me);
    let head = match code.host() {
        Some(h) => read_head(h).await,
        None => Head::default(),
    };
    let snap = snapshot(&handle.loop_tx)
        .await
        .context("reading the new room")?;
    let mirror = Arc::new(Mutex::new(Mirror {
        locked: snap.locked,
        members: snap.members,
        requests: Vec::new(),
        chat_seq: snap.chat_seq,
        ended: false,
        exposure: Vec::new(),
        sessions: snap.sessions,
        row_seq: snap.row_seq,
        last_row: snap.last_row,
        want: Want::default(),
        grant: CodeGrant::NONE,
        head,
    }));
    if let Some(h) = code.host() {
        let (feed, mirror) = (feed.clone(), mirror.clone());
        h.on_change(move |h| {
            let v = host_json(h, &mirror.lock().unwrap());
            feed.push(event("code", v));
        });
    }
    let chat = Arc::new(Mutex::new(ChatStore::default()));
    let row_store = Arc::new(Mutex::new(RowStore::default()));
    let watching = Arc::new(Watching::default());
    let changes = Arc::new(Changes::of(handle.me));
    let ctl = HostCtl {
        loop_tx: handle.loop_tx.clone(),
        ticket: handle.ticket.clone(),
        me: handle.me,
        identity,
        identity_name: Arc::from(identity_name),
        mirror: mirror.clone(),
        chat: chat.clone(),
        rows: row_store.clone(),
        anchor,
        feed: feed.clone(),
        session_lock: Default::default(),
        grant_lock: Default::default(),
        ports_lock: Default::default(),
        fwd: handle.fwd.clone(),
        code: code.clone(),
        grant_key: grant_key.map(Arc::from),
        offers: offers.clone(),
        watching: watching.clone(),
        changes: changes.clone(),
        spill: spill.clone(),
    };
    let host_rx = handle.take_host_rx();
    let pump = tokio::spawn(pump(host_rx, (feed, mirror), (chat, row_store), (watching, changes, ctl.loop_tx.clone()), (handle.fwd.clone(), offers, code.clone(), spill), handle.me, on_end));
    let head_poll = code.host().is_some().then(|| tokio::spawn(poll_code(ctl.clone())));
    Ok(HostRole {
        ctl,
        handle: Some(handle),
        pump,
        head_poll,
    })
}

/// HEAD and its branch, read off the runtime.
pub(crate) async fn read_head(h: &Arc<CodeHost>) -> Head {
    let h = h.clone();
    tokio::task::spawn_blocking(move || h.head())
        .await
        .unwrap_or_default()
}

/// Keep the mirror's HEAD fresh; when it moved, the room is told so (it
/// tells guests that, not where to).
fn note_head(ctl: &HostCtl, head: Head) {
    let moved = {
        let mut m = ctl.mirror.lock().unwrap();
        std::mem::replace(&mut m.head, head.clone()) != head
    };
    if moved {
        let _ = ctl.loop_tx.send(LoopIn::Input(RoomInput::HeadMoved));
    }
}

/// Work the grant out again every [`HEAD_POLL`] (which reads HEAD while the
/// person wants code shared), and tell the guests that watch for them of
/// commits HEAD moved on by.
async fn poll_code(ctl: HostCtl) {
    let Some(h) = ctl.code.host().cloned() else { return };
    // What this session starts from.
    let first = h.clone();
    ctl.changes.poll(move || first.current().ok(), Tips::Head, Vec::new()).await;
    loop {
        tokio::time::sleep(HEAD_POLL).await;
        let shared = {
            let _order = ctl.grant_lock.lock().await;
            if ctl.mirror.lock().unwrap().ended {
                return;
            }
            match apply(&ctl).await {
                Err(_) => return,
                Ok(g) => g.is_ok_and(|g| g.commits),
            }
        };
        tell_commits(&ctl, &h, shared).await;
    }
}

/// Send each guest that watches for them, and to which this repository is
/// not another (`Relation::Same`, or `Copy` while the box is ticked), the
/// matching paths of commits made since the last look; while commits are not
/// shared, only forget where HEAD was.
async fn tell_commits(ctl: &HostCtl, h: &Arc<CodeHost>, shared: bool) {
    let may = |p: &EndpointId| {
        let m = ctl.mirror.lock().unwrap();
        m.members.iter().find(|x| x.peer == *p).is_some_and(|x| h.relation(&x.identity) != Relation::Other)
    };
    let asked = ctl.watching.commit_globs().into_iter().filter(|(p, _)| may(p)).collect();
    let repo = shared.then(|| h.clone());
    for c in ctl.changes.poll(move || repo?.current().ok(), Tips::Head, asked).await {
        // The box, or the switch, may have moved meanwhile.
        if may(&c.to) && ctl.mirror.lock().unwrap().want.code {
            let msg = RoomInput::HostCommits { to: c.to, count: c.count, paths: c.paths, more: c.more };
            let _ = ctl.loop_tx.send(LoopIn::Input(msg));
        }
    }
}

/// What the guest `who` may learn, by editing a file, of the changes git
/// knows of here: what it could read of them, so nothing outside the
/// repository, and each level only while it is shared and wanted.
fn may_ask(h: &CodeHost, mirror: &Mutex<Mirror>, who: EndpointId) -> May {
    let m = mirror.lock().unwrap();
    match m.members.iter().find(|x| x.peer == who) {
        Some(x) if m.want.code && h.relation(&x.identity) != Relation::Other => {
            May { committed: m.grant.commits, uncommitted: m.grant.uncommitted && m.want.uncommitted }
        }
        _ => May::default(),
    }
}

/// Why code sharing is refused: a fixed reason code (`open_room`, a
/// `coroh_git::Unavailable` code).
pub(crate) type GrantRefused = &'static str;

/// Bring the room's grant, and with it whether guests can offer commits, in
/// line with what the person wants and what can be shared now, under
/// [`HostCtl::grant_lock`]. The room is always told both (it ignores what
/// changes nothing): the mirror follows the room's frames and can be behind.
/// `Ok(Err)`: they want code shared and none can be (the grant is then
/// none); `Err`: the room loop is gone. An uncommitted level refused here is no error: commits are shared
/// without it ([`CodeHost::uncommitted_reason`] says why).
async fn apply(ctl: &HostCtl) -> Result<std::result::Result<CodeGrant, GrantRefused>> {
    let want = ctl.mirror.lock().unwrap().want;
    let mut refused = None;
    let mut grant = CodeGrant::NONE;
    let mut reason_changed = false;
    if want.code {
        match &ctl.code {
            Code::Unavailable(u) => refused = Some(u.code()),
            Code::Available(h) => {
                let before = h.uncommitted_reason();
                let check = h.clone();
                let checked = tokio::task::spawn_blocking(move || check.check_uncommitted())
                    .await
                    .map_err(|e| anyhow!("checking the repository: {e}"))?;
                match checked {
                    Err(u) => refused = Some(u.code()),
                    Ok(why) => {
                        // Before the grant, so state has HEAD when guests ask.
                        note_head(ctl, read_head(h).await);
                        reason_changed = why != before;
                        grant = CodeGrant { commits: true, uncommitted: want.uncommitted && why.is_none() };
                    }
                }
            }
        }
    }
    match action(ctl, HostAction::CodeGrant(grant)).await? {
        Ok(()) => {
            let was = std::mem::replace(&mut ctl.mirror.lock().unwrap().grant, grant);
            if was != grant {
                restate_shared(&ctl.feed, &ctl.mirror);
            } else if reason_changed {
                ctl.push_code();
            }
        }
        // The room kept the grant it had: none.
        Err(HostActionError::OpenRoom) => return Ok(Err("open_room")),
        Err(e) => return Err(anyhow!("the room refused the grant: {e}")),
    }
    // Offers are taken exactly while commits are shared.
    let take = grant.commits && ctl.offers.unavailable().is_none();
    action(ctl, HostAction::AcceptOffers(take)).await?.map_err(|e| anyhow!("the room refused offers: {e}"))?;
    if take != ctl.offers.accepting() {
        ctl.offers.on_open(take);
    }
    Ok(refused.map_or(Ok(grant), Err))
}

/// The first grant, at share: whatever can be shared is.
pub(crate) async fn share_code(ctl: &HostCtl) -> CodeGrant {
    let _order = ctl.grant_lock.lock().await;
    match apply(ctl).await {
        Ok(Ok(g)) => g,
        Ok(Err(why)) => {
            tracing::info!("no code is shared: {why}");
            CodeGrant::NONE
        }
        Err(e) => {
            tracing::warn!("setting up code sharing: {e:#}");
            CodeGrant::NONE
        }
    }
}

/// Move the person's switches, and answer the grant that makes; `Err` if
/// the room loop is gone. Turning something on that can't be shared is
/// refused with the reason and moves nothing, except an uncommitted level
/// refused in the repository now: that one is wanted from here on, and goes
/// on when it can. Turning off always works, and turning commits off ends
/// full clones too: turned on again, they start unallowed.
pub(crate) async fn set_grant(
    ctl: &HostCtl,
    code: Option<bool>,
    uncommitted: Option<bool>,
) -> Result<std::result::Result<CodeGrant, GrantRefused>> {
    let _order = ctl.grant_lock.lock().await;
    let (before, had) = {
        let mut m = ctl.mirror.lock().unwrap();
        let before = m.want;
        m.want.code = code.unwrap_or(before.code);
        m.want.uncommitted = uncommitted.unwrap_or(before.uncommitted);
        (before, m.grant)
    };
    let out = apply(ctl).await?;
    if code == Some(false) {
        put_clones(ctl, false);
    }
    let on = code == Some(true) || uncommitted == Some(true);
    if let (Err(why), true) = (out, on) {
        ctl.mirror.lock().unwrap().want = before;
        return Ok(Err(why));
    }
    // As applied, not as mirrored since.
    let grant = out.unwrap_or(CodeGrant::NONE);
    let want = ctl.mirror.lock().unwrap().want;
    if want != before && grant == had {
        // No frame of the room's will say so.
        ctl.push_code();
    }
    Ok(Ok(grant))
}

/// Allow full clones, or stop them: `Err` with a fixed code when they can't
/// be allowed (`open_room`, `commits_off`, an `Unavailable` code). Stopping
/// always works. The room is told, so guests ask again what they may have.
pub(crate) async fn set_clones(ctl: &HostCtl, allow: bool) -> Result<std::result::Result<(), GrantRefused>> {
    let _order = ctl.grant_lock.lock().await;
    if allow {
        let h = match &ctl.code {
            Code::Available(h) => h,
            Code::Unavailable(u) => return Ok(Err(u.code())),
        };
        if let Some(u) = h.unavailable() {
            return Ok(Err(u.code()));
        }
        if !snapshot(&ctl.loop_tx).await?.admits_every_guest {
            return Ok(Err("open_room"));
        }
        if !ctl.mirror.lock().unwrap().grant.commits {
            return Ok(Err("commits_off"));
        }
    }
    put_clones(ctl, allow);
    Ok(Ok(()))
}

/// Set the box, its standing `copy` notice, and tell the room, if that
/// changes anything. Under [`HostCtl::grant_lock`].
fn put_clones(ctl: &HostCtl, allow: bool) {
    if !ctl.code.host().is_some_and(|h| h.set_clones(allow)) {
        return;
    }
    if allow {
        ctl.expose(Exposure::Copy);
    } else {
        ctl.unexpose("copy");
    }
    let _ = ctl.loop_tx.send(LoopIn::Input(RoomInput::HeadMoved));
}

/// The guest `who` was removed: that it proved itself goes too.
pub(crate) fn forget_guest(ctl: &HostCtl, who: &IdentityId) {
    if let Some(h) = ctl.code.host() {
        h.forget(who);
    }
}

/// Bring the standing `shared` notice in line with the grant: announced
/// again when it widened, corrected in place when it narrowed; nothing
/// before the share has put it up.
fn restate_shared(feed: &Feed, mirror: &Mutex<Mirror>) {
    let wider = {
        let mut m = mirror.lock().unwrap();
        let grant = m.grant;
        match m.exposure.iter_mut().find_map(|(x, _)| match x {
            Exposure::Shared(g) if *g != grant => Some(g),
            _ => None,
        }) {
            None => None,
            // Set under the lock that found it wider: a route and the pump
            // come here for the same change, and one of them announces it.
            Some(g) => {
                let wider = grant.widens(*g);
                *g = grant;
                wider.then_some(grant)
            }
        }
    };
    if let Some(g) = wider {
        expose(feed, mirror, Exposure::Shared(g));
    }
}

impl HostRole {
    /// End the room (guests get a clean close). The caller has already put
    /// the `ended` event on the feed.
    pub async fn end(&mut self) {
        {
            let mut m = self.ctl.mirror.lock().unwrap();
            m.ended = true;
            m.exposure.clear();
        }
        self.pump.abort();
        if let Some(p) = self.head_poll.take() {
            p.abort();
        }
        self.ctl.changes.end();
        self.ctl.spill.clear();
        self.ctl.offers.limit.reset();
        // A running take stops and sets no ref; taken refs stay.
        self.ctl.offers.end_room();
        if let Some(h) = self.handle.take() {
            h.shutdown().await;
        }
        // Transfers are cut; now the room's snapshot ref goes.
        if let Some(h) = self.ctl.code.host().cloned() {
            let _ = tokio::task::spawn_blocking(move || h.end_room()).await;
        }
    }
}

async fn snapshot(loop_tx: &mpsc::UnboundedSender<LoopIn>) -> Result<RoomSnapshot> {
    let (tx, rx) = oneshot::channel();
    loop_tx
        .send(LoopIn::Snapshot(tx))
        .map_err(|_| anyhow!("the room loop is gone"))?;
    Ok(rx.await?)
}

/// Do a host action; `Err` if the room loop is gone.
pub(crate) async fn action(
    ctl: &HostCtl,
    action: HostAction,
) -> Result<Result<(), HostActionError>> {
    let (reply, rx) = oneshot::channel();
    ctl.loop_tx
        .send(LoopIn::Action { action, reply })
        .map_err(|_| anyhow!("the room loop is gone"))?;
    Ok(rx.await?)
}

/// Hand the room a batch of rows; `Err` if the room loop is gone. The
/// mirror's row seq and last row follow an accepted batch.
pub(crate) async fn rows(
    ctl: &HostCtl,
    rows: Vec<NewRow>,
) -> Result<Result<RowsOutcome, RowsError>> {
    let (reply, rx) = oneshot::channel();
    ctl.loop_tx
        .send(LoopIn::Rows { rows, reply })
        .map_err(|_| anyhow!("the room loop is gone"))?;
    let out = rx.await?;
    if let Ok(o) = &out {
        let mut m = ctl.mirror.lock().unwrap();
        m.row_seq = o.row_seq;
        m.last_row = o.last_row;
    }
    Ok(out)
}

/// Set what the host's Claude is doing (`None` leaves that part as it is);
/// `Err` if the room loop is gone.
pub(crate) async fn set_session(
    ctl: &HostCtl,
    status: Option<SessionStatus>,
    doing: Option<Option<Doing>>,
) -> Result<Activity> {
    let _order = ctl.session_lock.lock().await;
    let (reply, rx) = oneshot::channel();
    ctl.loop_tx
        .send(LoopIn::Session { status, doing, reply })
        .map_err(|_| anyhow!("the room loop is gone"))?;
    let now = rx.await?;
    if let Some((_, host)) = ctl.mirror.lock().unwrap().sessions.first_mut() {
        *host = now.clone();
    }
    Ok(now)
}

/// Bring the mirror's sessions, row seq and last row up to date from
/// the room loop (a no-op once the room has ended: the last values stay).
pub(crate) async fn refresh(ctl: &HostCtl) {
    if ctl.mirror.lock().unwrap().ended {
        return;
    }
    let read = tokio::time::timeout(std::time::Duration::from_secs(2), snapshot(&ctl.loop_tx));
    if let Ok(Ok(snap)) = read.await {
        let mut m = ctl.mirror.lock().unwrap();
        m.sessions = snap.sessions;
        m.row_seq = snap.row_seq;
        m.last_row = snap.last_row;
    }
}

/// Announce `x` on the feed and keep it in the mirror's standing list (the
/// list first, so a reader that sees the event finds it in `/v1/state`).
fn expose(feed: &Feed, mirror: &Mutex<Mirror>, x: Exposure) {
    let ev = exposure_event(&x);
    {
        let mut m = mirror.lock().unwrap();
        m.exposure.retain(|(y, _)| y.code() != x.code());
        m.exposure.push((x, crate::lineio::now_ms()));
    }
    feed.push(ev);
}

async fn pump(
    mut host_rx: mpsc::UnboundedReceiver<HostMsg>,
    (feed, mirror): (Arc<Feed>, Arc<Mutex<Mirror>>),
    (chat, rows): (Arc<Mutex<ChatStore>>, Arc<Mutex<RowStore>>),
    (watching, changes, loop_tx): (Arc<Watching>, Arc<Changes>, mpsc::UnboundedSender<LoopIn>),
    (fwd, offers, code, spill): (Arc<FwdShared>, Arc<OfferHost>, Code, Arc<Spill>),
    me: EndpointId,
    on_end: impl FnOnce(),
) {
    let keep_chat = |e: &ChatEntry| {
        let ev = chat_event(e, &me);
        mirror.lock().unwrap().chat_seq = e.seq;
        chat.lock().unwrap().push(e.seq, &ev);
        feed.push(ev);
    };
    while let Some(msg) = host_rx.recv().await {
        match msg {
            HostMsg::Chat(e) => keep_chat(&e),
            HostMsg::ChatHistory(h) => h.iter().for_each(keep_chat),
            HostMsg::Presence(members) => {
                let v = members.iter().map(member_json).collect::<Vec<_>>();
                let before = std::mem::replace(&mut mirror.lock().unwrap().members, members.clone());
                watching.on_presence(Room { me, members: &members });
                feed.push(event("presence", json!({ "members": v })));
                // Who the guests are is part of `code` too.
                if code.host().is_some_and(|h| h.guests_json(&before) != h.guests_json(&members)) {
                    push_code(&feed, &code, &mirror);
                }
            }
            HostMsg::JoinRequests(list) => {
                let ports = fwd.listed();
                let v = list.iter().map(|r| request_json(r, &ports)).collect::<Vec<_>>();
                mirror.lock().unwrap().requests = list;
                feed.push(event("requests", json!({ "requests": v })));
            }
            HostMsg::RoomState { locked } => {
                let was = {
                    let mut m = mirror.lock().unwrap();
                    if locked {
                        m.exposure.retain(|(x, _)| *x != Exposure::Unlocked);
                    }
                    std::mem::replace(&mut m.locked, locked)
                };
                feed.push(event("room", json!({ "locked": locked })));
                if was && !locked {
                    expose(&feed, &mirror, Exposure::Unlocked);
                }
            }
            HostMsg::Notice(text) => {
                feed.push(event("notice", json!({ "text": text })));
            }
            HostMsg::Code { grant, .. } => {
                mirror.lock().unwrap().grant = grant;
                restate_shared(&feed, &mirror);
                push_code(&feed, &code, &mirror);
            }
            HostMsg::Ports { ports } => {
                // The standing exposure follows the room's list as it is
                // now (this frame may be older than a route's change).
                let now = fwd.listed();
                forward_host::restate(&mirror, &now);
                feed.push(event("ports", json!({ "role": "host", "ports": ports })));
                // What admitting a waiting guest gives changed: their
                // requests again, naming the list now.
                let waiting = {
                    let m = mirror.lock().unwrap();
                    m.requests.iter().map(|r| request_json(r, &now)).collect::<Vec<_>>()
                };
                if !waiting.is_empty() {
                    feed.push(event("requests", json!({ "requests": waiting })));
                }
            }
            HostMsg::Offers { open } => offers.on_open(open),
            HostMsg::OfferList(list) => offers.on_list(list).await,
            HostMsg::Rows(new) => {
                watching.on_rows(Room { me, members: &mirror.lock().unwrap().members }, &new);
                for v in keep_rows(&rows, new, Some(me)) {
                    feed.push(event("row", json!({ "row": v })));
                }
            }
            // State reads `sessions` from the room loop.
            HostMsg::Activity { from, activity } => {
                let room = Room { me, members: &mirror.lock().unwrap().members };
                watching.on_activity(room, from, &activity, Instant::now());
                if from != me && let Some(h) = code.host().cloned() {
                    let (tx, mirror, code) = (loop_tx.clone(), mirror.clone(), h.clone());
                    let may = move || may_ask(&code, &mirror, from);
                    changes.on_activity(from, &activity, move || h.current().ok(), may, move |path| async move {
                        let _ = tx.send(LoopIn::Input(RoomInput::HostOverlap { with: from, path }));
                    });
                }
                feed.push(activity_event(from, &activity));
            }
            // Its own list comes back too: that one is kept already.
            HostMsg::Watches { from, watches } => {
                let kept = watching.on_watches(Room { me, members: &mirror.lock().unwrap().members }, from, &watches, Instant::now());
                if kept {
                    feed.push(watches_event(from, &watches));
                }
            }
            HostMsg::Commits { from, count, paths, more } => {
                watching.on_commits(Room { me, members: &mirror.lock().unwrap().members }, from, count, &paths, more);
            }
            HostMsg::Overlap { editor, other, path } => {
                let shown = watching.on_overlap(Room { me, members: &mirror.lock().unwrap().members }, editor, other, &path);
                if shown {
                    feed.push(overlap_event(editor, other, &path));
                }
            }
            // Typing isn't fed.
            _ => {}
        }
    }
    offers.end_room();
    watching.end();
    changes.end();
    spill.clear();
    offers.limit.reset();
    // The room loop ended by itself.
    let first = {
        let mut m = mirror.lock().unwrap();
        m.exposure.clear();
        !std::mem::replace(&mut m.ended, true)
    };
    if first {
        feed.push(event("ended", json!({ "reason": "room_closed" })));
        on_end();
    }
}

/// The `code` feed event: [`code_json`] as it is now.
fn push_code(feed: &Feed, code: &Code, mirror: &Mutex<Mirror>) {
    let v = code_json(code, &mirror.lock().unwrap());
    feed.push(event("code", v));
}

/// `code` in a host's `/v1/state` and `code` events: whether code can be
/// shared, the folder, what the person wants, the grant that makes, why the
/// uncommitted level is refused, HEAD and branch, whether full clones are
/// allowed, and what each guest is to this repository.
pub(crate) fn code_json(code: &Code, m: &Mirror) -> Value {
    match code {
        Code::Available(h) => host_json(h, m),
        Code::Unavailable(u) => any_code_json(None, Some(*u), m),
    }
}

fn host_json(h: &CodeHost, m: &Mirror) -> Value {
    any_code_json(Some(h), h.unavailable(), m)
}

fn any_code_json(h: Option<&CodeHost>, unavailable: Option<coroh_git::Unavailable>, m: &Mirror) -> Value {
    json!({
        "available": unavailable.is_none(),
        "reason": unavailable.map(|u| u.code()),
        "root": h.map(|h| h.root().to_string_lossy().into_owned()),
        "want": { "code": m.want.code, "uncommitted": m.want.uncommitted },
        "grant": grant_json(m.grant),
        "uncommitted_reason": h.and_then(|h| h.uncommitted_reason()).map(|r| r.code()),
        "head": m.head.head.map(hex::encode),
        "branch": m.head.branch,
        "clones": h.is_some_and(CodeHost::clones),
        "guests": h.map(|h| h.guests_json(&m.members)).unwrap_or_default(),
    })
}

pub(crate) fn grant_json(g: CodeGrant) -> Value {
    json!({ "commits": g.commits, "uncommitted": g.uncommitted })
}

/// An exposure notice event: something now lets guests read more.
fn exposure_event(x: &Exposure) -> serde_json::Map<String, Value> {
    event(
        "notice",
        json!({ "text": x.text(), "exposure": true, "code": x.code() }),
    )
}

fn chat_event(e: &ChatEntry, room: &EndpointId) -> serde_json::Map<String, Value> {
    let verified = matches!(verify_entry(e, room), Verified::By(_));
    event(
        "chat",
        json!({
            "seq": e.seq,
            "ts": e.ts_ms,
            "who": e.from_name,
            "from": e.from.map(|p| hex::encode(p.0)),
            "kind": match e.kind { ChatKind::Human => "human", ChatKind::System => "system" },
            "text": e.text,
            "verified": verified,
        }),
    )
}

pub(crate) fn member_json(m: &Member) -> Value {
    json!({
        "peer": hex::encode(m.peer.0),
        "identity": hex::encode(m.identity.0),
        "kind": m.kind.as_str(),
        "name": m.name,
        "role": match m.role { Role::Host => "host", Role::Guest => "guest" },
    })
}

/// A join request as state and the feed show it; `ports` are the ports
/// shared now, which admitting gives the guest.
pub(crate) fn request_json(r: &JoinRequest, ports: &[u16]) -> Value {
    json!({
        "peer": hex::encode(r.peer.0),
        "identity": hex::encode(r.identity.0),
        "kind": r.kind.as_str(),
        "name": r.name,
        "known": r.known,
        "ports": ports,
    })
}

#[cfg(test)]
#[path = "host_role_tests.rs"]
mod tests;
