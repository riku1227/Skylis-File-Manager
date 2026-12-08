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
/// strictly scoped `apply_to_all` decisions without holding the policy lock
/// across blocking UI waits.
pub struct PromptArbiter {
    policies: Mutex<HashMap<ConflictScope, PromptDecisionAction>>,
    prompt_serial: Mutex<()>,
}

impl PromptArbiter {
    pub fn new() -> Self {
        Self {
            policies: Mutex::new(HashMap::new()),
            prompt_serial: Mutex::new(()),
        }
    }

    fn lookup_cached(&self, prompt: &TransferPrompt) -> Option<PromptDecision> {
        let TransferPrompt::FileConflict {
            scope,
            allow_replace,
            allow_apply_to_all: true,
            ..
        } = prompt
        else {
            return None;
        };
        let policies = self.policies.lock().unwrap_or_else(|e| e.into_inner());
        let &cached = policies.get(scope)?;
        if cached == PromptDecisionAction::Replace && !*allow_replace {
            return None;
        }
        Some(PromptDecision {
            action: cached,
            apply_to_all: true,
        })
    }

    pub fn resolve<F>(&self, prompt: TransferPrompt, mut ask: F) -> PromptDecision
    where
        F: FnMut(TransferPrompt) -> Option<PromptDecision>,
    {
        // Fast path: check cached policy without blocking on any active prompt.
        if let Some(decision) = self.lookup_cached(&prompt) {
            return decision;
        }

        // Serialize UI prompt presentation so at most one prompt is active per job.
        let _serial = self.prompt_serial.lock().unwrap_or_else(|e| e.into_inner());

        // Re-check cache in case a preceding prompt just installed an apply_to_all policy.
        if let Some(decision) = self.lookup_cached(&prompt) {
            return decision;
        }

        let cache_spec = match &prompt {
            TransferPrompt::FileConflict {
                scope,
                allow_replace,
                allow_apply_to_all: true,
                ..
            } => Some((*scope, *allow_replace)),
            // Security/link-boundary and item-error prompts are never cached for apply_to_all.
            _ => None,
        };

        let decision = ask(prompt).unwrap_or(PromptDecision {
            action: PromptDecisionAction::Cancel,
            apply_to_all: false,
        });

        if decision.apply_to_all
            && let Some((scope, allow_replace)) = cache_spec
        {
            let cacheable_action = matches!(
                decision.action,
                PromptDecisionAction::Skip | PromptDecisionAction::KeepBoth
            ) || (decision.action == PromptDecisionAction::Replace
                && allow_replace);
            if cacheable_action {
                let mut policies = self.policies.lock().unwrap_or_else(|e| e.into_inner());
                policies.insert(scope, decision.action);
            }
        }

        decision
    }
}

impl Default for PromptArbiter {
    fn default() -> Self {
        Self::new()
    }
}
