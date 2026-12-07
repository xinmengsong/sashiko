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

//! Comparison reviews.
//!
//! With `ai.comparison_model` set to a name from the model allowlist, an mbox
//! submission that names no model is reviewed twice: once on `[ai].model`
//! as usual, and once on the comparison model. The second review exists to
//! compare the two models on the same patches. A submission that names a
//! model gets that one review only.
//!
//! The comparison review is a second patchset built from a copy of the mbox
//! whose Message-IDs are rewritten, so that it shares no message with the
//! submission it copies and goes through the ordinary review pipeline
//! untouched. The `comparison_reviews` table links each copied message to its
//! original. A comparison patchset is left out of patchset listings and is
//! never taken for an earlier version of a series; the page of the main
//! patchset shows its reviews under the main ones.

use crate::model_allowlist::ModelAllowlist;
use crate::settings::AiSettings;
use anyhow::Result;

/// Prefix that turns a Message-ID into the ID of its comparison copy.
pub const COMPARISON_ID_PREFIX: &str = "comparison.";

/// A Message-ID as stored: without angle brackets or surrounding space.
fn bare_id(message_id: &str) -> &str {
    message_id.trim().trim_matches(['<', '>'])
}

/// The Message-ID the comparison copy of `message_id` carries.
pub fn comparison_message_id(message_id: &str) -> String {
    format!("{COMPARISON_ID_PREFIX}{}", bare_id(message_id))
}

/// A copy of `raw` in which each of `message_ids` is replaced by its comparison
/// ID wherever it appears in angle brackets, which covers Message-ID,
/// In-Reply-To and References.
///
/// Returns `None` when there is nothing to copy or when one of the IDs does
/// not appear in that form: the copy would then carry a Message-ID the main
/// submission also has, and the two would be stored as one message.
pub fn comparison_mbox(raw: &str, message_ids: &[String]) -> Option<String> {
    let mut ids: Vec<&str> = message_ids
        .iter()
        .map(|id| bare_id(id))
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return None;
    }
    let mut out = raw.to_string();
    for id in ids {
        let original = format!("<{id}>");
        if !out.contains(&original) {
            return None;
        }
        out = out.replace(&original, &format!("<{}>", comparison_message_id(id)));
    }
    Some(out)
}

/// The allowlist name of the model that also reviews default-model submissions, if
/// the server is set up for it.
///
/// `None` when `ai.comparison_model` is unset or names the default model, which
/// would review the same patches twice on one model. A name the allowlist
/// does not have is an error for the caller to report.
pub fn configured_comparison_model(ai: &AiSettings) -> Result<Option<String>> {
    let Some(name) = ai.comparison_model.as_deref().map(str::trim) else {
        return Ok(None);
    };
    if name.is_empty() {
        return Ok(None);
    }
    let allowlist = ModelAllowlist::load_configured(ai.models_file.as_deref())?;
    let Some(entry) = allowlist.resolve(name) else {
        anyhow::bail!("ai.comparison_model '{name}' is not in the model allowlist");
    };
    if entry.model == ai.model {
        return Ok(None);
    }
    Ok(Some(entry.name.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MBOX: &str = "From 1111111111111111111111111111111111111111 Mon Sep 17 00:00:00 2001\n\
Message-ID: <cover.1@example.com>\n\
Subject: [PATCH 0/1] demo\n\
\n\
cover\n\
From 2222222222222222222222222222222222222222 Mon Sep 17 00:00:00 2001\n\
Message-ID: <patch.1@example.com>\n\
In-Reply-To: <cover.1@example.com>\n\
References: <cover.1@example.com>\n\
Subject: [PATCH 1/1] demo\n\
\n\
See <other@example.com> for the earlier version.\n";

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn comparison_copy_renames_every_own_id_and_keeps_the_thread() {
        let copy = comparison_mbox(
            MBOX,
            &ids(&["cover.1@example.com", "<patch.1@example.com>"]),
        )
        .expect("a copy");
        assert!(copy.contains("Message-ID: <comparison.cover.1@example.com>"));
        assert!(copy.contains("Message-ID: <comparison.patch.1@example.com>"));
        assert!(copy.contains("In-Reply-To: <comparison.cover.1@example.com>"));
        assert!(copy.contains("References: <comparison.cover.1@example.com>"));
        assert!(!copy.contains("<cover.1@example.com>"));
        assert!(!copy.contains("<patch.1@example.com>"));
        // IDs of other messages are not ours to rename.
        assert!(copy.contains("<other@example.com>"));
    }

    #[test]
    fn no_copy_when_an_id_cannot_be_renamed() {
        assert!(comparison_mbox(MBOX, &ids(&["missing@example.com"])).is_none());
        assert!(comparison_mbox(MBOX, &[]).is_none());
        assert!(comparison_mbox(MBOX, &ids(&["", "<>"])).is_none());
    }

    #[test]
    fn comparison_id_is_stored_form() {
        assert_eq!(comparison_message_id(" <a@b> "), "comparison.a@b");
        assert_eq!(comparison_message_id("a@b"), "comparison.a@b");
    }

    fn ai_with(
        models_toml: &str,
        model: &str,
        comparison: Option<&str>,
    ) -> (AiSettings, tempfile::NamedTempFile) {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().expect("temp file");
        file.write_all(models_toml.as_bytes()).expect("write");
        let mut ai = crate::settings::Settings::new().expect("settings").ai;
        ai.model = model.to_string();
        ai.models_file = Some(file.path().to_string_lossy().into_owned());
        ai.comparison_model = comparison.map(str::to_string);
        (ai, file)
    }

    const MODELS: &str = "[[models]]\nname = \"fast\"\nmodel = \"vendor/fast\"\n\n[[models]]\nname = \"deep\"\nmodel = \"vendor/deep\"\n";

    #[test]
    fn comparison_model_resolves_through_the_allowlist() {
        let (ai, _f) = ai_with(MODELS, "vendor/deep", Some("FAST"));
        assert_eq!(
            configured_comparison_model(&ai).unwrap().as_deref(),
            Some("fast")
        );
    }

    #[test]
    fn no_comparison_when_unset_or_same_as_the_default() {
        let (ai, _f) = ai_with(MODELS, "vendor/deep", None);
        assert_eq!(configured_comparison_model(&ai).unwrap(), None);
        let (ai, _f) = ai_with(MODELS, "vendor/deep", Some("deep"));
        assert_eq!(configured_comparison_model(&ai).unwrap(), None);
        let (ai, _f) = ai_with(MODELS, "vendor/deep", Some("  "));
        assert_eq!(configured_comparison_model(&ai).unwrap(), None);
    }

    #[test]
    fn unknown_comparison_model_is_an_error() {
        let (ai, _f) = ai_with(MODELS, "vendor/deep", Some("nope"));
        assert!(configured_comparison_model(&ai).is_err());
    }
}
