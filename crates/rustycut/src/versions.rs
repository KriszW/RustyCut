//! Earlier versions of a project. Going back is an ordinary edit, so everybody who works on the
//! project gets it and it can be undone.

use crate::command::Command;
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// While somebody is editing, a version is kept this often.
const KEEP_EVERY: Ms = 5 * 60 * 1000;
const DAY: Ms = 24 * 60 * 60 * 1000;
/// After the first day only the last version of each day stays, for this many days.
const KEEP_DAYS: i64 = 100;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    pub id: String,
    /// Versions with a name are never cleaned up.
    pub name: Option<String>,
    /// When the project looked like this, in milliseconds since 1970.
    pub at: Ms,
}

impl Project {
    /// The edit that makes this project look like an earlier version of it. Media files that were
    /// added since then stay, because the files are still there.
    pub fn change_into(&self, target: &Project) -> Command {
        let mut commands = Vec::new();
        if self.name != target.name {
            commands.push(Command::RenameProject {
                name: target.name.clone(),
            });
        }
        let lost = target.assets.iter().filter(|a| self.asset(&a.id).is_none());
        commands.extend(lost.map(|asset| Command::AddAsset {
            asset: asset.clone(),
        }));
        for old in &target.assets {
            let now = self.asset(&old.id);
            if now.is_some_and(|a| a.hidden_areas != old.hidden_areas) {
                commands.push(Command::SetHidden {
                    asset_id: old.id.clone(),
                    areas: old.hidden_areas.clone(),
                });
            }
            if now.is_some_and(|a| a.facecam != old.facecam) {
                commands.push(Command::SetFacecam {
                    asset_id: old.id.clone(),
                    facecam: old.facecam,
                });
            }
        }
        let added = self
            .skills
            .iter()
            .filter(|s| !target.skills.iter().any(|t| t.name == s.name));
        commands.extend(added.map(|s| Command::RemoveSkill {
            name: s.name.clone(),
        }));
        let changed = target.skills.iter().filter(|s| !self.skills.contains(s));
        commands.extend(changed.map(|skill| Command::SaveSkill {
            skill: skill.clone(),
        }));
        self.change_sequences(target, &mut commands);
        Command::batch("Restore version", commands)
    }

    fn change_sequences(&self, target: &Project, commands: &mut Vec<Command>) {
        let same = |all: &[Sequence], other: &[Sequence]| -> Vec<String> {
            let same = all.iter().filter(|s| other.contains(s));
            same.map(|s| s.id.clone()).collect()
        };
        let mut kept = same(&self.sequences, &target.sequences);
        if kept != same(&target.sequences, &self.sequences) {
            // They would end up in the wrong order.
            kept.clear();
        }
        let remove = |id: &str| Command::RemoveSequence {
            sequence_id: id.to_string(),
        };
        // A project always has a sequence, so something has to be there in the meantime.
        let placeholder = kept.is_empty().then(|| {
            let mut sequence = target.sequences[0].clone();
            sequence.id = new_id("seq");
            sequence.tracks.clear();
            sequence.markers.clear();
            sequence
        });
        if let Some(sequence) = &placeholder {
            commands.push(Command::AddSequence {
                sequence: sequence.clone(),
                index: None,
            });
        }
        let old = self.sequences.iter().filter(|s| !kept.contains(&s.id));
        commands.extend(old.map(|s| remove(&s.id)));
        for (i, sequence) in target.sequences.iter().enumerate() {
            if !kept.contains(&sequence.id) {
                commands.push(Command::AddSequence {
                    sequence: sequence.clone(),
                    index: Some(i),
                });
            }
        }
        commands.extend(placeholder.map(|s| remove(&s.id)));
    }
}

/// Whether the content that a project got at some time should become a version.
pub fn is_due(versions: &[Version], at: Ms) -> bool {
    versions.first().is_none_or(|v| at - v.at >= KEEP_EVERY)
}

/// Which versions are no longer needed. The latest has to be the first.
pub fn outdated(versions: &[Version], now: Ms) -> Vec<&str> {
    let mut days = HashSet::new();
    let unneeded = versions.iter().filter(|v| {
        let age = now - v.at;
        let first_of_day = days.insert(v.at / DAY);
        v.name.is_none() && age > DAY && (!first_of_day || age > DAY * KEEP_DAYS)
    });
    unneeded.map(|v| v.id.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: &str, start: Ms) -> Clip {
        let mut clip = Clip::new(start, 1000, ClipContent::Text(TextProps::default()));
        clip.id = id.into();
        clip
    }

    #[test]
    fn going_back_restores_everything_but_keeps_new_media() {
        let mut old = Project::new("Before", ProjectKind::Vertical);
        old.sequences[0].tracks[0].clips = vec![text("a", 0), text("b", 1000)];
        let mut second = old.sequences[0].clone();
        second.id = "second".into();
        second.tracks.clear();
        old.sequences.push(second.clone());

        let mut now = old.clone();
        now.name = "After".into();
        now.sequences[0].tracks[0].clips.remove(0);
        let mut third = second;
        third.id = "third".into();
        now.sequences.insert(0, third);
        let file = serde_json::json!({
            "id": "new", "path": "new.mp4", "name": "new.mp4", "kind": "video",
        });
        now.assets.push(serde_json::from_value(file).unwrap());
        let file = serde_json::json!({
            "id": "both", "path": "both.mp4", "name": "both.mp4", "kind": "video",
        });
        old.assets.push(serde_json::from_value(file).unwrap());
        now.assets.push(old.assets[0].clone());
        now.assets[1].hidden_areas = vec![HiddenArea {
            id: "face".into(),
            name: String::new(),
            path: vec![[0, 5000, 5000, 1000, 1000]],
        }];
        now.assets[1].facecam = Some(Facecam::new([0.0, 0.0, 0.3, 0.3], FoundBy::Edges));

        let before = now.clone();
        let back = now.apply(&now.change_into(&old)).unwrap();
        assert_eq!((&now.name, &now.sequences), (&old.name, &old.sequences));
        assert_eq!(now.assets.len(), 2);
        assert_eq!(now.assets[1], old.assets[0]);
        now.apply(&back).unwrap();
        assert_eq!(now, before);
    }

    #[test]
    fn going_back_works_if_nothing_is_the_same() {
        let old = Project::new("p", ProjectKind::Vertical);
        let mut now = old.clone();
        now.sequences[0].tracks[0].clips.push(text("a", 0));
        now.apply(&now.change_into(&old)).unwrap();
        assert_eq!(now, old);
    }

    #[test]
    fn old_versions_become_fewer() {
        let hour = 60 * 60 * 1000;
        let now = 1000 * 24 * hour;
        let version = |hours_ago: i64, name: Option<&str>| Version {
            id: hours_ago.to_string(),
            name: name.map(Into::into),
            at: now - hours_ago * hour,
        };
        let versions = [
            version(1, None),
            version(2, None),
            version(49, None),
            version(50, None),
            version(51, Some("Final")),
            version(101 * 24, None),
            version(102 * 24, Some("Older")),
        ];
        assert_eq!(outdated(&versions, now), ["50", "2424"]);
        assert!(!is_due(&versions, versions[0].at + 1000));
        assert!(is_due(&versions, now));
    }
}
