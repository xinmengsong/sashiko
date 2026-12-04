// Copyright 2026 The Sashiko Authors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The models a submitter may choose for one review.
//!
//! A submission normally runs on `[ai].model`. With `ai.models_file` set, a
//! submitter may name one of the entries in that file instead, and the review
//! of that patchset runs on the entry's model through the same provider and
//! endpoint. The file is read on every use, so an operator edits it without
//! restarting the daemon.
//!
//! ```toml
//! [[models]]
//! name = "opus-5.5"                          # what the submitter types
//! model = "azure/anthropic/claude-opus-5-5"  # what the provider is asked for
//! description = "Claude Opus 5.5"            # optional, shown in listings
//! ```

use crate::api::AllowedModelInfo;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::Path;

/// Longest model name a submitter may send.
pub const MAX_MODEL_NAME_LEN: usize = 64;

#[derive(Debug, Clone, Default)]
pub struct ModelAllowlist {
    pub models: Vec<AllowedModelInfo>,
}

/// The file's shape. Unknown keys are refused, so that a misspelt one is
/// reported instead of silently ignored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowlistFile {
    #[serde(default)]
    models: Vec<AllowlistEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowlistEntry {
    name: String,
    model: String,
    #[serde(default)]
    description: Option<String>,
}

/// Whether `name` has the shape of an allowlist name: letters, digits, and
/// `.`, `_`, `-`. Anything else is refused before it is looked up, stored or
/// logged.
pub fn is_valid_model_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_MODEL_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl ModelAllowlist {
    pub fn from_toml(text: &str) -> Result<Self> {
        let file: AllowlistFile = toml::from_str(text).context("model allowlist is not valid")?;
        let list = Self {
            models: file
                .models
                .into_iter()
                .map(|e| AllowedModelInfo {
                    name: e.name,
                    model: e.model,
                    description: e.description,
                })
                .collect(),
        };
        let mut seen = std::collections::HashSet::new();
        for entry in &list.models {
            if !is_valid_model_name(&entry.name) {
                bail!(
                    "model allowlist name {:?} is invalid: use 1-{} letters, digits, '.', '_' or '-'",
                    entry.name,
                    MAX_MODEL_NAME_LEN
                );
            }
            if entry.model.trim().is_empty() {
                bail!("model allowlist entry {:?} has an empty model", entry.name);
            }
            if !seen.insert(entry.name.to_ascii_lowercase()) {
                bail!("model allowlist names {:?} twice", entry.name);
            }
        }
        Ok(list)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read model allowlist {}", path.display()))?;
        Self::from_toml(&text).with_context(|| format!("in model allowlist {}", path.display()))
    }

    /// The allowlist `ai.models_file` names, or an empty one when it is unset.
    pub fn load_configured(models_file: Option<&str>) -> Result<Self> {
        match models_file.map(str::trim).filter(|p| !p.is_empty()) {
            Some(path) => Self::load(Path::new(path)),
            None => Ok(Self::default()),
        }
    }

    /// Looks `name` up, ignoring ASCII case.
    pub fn resolve(&self, name: &str) -> Option<&AllowedModelInfo> {
        self.models
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// The entry whose provider model is `model`, if any.
    pub fn name_of_model(&self, model: &str) -> Option<&str> {
        self.models
            .iter()
            .find(|m| m.model == model)
            .map(|m| m.name.as_str())
    }

    pub fn names(&self) -> Vec<&str> {
        self.models.iter().map(|m| m.name.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[[models]]
name = "nemotron-3.5-super-vl"
model = "nvidia/nvidia/nemotron-3.5-super-vl"
description = "default"

[[models]]
name = "opus-5.5"
model = "azure/anthropic/claude-opus-5-5"
"#;

    #[test]
    fn resolves_names_ignoring_case() {
        let list = ModelAllowlist::from_toml(SAMPLE).unwrap();
        assert_eq!(list.names(), vec!["nemotron-3.5-super-vl", "opus-5.5"]);
        assert_eq!(
            list.resolve("OPUS-5.5").map(|m| m.model.as_str()),
            Some("azure/anthropic/claude-opus-5-5")
        );
        assert!(list.resolve("gpt-9").is_none());
        // The provider's own identifier is not a name: only listed names resolve.
        assert!(list.resolve("azure/anthropic/claude-opus-5-5").is_none());
        assert_eq!(
            list.name_of_model("nvidia/nvidia/nemotron-3.5-super-vl"),
            Some("nemotron-3.5-super-vl")
        );
    }

    #[test]
    fn rejects_duplicate_invalid_and_empty_entries() {
        let dup =
            "[[models]]\nname = \"a\"\nmodel = \"x\"\n[[models]]\nname = \"A\"\nmodel = \"y\"\n";
        assert!(ModelAllowlist::from_toml(dup).is_err());
        let bad_name = "[[models]]\nname = \"a b\"\nmodel = \"x\"\n";
        assert!(ModelAllowlist::from_toml(bad_name).is_err());
        let empty_model = "[[models]]\nname = \"a\"\nmodel = \" \"\n";
        assert!(ModelAllowlist::from_toml(empty_model).is_err());
        let unknown_key = "[[models]]\nname = \"a\"\nmodel = \"x\"\nprovider = \"y\"\n";
        assert!(ModelAllowlist::from_toml(unknown_key).is_err());
    }

    #[test]
    fn model_name_shape() {
        assert!(is_valid_model_name("gpt-6.2_sol"));
        assert!(!is_valid_model_name(""));
        assert!(!is_valid_model_name("a/b"));
        assert!(!is_valid_model_name("a b"));
        assert!(!is_valid_model_name(&"a".repeat(MAX_MODEL_NAME_LEN + 1)));
    }

    #[test]
    fn unset_file_is_an_empty_allowlist() {
        assert!(
            ModelAllowlist::load_configured(None)
                .unwrap()
                .models
                .is_empty()
        );
        assert!(
            ModelAllowlist::load_configured(Some("  "))
                .unwrap()
                .models
                .is_empty()
        );
        assert!(ModelAllowlist::load_configured(Some("/nonexistent/models.toml")).is_err());
    }
}
