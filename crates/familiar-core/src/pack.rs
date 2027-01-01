use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackStates {
    pub idle: usize,
    pub sleep: usize,
    pub thinking: Vec<usize>,
    pub celebrate: usize,
    pub warn: usize,
    pub critical: usize,
    #[serde(default)]
    pub drag: Option<usize>,
    pub poke_pool: Vec<usize>,
}

impl Default for PackStates {
    fn default() -> Self {
        Self {
            idle: 1,
            sleep: 9,
            thinking: vec![6, 3],
            celebrate: 14,
            warn: 8,
            critical: 5,
            drag: Some(11),
            poke_pool: vec![0, 2, 4, 7, 8, 10, 12, 13, 14],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundPackFiles {
    pub press: String,
    pub release: String,
    pub combo: String,
    pub alert: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackCursors {
    pub grab: String,
    pub grabbing: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogueModeHealthTemplates {
    pub remaining_ok: String,
    pub remaining_low: String,
    pub used_ok: String,
    pub used_low: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackDynamicDialogues {
    #[serde(default)]
    pub quota_primary: Option<DialogueModeHealthTemplates>,
    #[serde(default)]
    pub quota_secondary: Option<DialogueModeHealthTemplates>,
    #[serde(default)]
    pub context: Option<DialogueModeHealthTemplates>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterPack {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub short_names: BTreeMap<String, String>,
    pub author: String,
    pub license: String,
    pub attribution: String,
    pub icon: String,
    pub default_size: u32,
    pub expressions: Vec<String>,
    pub states: PackStates,
    #[serde(default)]
    pub cursors: PackCursors,
    #[serde(default)]
    pub sounds: BTreeMap<String, SoundPackFiles>,
    #[serde(default)]
    pub dialogues: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub dynamic_dialogues: BTreeMap<String, PackDynamicDialogues>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterPackSummary {
    pub id: String,
    pub name: String,
    pub author: String,
    pub license: String,
    pub root_dir: String,
}

pub fn load_pack_from_dir(pack_dir: &Path) -> Result<CharacterPack, String> {
    let manifest_path = pack_dir.join("pack.json");
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("Failed to read {}: {e}", manifest_path.display()))?;
    let pack: CharacterPack = serde_json::from_str(&raw)
        .map_err(|e| format!("Invalid pack manifest {}: {e}", manifest_path.display()))?;
    if pack.expressions.is_empty() {
        return Err(format!("Pack {} defines no expressions", pack.id));
    }
    Ok(pack)
}

pub fn list_packs(packs_roots: &[PathBuf]) -> Vec<CharacterPackSummary> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for root in packs_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            if let Ok(pack) = load_pack_from_dir(&dir) {
                if seen.insert(pack.id.clone()) {
                    out.push(CharacterPackSummary {
                        id: pack.id,
                        name: pack.name,
                        author: pack.author,
                        license: pack.license,
                        root_dir: dir.to_string_lossy().to_string(),
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_dragon_default_pack_manifest() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/packs/dragon-default");
        let pack = load_pack_from_dir(&manifest_dir).expect("dragon-default pack should load");
        assert_eq!(pack.id, "dragon-default");
        assert_eq!(pack.expressions.len(), 16);
        assert!(pack.sounds.contains_key("dragon"));
        assert!(pack.dialogues.contains_key("en"));
        assert!(pack.dialogues.contains_key("zh-CN"));
    }
}
