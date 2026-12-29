//! Client side of an editing session, for both solo and shared projects.
//!
//! The server decides the order of edits. A client shows its own edits immediately by replaying
//! the ones that are not confirmed yet on top of the last confirmed state.

use crate::command::{Command, EditError};
use crate::facecam_sync::in_step;
use crate::model::{Ms, Project};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// Messages from a client to the project actor on the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Must be the first message.
    Auth {
        token: String,
    },
    Apply {
        request_id: String,
        command: Box<Command>,
    },
    Presence {
        presence: Presence,
    },
    /// Ask for the full project again.
    Resync,
}

/// Messages from the project actor to a client.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        revision: u64,
        project: Project,
        member_id: String,
        can_edit: bool,
        members: Vec<Member>,
    },
    Applied {
        revision: u64,
        #[serde(default)]
        request_id: Option<String>,
        command: Box<Command>,
        /// Name of the person or feature that made the edit.
        author: String,
    },
    /// The edit was already applied before a reconnect.
    Duplicate {
        request_id: String,
    },
    Rejected {
        request_id: String,
        error: String,
    },
    Joined {
        member: Member,
    },
    Left {
        member_id: String,
    },
    /// New positions of everybody who moved since the last message of this kind.
    Positions {
        members: HashMap<String, Presence>,
    },
    /// From a newer server. Clients ignore it.
    #[serde(other)]
    Unknown,
}

/// One connection. The same person has one member per open window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub presence: Presence,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Presence {
    pub sequence_id: String,
    pub playhead_ms: Ms,
    pub clip_id: String,
    /// Pointer position on the canvas as a fraction, if it is over the canvas.
    pub pointer: Option<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outgoing {
    pub request_id: String,
    pub command: Command,
}

/// The local copy missed an edit and must be replaced with a fresh one.
#[derive(Debug, PartialEq)]
pub struct Desync;

#[derive(Clone, Debug)]
pub struct Replica {
    confirmed: Project,
    view: Project,
    revision: u64,
    pending: VecDeque<Outgoing>,
    undo: Vec<Outgoing>,
    redo: Vec<Outgoing>,
}

impl Replica {
    pub fn new(project: Project, revision: u64) -> Self {
        Replica {
            view: project.clone(),
            confirmed: project,
            revision,
            pending: VecDeque::new(),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// The project as it should be shown, including unconfirmed edits.
    pub fn project(&self) -> &Project {
        &self.view
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// What undo and redo would do, the next step last. Each one has the id of the edit that it
    /// takes back.
    pub fn steps(&self) -> [&[Outgoing]; 2] {
        [&self.undo, &self.redo]
    }

    /// Continues with the steps of an earlier session.
    pub fn adopt_steps(&mut self, [undo, redo]: [Vec<Outgoing>; 2]) {
        self.undo = undo;
        self.redo = redo;
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Edits to send again after a reconnect. The server ignores the ones it already has.
    pub fn pending(&self) -> impl Iterator<Item = &Outgoing> {
        self.pending.iter()
    }

    /// Takes over edits that an earlier session could not send any more.
    pub fn adopt(&mut self, edits: Vec<Outgoing>) {
        self.pending.extend(edits);
        self.rebuild_view();
    }

    pub fn submit(&mut self, command: Command) -> Result<Outgoing, EditError> {
        let (out, inverse) = self.stage(in_step(&self.view, command))?;
        self.undo.push(inverse);
        self.redo.clear();
        Ok(out)
    }

    /// Undoes the latest edit made by this client. Edits by others are left alone. If somebody
    /// else's change makes the undo impossible, that step is dropped and the reason returned.
    pub fn undo(&mut self) -> Result<Option<Outgoing>, EditError> {
        let Some(step) = self.undo.pop() else {
            return Ok(None);
        };
        let (out, inverse) = self.stage(step.command)?;
        self.redo.push(inverse);
        Ok(Some(out))
    }

    pub fn redo(&mut self) -> Result<Option<Outgoing>, EditError> {
        let Some(step) = self.redo.pop() else {
            return Ok(None);
        };
        let (out, inverse) = self.stage(step.command)?;
        self.undo.push(inverse);
        Ok(Some(out))
    }

    /// Returns the edit and the step that takes it back.
    fn stage(&mut self, mut command: Command) -> Result<(Outgoing, Outgoing), EditError> {
        command.assign_ids();
        let inverse = self.view.apply(&command)?;
        let out = Outgoing {
            request_id: uuid::Uuid::new_v4().to_string(),
            command,
        };
        let inverse = Outgoing {
            request_id: out.request_id.clone(),
            command: inverse,
        };
        self.pending.push_back(out.clone());
        Ok((out, inverse))
    }

    /// Records an edit in the order decided by the server.
    pub fn on_applied(
        &mut self,
        revision: u64,
        request_id: Option<&str>,
        command: &Command,
    ) -> Result<(), Desync> {
        if revision <= self.revision {
            return Ok(());
        }
        if revision != self.revision + 1 || self.confirmed.apply(command).is_err() {
            return Err(Desync);
        }
        self.revision = revision;
        let own_next = request_id.is_some()
            && self.pending.front().map(|p| p.request_id.as_str()) == request_id;
        self.forget_pending(request_id);
        // Confirming our own oldest edit does not change what is on screen.
        if !own_next {
            self.rebuild_view();
        }
        Ok(())
    }

    pub fn on_rejected(&mut self, request_id: &str) {
        self.forget_pending(Some(request_id));
        self.undo.retain(|step| step.request_id != request_id);
        self.redo.retain(|step| step.request_id != request_id);
        self.rebuild_view();
    }

    pub fn on_duplicate(&mut self, request_id: &str) {
        self.forget_pending(Some(request_id));
        self.rebuild_view();
    }

    /// Replaces the confirmed state after a (re)connect and keeps unsent edits.
    pub fn reset(&mut self, project: Project, revision: u64) {
        self.confirmed = project;
        self.revision = revision;
        self.rebuild_view();
    }

    fn forget_pending(&mut self, request_id: Option<&str>) {
        if let Some(id) = request_id {
            self.pending.retain(|p| p.request_id != id);
        }
    }

    fn rebuild_view(&mut self) {
        self.view = self.confirmed.clone();
        for p in &self.pending {
            // An edit that no longer fits will be rejected by the server as well.
            let _ = self.view.apply(&p.command);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    /// Orders edits the way the server does.
    struct Server {
        project: Project,
        revision: u64,
    }

    impl Server {
        fn receive(&mut self, out: &Outgoing) -> Result<u64, EditError> {
            self.project.apply(&out.command)?;
            self.revision += 1;
            Ok(self.revision)
        }
    }

    fn setup() -> (Server, Replica, Replica) {
        let mut p = Project::new("p", ProjectKind::Vertical);
        let mut clip = Clip::new(0, 1000, ClipContent::Text(TextProps::default()));
        clip.id = "t".into();
        p.sequences[0].tracks[0].clips.push(clip);
        (
            Server {
                project: p.clone(),
                revision: 0,
            },
            Replica::new(p.clone(), 0),
            Replica::new(p, 0),
        )
    }

    fn set_x(x: f64) -> Command {
        Command::SetTransform {
            clip_id: "t".into(),
            patch: TransformPatch {
                x: Some(x),
                ..Default::default()
            },
        }
    }

    fn set_rotation(r: f64) -> Command {
        Command::SetTransform {
            clip_id: "t".into(),
            patch: TransformPatch {
                rotation: Some(r),
                ..Default::default()
            },
        }
    }

    fn deliver(rev: u64, out: &Outgoing, to: &mut [&mut Replica]) {
        for r in to {
            r.on_applied(rev, Some(&out.request_id), &out.command)
                .unwrap();
        }
    }

    #[test]
    fn concurrent_edits_converge_and_undo_is_personal() {
        let (mut server, mut a, mut b) = setup();
        let from_a = a.submit(set_x(0.1)).unwrap();
        let from_b = b.submit(set_x(0.2)).unwrap();
        let b_rotates = b.submit(set_rotation(30.0)).unwrap();
        for out in [&from_a, &from_b, &b_rotates] {
            let rev = server.receive(out).unwrap();
            deliver(rev, out, &mut [&mut a, &mut b]);
        }
        assert_eq!(a.project(), b.project());
        assert_eq!(a.project(), &server.project);
        assert_eq!(a.project().find_clip("t").unwrap().2.transform.x, 0.2);

        let undo = a.undo().unwrap().unwrap();
        let rev = server.receive(&undo).unwrap();
        deliver(rev, &undo, &mut [&mut a, &mut b]);
        let t = b.project().find_clip("t").unwrap().2.transform.clone();
        assert_eq!((t.x, t.rotation), (0.0, 30.0));
        assert!(b.can_undo());
    }

    #[test]
    fn a_rejected_edit_disappears_from_view_and_history() {
        let (mut server, mut a, mut b) = setup();
        let remove = b
            .submit(Command::RemoveClip {
                clip_id: "t".into(),
                ripple: false,
            })
            .unwrap();
        let late = a.submit(set_x(0.4)).unwrap();
        let rev = server.receive(&remove).unwrap();
        deliver(rev, &remove, &mut [&mut a, &mut b]);
        assert!(server.receive(&late).is_err());
        a.on_rejected(&late.request_id);
        assert_eq!(a.project(), &server.project);
        assert!(!a.can_undo() && !a.has_pending());
    }

    #[test]
    fn a_missed_revision_is_detected_and_unsent_edits_survive_the_reset() {
        let (mut server, mut a, mut b) = setup();
        let first = b.submit(set_x(0.1)).unwrap();
        server.receive(&first).unwrap();
        let second = b.submit(set_x(0.2)).unwrap();
        let rev = server.receive(&second).unwrap();
        a.submit(set_rotation(10.0)).unwrap();
        assert_eq!(a.on_applied(rev, None, &second.command), Err(Desync));
        a.reset(server.project.clone(), server.revision);
        let t = &a.project().find_clip("t").unwrap().2.transform;
        assert_eq!((t.x, t.rotation), (0.2, 10.0));
        assert_eq!(a.pending().count(), 1);

        // The window is closed before the edit was sent, and the project opened again.
        let unsent: Vec<Outgoing> = a.pending().cloned().collect();
        let mut again = Replica::new(server.project.clone(), server.revision);
        again.adopt(unsent.clone());
        assert_eq!(again.project(), a.project());
        let rev = server.receive(&unsent[0]).unwrap();
        deliver(rev, &unsent[0], &mut [&mut again]);
        assert_eq!(again.project(), &server.project);
        assert!(!again.has_pending());

        again.adopt_steps(a.steps().map(<[Outgoing]>::to_vec));
        again.undo().unwrap().unwrap();
        assert_eq!(
            again.project().find_clip("t").unwrap().2.transform.rotation,
            0.0
        );
        again.redo().unwrap().unwrap();
        assert_eq!(again.project(), &server.project);
    }
}
