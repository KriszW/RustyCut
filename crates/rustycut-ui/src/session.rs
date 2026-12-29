//! The open project. Screens read signals and submit commands; whether the project is a folder on
//! this computer or shared through a server only matters in here.

use crate::App;
use crate::api::{Account, Installed, Job, ProjectAccess};
use crate::desktop;
use crate::ui::Toasts;
use crate::work::{CANCELLED, Work};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::{Either, select};
use futures::{SinkExt, StreamExt};
use gloo_net::websocket::{Message, WebSocketError, futures::WebSocket};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use leptos::task::spawn_local;
use rustycut::arrange::Placed;
use rustycut::facecam_sync::in_step;
use rustycut::replica::{ClientMessage, Member, Outgoing, Presence, ServerMessage};
use rustycut::{Asset, Clip, Command, Ms, Project, ProjectKind, Replica, Sequence, Track};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

/// Steps for undo are stored in the browser under this and the project.
const UNDO_KEY: &str = "rustycut.undo.";
/// Browsers store about five million characters for a website.
const MOST_UNDO: usize = 300_000;

/// The server closes a connection with this code if trying again is pointless.
const NOT_ALLOWED: u16 = 4403;

/// Error of work whose project is not open any more.
const CLOSED: &str = "the project was closed";

#[derive(Clone, PartialEq)]
pub enum Source {
    Local(String),
    Cloud { id: String, account: Account },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    Opening,
    Live,
    /// Edits are kept and sent when the server can be reached again.
    Reconnecting,
    Failed(String),
}

/// Where to load an asset from.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaLinks {
    pub thumbnail: Option<String>,
    pub playable: String,
    /// Peaks of the sound, see `media::waveform` in the library.
    pub waveform: Option<String>,
    pub ready: bool,
}

enum Send {
    Edit(Box<Outgoing>),
    Presence(Presence),
}

/// What happens with something that is chosen in the picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Picking {
    /// The selected clip follows it.
    Follow,
    /// It is hidden in the selected clip.
    Hide,
}

#[derive(Clone, Copy)]
pub struct Session {
    pub source: StoredValue<Source>,
    replica: RwSignal<Option<Replica>>,
    /// An edit that is still being dragged. It is shown but not stored.
    draft: RwSignal<Option<Command>>,
    /// The project including the draft.
    pub project: Memo<Arc<Project>>,
    pub sequence_id: RwSignal<String>,
    pub sequence: Memo<Arc<Sequence>>,
    /// The main selected clip. Its settings are shown.
    pub selected: RwSignal<String>,
    /// All selected clips if there are several. Outdated once another clip is the main one.
    pub group: RwSignal<Vec<String>>,
    /// Every selected clip.
    pub selection: Memo<Vec<String>>,
    pub clip: Memo<Option<Clip>>,
    /// Copied clips. They can also be pasted into another sequence.
    pub clipboard: RwSignal<Vec<Placed>>,
    pub playhead: RwSignal<Ms>,
    pub playing: RwSignal<bool>,
    pub connection: RwSignal<Connection>,
    pub can_edit: RwSignal<bool>,
    pub members: RwSignal<Vec<Member>>,
    pub pointer: RwSignal<Option<(f64, f64)>>,
    pub media: RwSignal<HashMap<String, MediaLinks>>,
    pub waveforms: RwSignal<HashMap<String, Arc<Vec<u8>>>>,
    /// For what something in the picture is being chosen.
    pub picking: RwSignal<Option<Picking>>,
    /// The hidden area that is pointed at in the list.
    pub pointed_area: RwSignal<Option<String>>,
    /// The clip tool that is running. There is only one at a time.
    pub tool: Work,
    pub installed: RwSignal<Installed>,
    sender: StoredValue<Option<UnboundedSender<Send>>>,
    undo_key: StoredValue<String>,
    /// Whether there are steps for undo that are not stored yet.
    undo_changed: StoredValue<bool>,
    pub toasts: Toasts,
}

impl Session {
    pub fn open(source: Source) -> Session {
        let replica = RwSignal::new(None::<Replica>);
        let draft = RwSignal::new(None::<Command>);
        let project = Memo::new(move |_| {
            let mut project = replica.with(|r| match r {
                Some(r) => r.project().clone(),
                None => Project::new("", ProjectKind::Vertical),
            });
            if let Some(command) = draft.get() {
                let _ = project.apply(&command);
            }
            Arc::new(project)
        });
        let sequence_id = RwSignal::new(String::new());
        let sequence = Memo::new(move |_| {
            let project = project.get();
            let found = sequence_id.with(|id| project.sequence(id).cloned());
            Arc::new(found.unwrap_or_else(|| project.sequences[0].clone()))
        });
        let selected = RwSignal::new(String::new());
        let clip = Memo::new(move |_| {
            let sequence = sequence.get();
            selected.with(|id| {
                let mut clips = sequence.tracks.iter().flat_map(|t| &t.clips);
                clips.find(|c| c.id == *id).cloned()
            })
        });
        let group = RwSignal::new(Vec::<String>::new());
        let selection = Memo::new(move |_| {
            let sequence = sequence.get();
            let main = selected.get();
            let mut ids = group.get();
            if !ids.contains(&main) {
                ids = vec![main];
            }
            ids.retain(|id| {
                let mut clips = sequence.tracks.iter().flat_map(|t| &t.clips);
                clips.any(|c| c.id == *id)
            });
            ids
        });
        let (sender, receiver) = unbounded();
        let undo_key = match &source {
            Source::Local(path) => format!("{UNDO_KEY}{path}"),
            Source::Cloud { id, account } => format!("{UNDO_KEY}{}.{id}", account.user.id),
        };
        let session = Session {
            source: StoredValue::new(source.clone()),
            replica,
            draft,
            project,
            sequence_id,
            sequence,
            selected,
            group,
            selection,
            clip,
            clipboard: RwSignal::new(Vec::new()),
            playhead: RwSignal::new(0),
            playing: RwSignal::new(false),
            connection: RwSignal::new(Connection::Opening),
            can_edit: RwSignal::new(true),
            members: RwSignal::new(Vec::new()),
            pointer: RwSignal::new(None),
            media: RwSignal::new(HashMap::new()),
            waveforms: RwSignal::new(HashMap::new()),
            picking: RwSignal::new(None),
            pointed_area: RwSignal::new(None),
            tool: Work::new(),
            installed: RwSignal::new(Installed::default()),
            sender: StoredValue::new(Some(sender)),
            undo_key: StoredValue::new(undo_key),
            undo_changed: StoredValue::new(false),
            toasts: expect_context(),
        };
        on_cleanup(move || {
            session.store_undo();
            // Without a sender the loops below end.
            session.sender.set_value(None);
        });
        session.keep_undo();
        match source {
            Source::Local(path) => spawn_local(session.run_local(path, receiver)),
            Source::Cloud { id, account } => {
                let unsent = session.keep_unsent(&id, &account);
                spawn_local(session.run_cloud(id, account, receiver, unsent));
                spawn_local(session.report_presence());
            }
        }
        spawn_local(session.keep_media_ready());
        let app = expect_context::<App>();
        Effect::new(move |_| {
            // A new model can have been made ready.
            let _ = (
                app.language_model.is_running(),
                app.speech_model.is_running(),
            );
            session.refresh_installed();
        });
        session
    }

    /// False once the editor was closed. Signals must not be used after that.
    fn is_open(self) -> bool {
        self.sender.try_with_value(Option::is_some) == Some(true)
    }

    fn send(self, message: Send) {
        self.sender.with_value(|s| {
            if let Some(sender) = s {
                let _ = sender.unbounded_send(message);
            }
        });
    }

    pub fn account(self) -> Option<(String, Account)> {
        self.source.with_value(|s| match s {
            Source::Cloud { id, account } => Some((id.clone(), account.clone())),
            Source::Local(_) => None,
        })
    }

    /// Uses the project without what is being dragged at the moment.
    pub fn stored_project<T>(self, use_it: impl FnOnce(&Project) -> T) -> Option<T> {
        self.replica
            .with_untracked(|r| r.as_ref().map(|r| use_it(r.project())))
    }

    /// Shows an edit without storing it, for example while dragging.
    pub fn preview(self, command: Command) {
        if self.can_edit.get_untracked() {
            let command = self.stored_project(|p| in_step(p, command));
            self.draft.set(command);
        }
    }

    pub fn cancel_preview(self) {
        self.draft.set(None);
    }

    /// Makes an edit. It appears at once and is sent to everybody else.
    pub fn apply(self, command: Command) -> bool {
        self.change(|replica| replica.submit(command).map(Some))
    }

    pub fn undo(self) {
        self.change(Replica::undo);
    }

    pub fn redo(self) {
        self.change(Replica::redo);
    }

    pub fn can_undo(self) -> bool {
        self.replica
            .with(|r| r.as_ref().is_some_and(Replica::can_undo))
    }

    pub fn can_redo(self) -> bool {
        self.replica
            .with(|r| r.as_ref().is_some_and(Replica::can_redo))
    }

    fn change(
        self,
        edit: impl FnOnce(&mut Replica) -> Result<Option<Outgoing>, rustycut::EditError>,
    ) -> bool {
        self.draft.set(None);
        if !self.can_edit.get_untracked() {
            self.toasts.error("You can only view this project");
            return false;
        }
        let result = self
            .replica
            .try_update(|r| r.as_mut().map(edit))
            .flatten()
            .unwrap_or(Ok(None));
        match result {
            Ok(Some(out)) => {
                self.send(Send::Edit(Box::new(out)));
                true
            }
            Ok(None) => false,
            Err(e) => {
                self.toasts.error(e.to_string());
                false
            }
        }
    }

    fn load(self, project: Project, revision: u64) {
        self.replica.update(|r| match r {
            Some(replica) => replica.reset(project, revision),
            None => {
                let mut replica = Replica::new(project, revision);
                if let Some(steps) = self.stored_undo() {
                    replica.adopt_steps(steps);
                }
                *r = Some(replica);
            }
        });
        self.connection.set(Connection::Live);
    }

    fn rejected(self, request_id: &str, error: &str) {
        self.replica.update(|r| {
            if let Some(r) = r {
                r.on_rejected(request_id);
            }
        });
        self.toasts.error(error);
    }

    /// Undo also works after the project was closed and opened again.
    fn keep_undo(self) {
        let mut known = None;
        Effect::new(move |_| {
            let steps = self.replica.with(|r| {
                r.as_ref().map(|r| {
                    let ends = r.steps().map(|s| (s.len(), s.last().cloned()));
                    ends.map(|(count, last)| (count, last.map(|s| s.request_id)))
                })
            });
            if known.is_some() && known != steps {
                self.undo_changed.set_value(true);
            }
            known = steps;
        });
        let leaving = window_event_listener(leptos::ev::pagehide, move |_| self.store_undo());
        on_cleanup(move || leaving.remove());
        spawn_local(async move {
            loop {
                TimeoutFuture::new(3000).await;
                if !self.is_open() {
                    return;
                }
                self.store_undo();
            }
        });
    }

    fn stored_undo(self) -> Option<[Vec<Outgoing>; 2]> {
        let text = local_storage()?
            .get_item(&self.undo_key.get_value())
            .ok()??;
        serde_json::from_str(&text).ok()
    }

    fn store_undo(self) {
        if self.undo_changed.try_get_value() != Some(true) {
            return;
        }
        self.undo_changed.set_value(false);
        let mut room = MOST_UNDO;
        let steps = self.replica.with_untracked(|r| {
            let steps = r.as_ref().map(Replica::steps).unwrap_or_default();
            steps.map(|steps| {
                // The latest are the most useful ones.
                let mut kept: Vec<String> = Vec::new();
                for text in steps.iter().rev().map(|s| json!(s).to_string()) {
                    let Some(left) = room.checked_sub(text.len()) else {
                        break;
                    };
                    room = left;
                    kept.push(text);
                }
                kept.reverse();
                format!("[{}]", kept.join(","))
            })
        });
        let text = format!("[{}]", steps.join(","));
        let key = self.undo_key.get_value();
        let Some(storage) = local_storage() else {
            return;
        };
        if storage.set_item(&key, &text).is_err() {
            // It is full. The steps of other projects matter less.
            let count = storage.length().unwrap_or(0);
            let keys = (0..count).filter_map(|i| storage.key(i).ok().flatten());
            for other in keys.filter(|k| k.starts_with(UNDO_KEY)).collect::<Vec<_>>() {
                let _ = storage.remove_item(&other);
            }
            let _ = storage.set_item(&key, &text);
        }
    }

    async fn run_local(self, path: String, mut edits: UnboundedReceiver<Send>) {
        let mut revision = 0;
        let mut problem = None;
        match desktop::open_project(&path).await {
            Ok(project) if self.is_open() => self.load(project, revision),
            Ok(_) => return,
            Err(e) => {
                if self.is_open() {
                    self.connection.set(Connection::Failed(e));
                }
                return;
            }
        }
        loop {
            let next = select(edits.next(), TimeoutFuture::new(1500)).await;
            match next {
                Either::Left((None, _)) => return,
                Either::Left((Some(Send::Presence(_)), _)) => {}
                Either::Left((Some(Send::Edit(out)), _)) => {
                    let result = desktop::apply(&path, &out.command).await;
                    if !self.is_open() {
                        // Save the rest of the edits. Nobody is looking any more.
                        continue;
                    }
                    match result {
                        Ok(()) => {
                            revision += 1;
                            self.replica.update(|r| {
                                if let Some(r) = r {
                                    let id = Some(out.request_id.as_str());
                                    let _ = r.on_applied(revision, id, &out.command);
                                }
                            });
                        }
                        Err(e) => self.rejected(&out.request_id, &e),
                    }
                }
                Either::Right(_) => {
                    let changed = desktop::changes().await;
                    if !self.is_open() {
                        continue;
                    }
                    match changed {
                        Ok(Some(project)) => {
                            revision += 1;
                            self.load(project, revision);
                        }
                        // For example because the folder was moved. Once is enough.
                        Err(e) if problem.as_ref() != Some(&e) => {
                            self.toasts.error(e.clone());
                            problem = Some(e);
                        }
                        Ok(None) => problem = None,
                        Err(_) => {}
                    }
                }
            }
        }
    }

    async fn run_cloud(
        self,
        id: String,
        account: Account,
        mut edits: UnboundedReceiver<Send>,
        mut unsent: Option<Vec<Outgoing>>,
    ) {
        let mut delay = 500;
        loop {
            let was_live = self.connect(&id, &account, &mut edits, &mut unsent).await;
            if !self.is_open() || matches!(self.connection.get_untracked(), Connection::Failed(_)) {
                return;
            }
            delay = if was_live {
                500
            } else {
                (delay * 2).min(10_000)
            };
            self.connection.set(Connection::Reconnecting);
            self.members.set(Vec::new());
            TimeoutFuture::new(delay).await;
            if !self.is_open() {
                return;
            }
        }
    }

    /// Stores edits in the browser until the server has them, so they survive a closed window.
    /// Returns the ones that are left from last time.
    fn keep_unsent(self, id: &str, account: &Account) -> Option<Vec<Outgoing>> {
        let key = format!("rustycut.unsent.{}.{id}", account.user.id);
        let read = local_storage()?.get_item(&key).ok().flatten();
        let left: Option<Vec<Outgoing>> = read.and_then(|text| serde_json::from_str(&text).ok());
        Effect::new(move |_| {
            self.replica.with(|r| {
                // Before the project is loaded, the old edits have to stay where they are.
                let (Some(r), Some(storage)) = (r, local_storage()) else {
                    return;
                };
                let pending: Vec<&Outgoing> = r.pending().collect();
                let _ = if pending.is_empty() {
                    storage.remove_item(&key)
                } else {
                    storage.set_item(&key, &json!(pending).to_string())
                };
            });
        });
        left
    }

    /// Stays connected until something fails. Returns whether the connection worked at all.
    async fn connect(
        self,
        id: &str,
        account: &Account,
        edits: &mut UnboundedReceiver<Send>,
        unsent: &mut Option<Vec<Outgoing>>,
    ) -> bool {
        let Ok(socket) = WebSocket::open(&account.socket_url(id)) else {
            return false;
        };
        let (mut write, mut read) = socket.split();
        let text = |m: &ClientMessage| Message::Text(json!(m).to_string());
        let auth = ClientMessage::Auth {
            token: account.token.clone(),
        };
        if write.send(text(&auth)).await.is_err() {
            return false;
        }
        let mut live = false;
        loop {
            let message = match select(read.next(), edits.next()).await {
                Either::Left((Some(Ok(Message::Text(message))), _)) => message,
                Either::Left((Some(Err(WebSocketError::ConnectionClose(e))), _))
                    if e.code == NOT_ALLOWED =>
                {
                    if self.is_open() {
                        let text = "You no longer have access to this project.";
                        self.connection.set(Connection::Failed(text.into()));
                    }
                    return live;
                }
                Either::Left((Some(Ok(Message::Bytes(_))), _)) => continue,
                Either::Left(_) => return live,
                Either::Right((None, _)) => return live,
                // Edits made while offline are still pending and are sent after the welcome.
                Either::Right((Some(_), _)) if !live => continue,
                Either::Right((Some(out), _)) => {
                    let message = match out {
                        Send::Edit(out) => ClientMessage::Apply {
                            request_id: out.request_id,
                            command: Box::new(out.command),
                        },
                        Send::Presence(presence) => ClientMessage::Presence { presence },
                    };
                    if write.send(text(&message)).await.is_err() {
                        return live;
                    }
                    continue;
                }
            };
            if !self.is_open() {
                // Send the remaining edits; the queue ends after them.
                continue;
            }
            let Ok(message) = serde_json::from_str::<ServerMessage>(&message) else {
                self.toasts
                    .error("The server sent something unexpected. Is it up to date?");
                continue;
            };
            let mut answers = Vec::new();
            match message {
                ServerMessage::Welcome {
                    revision,
                    project,
                    can_edit,
                    members,
                    ..
                } => {
                    self.load(project, revision);
                    if let Some(edits) = unsent.take() {
                        self.replica.update(|r| {
                            if let Some(r) = r {
                                r.adopt(edits);
                            }
                        });
                    }
                    self.can_edit.set(can_edit);
                    self.members.set(members);
                    live = true;
                    self.replica.with_untracked(|r| {
                        for p in r.iter().flat_map(Replica::pending) {
                            answers.push(ClientMessage::Apply {
                                request_id: p.request_id.clone(),
                                command: Box::new(p.command.clone()),
                            });
                        }
                    });
                }
                ServerMessage::Applied {
                    revision,
                    request_id,
                    command,
                    ..
                } => {
                    let missed = self
                        .replica
                        .try_update(|r| {
                            r.as_mut().is_some_and(|r| {
                                r.on_applied(revision, request_id.as_deref(), &command)
                                    .is_err()
                            })
                        })
                        .unwrap_or(false);
                    if missed {
                        answers.push(ClientMessage::Resync);
                    }
                }
                ServerMessage::Duplicate { request_id } => self.replica.update(|r| {
                    if let Some(r) = r {
                        r.on_duplicate(&request_id);
                    }
                }),
                ServerMessage::Rejected { request_id, error } => self.rejected(&request_id, &error),
                ServerMessage::Joined { member } => {
                    self.toasts.info(format!("{} joined", member.name));
                    self.members.update(|m| m.push(member));
                }
                ServerMessage::Left { member_id } => {
                    self.members.update(|m| m.retain(|x| x.id != member_id));
                }
                ServerMessage::Positions { members } => self.members.update(|all| {
                    for member in all {
                        if let Some(presence) = members.get(&member.id) {
                            member.presence = presence.clone();
                        }
                    }
                }),
                ServerMessage::Unknown => {}
            }
            for answer in &answers {
                if write.send(text(answer)).await.is_err() {
                    return live;
                }
            }
        }
    }

    async fn report_presence(self) {
        let mut last = Presence::default();
        loop {
            TimeoutFuture::new(100).await;
            if !self.is_open() {
                return;
            }
            let now = Presence {
                sequence_id: self.sequence.get_untracked().id.clone(),
                playhead_ms: self.playhead.get_untracked(),
                clip_id: self.selected.get_untracked(),
                pointer: self.pointer.get_untracked(),
            };
            if now != last && self.connection.get_untracked() == Connection::Live {
                self.send(Send::Presence(now.clone()));
                last = now;
            }
        }
    }

    /// Looks up where media can be loaded from, until the preview copies are finished.
    async fn keep_media_ready(self) {
        // Links from the server expire after twelve hours.
        const RENEW_AFTER: u32 = 6 * 60 * 60 / 2;
        let mut age = RENEW_AFTER;
        loop {
            if !self.is_open() {
                return;
            }
            if self.connection.get_untracked() == Connection::Opening {
                TimeoutFuture::new(100).await;
                continue;
            }
            let project = self.project.get_untracked();
            let known = self.media.get_untracked();
            let unfinished: Vec<Asset> = project
                .assets
                .iter()
                .filter(|a| !a.missing && !known.get(&a.id).is_some_and(|m| m.ready))
                .cloned()
                .collect();
            if let Some((id, account)) = self.account() {
                if !unfinished.is_empty() || age >= RENEW_AFTER {
                    let access = account
                        .get::<ProjectAccess>(&format!("/projects/{id}"))
                        .await;
                    if !self.is_open() {
                        return;
                    }
                    if let Ok(access) = access {
                        let renew = age >= RENEW_AFTER;
                        self.store_links(&id, &account, &project, &access, renew);
                        age = 0;
                    }
                }
            } else {
                for asset in unfinished {
                    let Ok(m) = desktop::media(&asset.id).await else {
                        continue;
                    };
                    if !self.is_open() {
                        return;
                    }
                    let links = MediaLinks {
                        thumbnail: m.thumbnail.map(|p| desktop::file_url(&p)),
                        waveform: m.waveform.map(|p| desktop::file_url(&p)),
                        playable: desktop::file_url(&m.playable),
                        ready: m.ready,
                    };
                    if self
                        .media
                        .with_untracked(|all| all.get(&asset.id) != Some(&links))
                    {
                        self.media.update(|all| {
                            all.insert(asset.id.clone(), links);
                        });
                    }
                }
            }
            self.load_waveforms().await;
            if !self.is_open() {
                return;
            }
            TimeoutFuture::new(2000).await;
            age += 1;
        }
    }

    async fn load_waveforms(self) {
        let wanted: Vec<(String, String)> = self.media.with_untracked(|media| {
            self.waveforms.with_untracked(|known| {
                let missing = media.iter().filter(|(id, _)| !known.contains_key(*id));
                missing
                    .filter_map(|(id, m)| Some((id.clone(), m.waveform.clone()?)))
                    .collect()
            })
        });
        for (id, link) in wanted {
            let peaks = match gloo_net::http::Request::get(&link).send().await {
                Ok(answer) if answer.ok() => answer.binary().await.unwrap_or_default(),
                // Files from before there were waveforms have none. Do not ask again.
                Ok(_) => Vec::new(),
                Err(_) => continue,
            };
            if !self.is_open() {
                return;
            }
            self.waveforms.update(|all| {
                all.insert(id, Arc::new(peaks));
            });
        }
    }

    fn store_links(
        self,
        id: &str,
        account: &Account,
        project: &Project,
        access: &ProjectAccess,
        renew: bool,
    ) {
        let mut all = self.media.get_untracked();
        for status in &access.media {
            let ready = status.status != "preparing";
            if !renew && all.get(&status.asset_id).is_some_and(|m| m.ready == ready) {
                continue;
            }
            // An upload can finish before its edit arrives. The next round picks it up.
            let Some(asset) = project.asset(&status.asset_id) else {
                continue;
            };
            let kind = asset.kind;
            let link = |variant: &str| {
                let path = format!("/projects/{id}/media/{}/{variant}", status.asset_id);
                format!("{}?{}", account.url(&path), access.media_query)
            };
            let done = status.status == "ready";
            all.insert(
                status.asset_id.clone(),
                MediaLinks {
                    thumbnail: (done && kind.is_visible()).then(|| link("thumbnail")),
                    waveform: (done && asset.has_audio).then(|| link("waveform")),
                    playable: link(if done && kind.is_converted() {
                        "proxy"
                    } else {
                        "original"
                    }),
                    ready,
                },
            );
        }
        if self.media.with_untracked(|old| *old != all) {
            self.media.set(all);
        }
    }

    pub fn refresh_installed(self) {
        spawn_local(async move {
            let result = match self.account() {
                Some((_, account)) => account.installed().await,
                None => desktop::installed().await,
            };
            if let (Ok(installed), true) = (result, self.is_open()) {
                self.installed.set(installed);
            }
        });
    }

    /// Runs the assistant, a clip tool, a smart edit or reels. New sequences are part of the project when this
    /// returns. The edits of the assistant and of clip tools still have to be applied.
    pub async fn run_job(self, kind: &str, options: Value, work: Work) -> Result<Value, String> {
        let result = match self.account() {
            Some((id, account)) => {
                let job = self.run_on_server(&id, &account, kind, options, work).await;
                job.map(|j| j.result.unwrap_or_default())
            }
            None => {
                self.watch(kind, work, desktop::run::<Value>(kind, &options))
                    .await
            }
        };
        work.end();
        if !self.is_open() {
            return Err(CLOSED.into());
        }
        let result = result?;
        if self.account().is_some() || matches!(kind, "assistant" | "clip_tool") {
            return Ok(result);
        }
        let command: Command =
            serde_json::from_value(result["command"].clone()).map_err(|e| e.to_string())?;
        let ids = added_sequences(&command);
        if self.apply(command) {
            Ok(json!({ "sequence_ids": ids }))
        } else {
            Err("the project changed in the meantime; try again".into())
        }
    }

    /// Waits for something that the desktop app does, which only tells about it when it is asked.
    pub async fn watch<T>(
        self,
        kind: &str,
        work: Work,
        task: impl Future<Output = Result<T, String>>,
    ) -> Result<T, String> {
        // The results of these get lost without the project. The others still make a file or a copy.
        let is_edit = !matches!(kind, "export" | "publish");
        desktop::watch(kind, work, || !is_edit || self.is_open(), task).await
    }

    pub async fn run_on_server(
        self,
        id: &str,
        account: &Account,
        kind: &str,
        options: Value,
        work: Work,
    ) -> Result<Job, String> {
        let jobs = format!("/projects/{id}/jobs");
        let body = json!({"kind": kind, "options": options});
        let mut job: Job = account.post(&jobs, body).await?;
        let path = format!("{jobs}/{}", job.id);
        let mut stopped = false;
        let mut failures = 0;
        loop {
            match job.status.as_str() {
                "done" => return Ok(job),
                "queued" => work.report(Some("Waiting for other work on the server".into()), 0),
                "running" => work.report(job.step.take(), job.progress),
                "cancelled" => return Err(CANCELLED.into()),
                _ => return Err(job.error.unwrap_or_else(|| "this did not work".into())),
            }
            TimeoutFuture::new(600).await;
            if !self.is_open() {
                return Err(CLOSED.into());
            }
            if work.is_stopping() && !stopped {
                stopped = account.delete(&path).await.is_ok();
            }
            match account.get(&path).await {
                Ok(next) => {
                    job = next;
                    failures = 0;
                }
                Err(e) if failures > 10 => return Err(e),
                Err(_) => failures += 1,
            }
        }
    }

    /// Tells why something that was running has no result.
    pub fn explain_failure(self, name: &str, error: &str) {
        match error {
            CLOSED => {}
            CANCELLED => self.toasts.info(format!("{name}: stopped")),
            _ => self.toasts.error(format!("{name}: {error}")),
        }
    }

    pub fn select_sequence(self, id: &str) {
        self.playing.set(false);
        self.playhead.set(0);
        self.select("");
        self.sequence_id.set(id.to_string());
    }

    pub fn seek(self, ms: Ms) {
        let end = self.sequence.with_untracked(|s| s.duration_ms());
        self.playhead.set(ms.clamp(0, end));
    }

    /// Adds a clip near the playhead, on the first track where it fits without moving anything.
    /// If there is none, a new track is added on top.
    pub fn add_clip(self, mut clip: Clip, audio: bool, overlay: bool) {
        use rustycut::TrackKind::{Audio, Visual};
        let sequence = self.sequence.get_untracked();
        let kind = if audio { Audio } else { Visual };
        let at = self.playhead.get_untracked();
        let fits = |t: &&Track| t.accepts(kind) && t.free_start(at, clip.duration_ms, None) == at;
        let mut candidates = sequence.tracks.iter().filter(fits);
        let track = if overlay {
            // Overlays belong above whatever is already there.
            let covered = sequence.tracks.iter().rposition(|t| {
                t.accepts(kind)
                    && t.clips
                        .iter()
                        .any(|c| c.start_ms < at + clip.duration_ms && c.end_ms() > at)
            });
            let above = covered.map_or(1, |i| i + 1);
            sequence.tracks.iter().skip(above).find(fits)
        } else {
            candidates.next()
        };
        clip.start_ms = at;
        let clip_id = clip.id.clone();
        let command = match track {
            Some(track) => Command::AddClip {
                track_id: track.id.clone(),
                clip,
            },
            None if !audio && !overlay => {
                let Some(track) = sequence.tracks.iter().find(|t| t.accepts(kind)) else {
                    self.toasts.error("All video tracks are locked");
                    return;
                };
                clip.start_ms = track.free_start(at, clip.duration_ms, None);
                Command::AddClip {
                    track_id: track.id.clone(),
                    clip,
                }
            }
            None => {
                let count = sequence
                    .tracks
                    .iter()
                    .filter(|t| t.is_counted(kind))
                    .count();
                let name = if audio { "Audio" } else { "Overlay" };
                let mut track = Track::new(format!("{name} {}", count + 1), kind);
                track.clips.push(clip);
                Command::AddTrack {
                    sequence_id: sequence.id.clone(),
                    track,
                    index: None,
                }
            }
        };
        if self.apply(command) {
            self.select(&clip_id);
        }
    }
}

fn local_storage() -> Option<web_sys::Storage> {
    window().local_storage().ok().flatten()
}

pub fn added_sequences(command: &Command) -> Vec<String> {
    match command {
        Command::Batch { commands, .. } => commands.iter().flat_map(added_sequences).collect(),
        Command::AddSequence { sequence, .. } => vec![sequence.id.clone()],
        _ => Vec::new(),
    }
}
