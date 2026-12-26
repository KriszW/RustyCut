//! Skills are reusable editing instructions for the assistant and for AI agents.
//!
//! They use the common `SKILL.md` format: a header with a name and a description, followed by the
//! instructions. The assistant always sees the names and descriptions, and loads the instructions
//! of a skill only when it needs them.

use crate::command::{EditError, Result};
use crate::model::Project;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MAX_PER_PROJECT: usize = 100;
const MAX_DESCRIPTION: usize = 1_024;
const MAX_INSTRUCTIONS: usize = 20_000;

const BUILT_IN: &[&str] = &[
    include_str!("../skills/audio-mix/SKILL.md"),
    include_str!("../skills/beat-montage/SKILL.md"),
    include_str!("../skills/bold-captions/SKILL.md"),
    include_str!("../skills/color-grade/SKILL.md"),
    include_str!("../skills/green-screen/SKILL.md"),
    include_str!("../skills/hide-faces/SKILL.md"),
    include_str!("../skills/kinetic-text/SKILL.md"),
    include_str!("../skills/lower-third/SKILL.md"),
    include_str!("../skills/multi-camera/SKILL.md"),
    include_str!("../skills/speed-ramp/SKILL.md"),
    include_str!("../skills/talking-head/SKILL.md"),
    include_str!("../skills/vertical-reframe/SKILL.md"),
    include_str!("../skills/viral-hook/SKILL.md"),
];

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct Skill {
    /// Lowercase words joined by hyphens, for example `viral-hook`.
    pub name: String,
    /// What the skill does and when to use it. This is how the assistant decides to load it.
    pub description: String,
    /// The instructions, in Markdown.
    pub instructions: String,
}

impl Skill {
    pub fn check(&self) -> Result<()> {
        let invalid = |message: String| Err(EditError::Invalid(message));
        let name_ok = (1..=64).contains(&self.name.len())
            && self.name.split('-').all(|word| {
                !word.is_empty()
                    && word
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
        if !name_ok {
            return invalid("a skill name must be lowercase words joined by hyphens".into());
        }
        let length = self.description.chars().count();
        if self.description.trim().is_empty() || length > MAX_DESCRIPTION {
            return invalid(format!(
                "a skill description must have 1 to {MAX_DESCRIPTION} characters"
            ));
        }
        let length = self.instructions.chars().count();
        if self.instructions.trim().is_empty() || length > MAX_INSTRUCTIONS {
            return invalid(format!(
                "skill instructions must have 1 to {MAX_INSTRUCTIONS} characters"
            ));
        }
        Ok(())
    }

    /// Reads a `SKILL.md` file. Header fields other than the name and description are ignored.
    pub fn parse(markdown: &str) -> Result<Skill> {
        let text = markdown
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n");
        let (header, body) = text
            .strip_prefix("---\n")
            .and_then(|rest| rest.split_once("\n---"))
            .ok_or_else(|| {
                EditError::Invalid("a skill file must start with a header between --- lines".into())
            })?;
        let field = |key: &str| header_field(header, key).unwrap_or_default();
        let skill = Skill {
            name: field("name"),
            description: field("description"),
            instructions: body.trim_start_matches('-').trim().to_string(),
        };
        skill.check()?;
        Ok(skill)
    }

    pub fn to_markdown(&self) -> String {
        let description = serde_json::to_string(&self.description).expect("strings serialise");
        format!(
            "---\nname: {}\ndescription: {description}\n---\n\n{}\n",
            self.name,
            self.instructions.trim()
        )
    }
}

/// Reads one value of a YAML header: plain, quoted, or a block that starts with `>` or `|`.
fn header_field(header: &str, key: &str) -> Option<String> {
    let mut lines = header.lines();
    let value = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix(':'))?;
    let value = value.trim();
    if value.is_empty() || value.starts_with(['>', '|']) {
        let block: Vec<&str> = lines
            .take_while(|line| line.starts_with([' ', '\t']) || line.is_empty())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        return Some(block.join(" "));
    }
    if value.starts_with('"') {
        return serde_json::from_str(value).ok();
    }
    match value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        Some(quoted) => Some(quoted.replace("''", "'")),
        None => Some(value.to_string()),
    }
}

pub fn built_in() -> Vec<Skill> {
    BUILT_IN
        .iter()
        .map(|text| Skill::parse(text).expect("built-in skills are valid"))
        .collect()
}

/// Every skill that can be used in a project, sorted by name. A skill in the project replaces an
/// installed one with the same name, and an installed one replaces a built-in one.
pub fn available(project: &Project, installed: &[Skill]) -> Vec<Skill> {
    merge(&project.skills, installed)
}

/// Like [`available`], for when no project is open.
pub fn merge(project: &[Skill], installed: &[Skill]) -> Vec<Skill> {
    let mut all: Vec<Skill> = Vec::new();
    for skill in project.iter().chain(installed).cloned().chain(built_in()) {
        if all.iter().all(|s| s.name != skill.name) {
            all.push(skill);
        }
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// Splits `/skill-name do something` into the skill and the request.
pub fn split_invocation<'a>(message: &'a str, skills: &[Skill]) -> (Option<String>, &'a str) {
    let Some(rest) = message.trim_start().strip_prefix('/') else {
        return (None, message);
    };
    let name = rest.split_whitespace().next().unwrap_or_default();
    if skills.iter().any(|s| s.name == name) {
        (Some(name.to_string()), rest[name.len()..].trim())
    } else {
        (None, message)
    }
}

/// Folder with personal skills, or skills for everybody on a server. Each one is a folder with a
/// `SKILL.md` file. `RUSTYCUT_SKILLS_DIR` overrides the location.
#[cfg(feature = "native")]
pub fn installed_dir() -> std::path::PathBuf {
    match std::env::var_os("RUSTYCUT_SKILLS_DIR").filter(|p| !p.is_empty()) {
        Some(path) => path.into(),
        None => crate::transcribe::data_dir().join("skills"),
    }
}

/// Installed skills. Files that cannot be used are reported on standard error and skipped, so one
/// bad file does not disable the assistant.
#[cfg(feature = "native")]
pub fn installed() -> Vec<Skill> {
    load_dir(&installed_dir())
}

#[cfg(feature = "native")]
fn load_dir(dir: &std::path::Path) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path().join("SKILL.md"))
        .filter(|file| file.is_file())
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let result = std::fs::read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|text| Skill::parse(&text).map_err(|e| e.to_string()));
            result
                .inspect_err(|e| eprintln!("skipping {}: {e}", file.display()))
                .ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProjectKind;

    fn skill(name: &str, description: &str) -> Skill {
        Skill {
            name: name.into(),
            description: description.into(),
            instructions: "Do it.".into(),
        }
    }

    #[test]
    fn reads_the_header_styles_found_in_real_skill_files() {
        for (value, want) in [
            ("Makes: things # better", "Makes: things # better"),
            ("\"Says \\\"hi\\\"\"", "Says \"hi\""),
            ("'It''s fine'", "It's fine"),
            (">-\n  Two\n  lines", "Two lines"),
        ] {
            let text = format!(
                "---\r\nlicense: MIT\nname: my-skill\ndescription: {value}\nextra:\n  a: b\n---\n\n# Title\n---\nBody\n"
            );
            let parsed = Skill::parse(&text).unwrap();
            assert_eq!(parsed.description, want);
            assert_eq!(parsed.instructions, "# Title\n---\nBody");
            assert_eq!(Skill::parse(&parsed.to_markdown()).unwrap(), parsed);
        }
        for bad in [
            "no header",
            "---\nname: x\n---\nbody",
            "---\nname: Bad Name\ndescription: d\n---\nbody",
            "---\nname: ../up\ndescription: d\n---\nbody",
            "---\nname: x\ndescription: d\n---\n",
        ] {
            assert!(Skill::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn project_skills_win_over_installed_and_built_in_ones() {
        let mut project = Project::new("p", ProjectKind::Vertical);
        project.skills = vec![skill("viral-hook", "project"), skill("mine", "project")];
        let installed = [
            skill("mine", "installed"),
            skill("color-grade", "installed"),
        ];
        let all = available(&project, &installed);
        let find = |n: &str| &all.iter().find(|s| s.name == n).unwrap().description;
        assert_eq!(find("viral-hook"), "project");
        assert_eq!(find("mine"), "project");
        assert_eq!(find("color-grade"), "installed");
        assert_eq!(all.len(), built_in().len() + 1);
        assert!(all.is_sorted_by(|a, b| a.name < b.name));
    }

    #[test]
    fn only_known_skills_are_invoked_with_a_slash() {
        let skills = [skill("viral-hook", "d")];
        let split = |m| split_invocation(m, &skills);
        assert_eq!(
            split("/viral-hook make it punchy"),
            (Some("viral-hook".into()), "make it punchy")
        );
        assert_eq!(split("/viral-hook"), (Some("viral-hook".into()), ""));
        assert_eq!(split("/unknown x"), (None, "/unknown x"));
        assert_eq!(split("use 1/2 speed"), (None, "use 1/2 speed"));
    }
}
