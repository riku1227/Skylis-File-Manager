//! Scoped conflict resolution and single-prompt serialization.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConflictScope {
    FileOverwrite,
    DirectoryMerge,
    TypeMismatch,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferPrompt {
    FileConflict {
        source: PathBuf,
        destination: PathBuf,
        scope: ConflictScope,
        allow_replace: bool,
        allow_apply_to_all: bool,
    },
    ItemError {
        item: PathBuf,
        message: String,
    },
    /// Link boundary or security redirect violation. Never allows `apply_to_all`.
    LinkBoundary {
        item: PathBuf,
        message: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PromptDecisionAction {
    Cancel,
    Skip,
    Replace,
    KeepBoth,
    Retry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PromptDecision {
    pub action: PromptDecisionAction,
    pub apply_to_all: bool,
}

/// Serializes UI prompts to at most one active prompt per job and caches
/// strictly scoped `apply_to_all` decisions (never leaking across conflict kinds
/// or security prompts).
pub struct PromptArbiter {
    gate: Mutex<HashMap<ConflictScope, PromptDecisionAction>>,
}

impl PromptArbiter {
    pub fn new() -> Self {
        Self {
            gate: Mutex::new(HashMap::new()),
        }
    }

    pub fn resolve<F>(&self, prompt: TransferPrompt, mut ask: F) -> PromptDecision
    where
        F: FnMut(TransferPrompt) -> Option<PromptDecision>,
    {
        let mut policies = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if let TransferPrompt::FileConflict {
            scope,
            allow_replace,
            ..
        } = &prompt
            && let Some(&cached) = policies.get(scope)
            && (cached != PromptDecisionAction::Replace || *allow_replace)
        {
            return PromptDecision {
                action: cached,
                apply_to_all: true,
            };
        }

        let scope_if_cacheable = match &prompt {
            TransferPrompt::FileConflict {
                scope,
                allow_apply_to_all: true,
                ..
            } => Some(*scope),
            // Security/link-boundary and item-error prompts are never cached for apply_to_all.
            _ => None,
        };

        let decision = ask(prompt).unwrap_or(PromptDecision {
            action: PromptDecisionAction::Cancel,
            apply_to_all: false,
        });

        if decision.apply_to_all
            && decision.action != PromptDecisionAction::Cancel
            && let Some(scope) = scope_if_cacheable
        {
            policies.insert(scope, decision.action);
        }

        decision
    }
}

impl Default for PromptArbiter {
    fn default() -> Self {
        Self::new()
    }
}
