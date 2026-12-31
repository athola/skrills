//! Model mapping between agent platforms.
//!
//! When syncing configurations between agents, a model name is carried over
//! only where the target is known to accept it; otherwise the target keeps
//! its own model.

/// Transform a model name from source platform to target platform.
///
/// Returns `None` if the model is unrecognized (passthrough recommended).
///
/// # Arguments
/// * `model` - The model name to transform
/// * `source` - Source adapter name ("claude", "codex", "copilot", or "cursor")
/// * `target` - Target adapter name ("claude", "codex", "copilot", or "cursor")
pub fn transform_model(model: &str, source: &str, target: &str) -> Option<String> {
    // Same platform = no transformation needed
    if source == target {
        return Some(model.to_string());
    }

    match (source, target) {
        // Codex and Copilot both take OpenAI model ids; Cursor accepts Claude
        // and OpenAI ids as they are.
        ("codex", "copilot")
        | ("copilot", "codex")
        | ("claude" | "codex" | "copilot", "cursor") => Some(model.to_string()),
        // Cursor's `inherit` means the parent model, so the target decides;
        // `fast` is its lightweight model. It may also use Claude ids directly.
        ("cursor", "claude") => match model {
            "fast" => Some("haiku".to_string()),
            _ if names_claude_model(model) => Some(model.to_string()),
            _ => None,
        },
        // No current, tested table maps between Claude and OpenAI models:
        // Codex has moved past the `gpt-4o` family the old table produced, and
        // Copilot names Claude models with its own ids. Nor has any Cursor
        // value a known Codex or Copilot id. `None` leaves the target's model
        // as it is.
        _ => None,
    }
}

/// Whether `model` is a Claude shorthand or a full Claude model id.
fn names_claude_model(model: &str) -> bool {
    let lower = model.to_lowercase();
    ["opus", "sonnet", "haiku"]
        .iter()
        .any(|name| lower.contains(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The old table wrote `gpt-4o`/`gpt-4o-mini` into Codex and Copilot:
    /// neither is a current Codex model (learn.chatgpt.com/docs/models), and
    /// Copilot runs Claude models under its own ids (`claude-haiku-4.5`), so
    /// a Claude shorthand or dashed id is not one either. With no tested
    /// cross-vendor table, the target keeps its own model.
    #[test]
    fn claude_models_have_no_codex_or_copilot_equivalent() {
        for model in ["opus", "sonnet", "haiku", "claude-sonnet-4-6"] {
            assert_eq!(transform_model(model, "claude", "codex"), None, "{model}");
            assert_eq!(transform_model(model, "claude", "copilot"), None, "{model}");
        }
    }

    #[test]
    fn openai_models_have_no_claude_equivalent() {
        for model in ["gpt-4o", "gpt-4o-mini", "o1", "o1-mini", "gpt-6.1-sol"] {
            assert_eq!(transform_model(model, "codex", "claude"), None, "{model}");
            assert_eq!(transform_model(model, "copilot", "claude"), None, "{model}");
        }
    }

    #[test]
    fn same_platform_passthrough() {
        assert_eq!(
            transform_model("sonnet", "claude", "claude"),
            Some("sonnet".to_string())
        );
        assert_eq!(
            transform_model("gpt-4o", "codex", "codex"),
            Some("gpt-4o".to_string())
        );
    }

    #[test]
    fn unknown_model_returns_none() {
        assert_eq!(transform_model("unknown-model", "claude", "codex"), None);
        assert_eq!(transform_model("davinci", "codex", "claude"), None);
    }

    #[test]
    fn claude_to_cursor_passthrough() {
        // Cursor accepts Claude model IDs directly
        assert_eq!(
            transform_model("sonnet", "claude", "cursor"),
            Some("sonnet".to_string())
        );
        assert_eq!(
            transform_model("claude-opus-4-6", "claude", "cursor"),
            Some("claude-opus-4-6".to_string())
        );
    }

    #[test]
    fn cursor_to_claude_special_values() {
        assert_eq!(transform_model("inherit", "cursor", "claude"), None);
        assert_eq!(
            transform_model("fast", "cursor", "claude"),
            Some("haiku".to_string())
        );
        // Cursor using Claude model IDs passes through
        assert_eq!(
            transform_model("sonnet", "cursor", "claude"),
            Some("sonnet".to_string())
        );
        // Unknown Cursor model returns None
        assert_eq!(transform_model("unknown", "cursor", "claude"), None);
    }

    #[test]
    fn cursor_models_have_no_codex_or_copilot_equivalent() {
        for model in ["opus", "fast", "inherit"] {
            assert_eq!(transform_model(model, "cursor", "codex"), None, "{model}");
            assert_eq!(transform_model(model, "cursor", "copilot"), None, "{model}");
        }
    }

    /// Codex and Copilot both take OpenAI ids; only the orchestrator knew
    /// that, so other callers got `None`.
    #[test]
    fn codex_and_copilot_pass_models_through_to_each_other() {
        assert_eq!(
            transform_model("gpt-5.3-codex", "codex", "copilot"),
            Some("gpt-5.3-codex".to_string())
        );
        assert_eq!(
            transform_model("gpt-5.3-codex", "copilot", "codex"),
            Some("gpt-5.3-codex".to_string())
        );
    }

    #[test]
    fn codex_to_cursor_passthrough() {
        assert_eq!(
            transform_model("gpt-4o", "codex", "cursor"),
            Some("gpt-4o".to_string())
        );
    }

    #[test]
    fn cursor_same_platform_passthrough() {
        assert_eq!(
            transform_model("sonnet", "cursor", "cursor"),
            Some("sonnet".to_string())
        );
    }

    mod proptests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn transform_model_never_panics(
                model in "\\PC{0,100}",
                source in prop::sample::select(vec!["claude", "codex", "copilot", "cursor", "unknown"]),
                target in prop::sample::select(vec!["claude", "codex", "copilot", "cursor", "unknown"]),
            ) {
                // Should return Some or None, never panic
                let _ = transform_model(&model, source, target);
            }
        }
    }
}
