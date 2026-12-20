use super::*;
use crate::directory_watch::WorkerLimit;
use explorer_core::location::{address_destination, resolve_address};
use gpui::{EntityInputHandler, SharedString};
use std::time::Duration;

#[cfg(test)]
mod tests;

const DEBOUNCE: Duration = Duration::from_millis(150);
const MAX_SUGGESTIONS: usize = 6;
const MAX_ENTRIES: usize = 2048;
const MAX_COMPONENTS: usize = 128;
// Resolving the profile uses a shell API on Windows. Initialize on a worker
// and share it across drafts instead of querying it after every pause.
static HOME: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(platform::home_dir);
// A stalled explicit network request must not tie up the completion budget.
static COMPLETIONS: WorkerLimit = WorkerLimit::new(2);
static VALIDATIONS: WorkerLimit = WorkerLimit::new(4);

#[derive(Default)]
pub(super) struct AddressState {
    draft: SharedString,
    composing: bool,
    generation: CancelToken,
    task: Option<Task<()>>,
    pub(super) suggestions: Vec<Suggestion>,
    pub(super) selected: Option<usize>,
}

impl Drop for AddressState {
    fn drop(&mut self) {
        self.generation.cancel();
    }
}

pub(super) struct Suggestion {
    pub(super) name: String,
    pub(super) directory: bool,
    text: String,
}

/// Reject UNC and configured cloud drives before any filesystem checks.
fn allow_completion(parent: &Path, cloud_letters: &[u8]) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = parent.components().next() else {
            return false;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return false;
        };
        if cloud_letters.contains(&letter) {
            return false;
        }
    }
    #[cfg(not(windows))]
    let _ = cloud_letters;
    parent.components().nth(MAX_COMPONENTS).is_none()
        && crate::size_service::automatic_allowed(parent)
}

fn configured_cloud_letters(cx: &App) -> Vec<u8> {
    #[cfg(windows)]
    if let Some(prefs) = cx.try_global::<crate::settings::SharedPreferences>() {
        return prefs
            .0
            .read(cx)
            .value
            .cloud_drives
            .iter()
            .map(|(id, _)| id.letter)
            .collect();
    }
    #[cfg(not(windows))]
    let _ = cx;
    Vec::new()
}

/// Keep the user's relative path, separators and quotes in the editor. Only
/// the directory part is resolved and enumerated, never the partial name.
fn suggestions(
    draft: &str,
    base: Option<&Path>,
    cloud_letters: &[u8],
    generation: &CancelToken,
) -> Vec<Suggestion> {
    let draft = draft.trim_start();
    let quoted = draft.starts_with('"');
    let text = if quoted {
        let rest = &draft[1..];
        rest.strip_suffix('"').unwrap_or(rest)
    } else {
        draft
    };
    if text.is_empty() || text.contains(['\0', '\r', '\n']) || text.contains("://") {
        return Vec::new();
    }
    let split = text.rfind(std::path::is_separator).map_or(0, |i| i + 1);
    let (head, prefix) = text.split_at(split);
    let base = base.unwrap_or(&HOME);
    let parent = if head.is_empty() {
        base.to_owned()
    } else if let Ok(path) = resolve_address(head, base, &HOME) {
        path
    } else {
        return Vec::new();
    };
    if generation.is_cancelled()
        || !allow_completion(&parent, cloud_letters)
        || generation.is_cancelled()
    {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    let prefix = prefix.to_lowercase();
    let separator = head
        .chars()
        .next_back()
        .unwrap_or(std::path::MAIN_SEPARATOR);
    for entry in entries.take(MAX_ENTRIES) {
        if generation.is_cancelled() {
            return Vec::new();
        }
        let Ok(entry) = entry else { continue };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.to_lowercase().starts_with(&prefix) || name.contains(['\r', '\n', '\t']) {
            continue;
        }
        let directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
        let mut completed = format!("{head}{name}");
        if directory {
            completed.push(separator);
        }
        if quoted {
            completed = format!("\"{completed}\"");
        }
        matches.push(Suggestion {
            name,
            directory,
            text: completed,
        });
        if matches.len() == MAX_SUGGESTIONS {
            break;
        }
    }
    matches.sort_by_cached_key(|s| (!s.directory, s.name.to_lowercase()));
    matches
}

impl FolderView {
    fn invalidate_address(&mut self) {
        let state = &mut self.address_state;
        state.generation.cancel();
        state.generation = CancelToken::new();
        state.task = None;
        state.suggestions.clear();
        state.selected = None;
        self.address_pending = false;
        self.address_error = None;
    }

    pub fn cancel_address(&mut self, cx: &mut Context<Self>) {
        self.editing_address = false;
        self.invalidate_address();
        cx.notify();
    }

    pub(super) fn edit_address(
        &mut self,
        _: &EditAddress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_display_settings(cx);
        self.invalidate_address();
        let text = self
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.address
            .update(cx, |input, cx| input.set_text(text, true, window, cx));
        // Focusing the field selects its contents, without starting a scan.
        self.address_state.draft = self.address.read(cx).content.clone();
        self.address_state.composing = false;
        self.editing_address = true;
        window.focus(&self.address.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn address_changed(&mut self, cx: &mut Context<Self>) {
        let input = self.address.read(cx);
        let composing = input.is_composing();
        if !self.editing_address
            || (self.address_state.draft == input.content
                && self.address_state.composing == composing)
        {
            return;
        }
        let draft = input.content.clone();
        self.invalidate_address();
        self.address_state.draft = draft.clone();
        self.address_state.composing = composing;
        cx.notify();
        if composing || draft.trim().is_empty() {
            return;
        }

        let generation = self.address_state.generation.clone();
        let base = self.path().map(Path::to_owned);
        let cloud_letters = configured_cloud_letters(cx);
        let timer = cx.background_executor().timer(DEBOUNCE);
        self.address_state.task = Some(cx.spawn(async move |view, cx| {
            timer.await;
            let Some(slot) = COMPLETIONS.try_acquire() else {
                return;
            };
            let token = generation.clone();
            let results = cx
                .background_executor()
                .spawn(async move {
                    let _slot = slot;
                    suggestions(&draft, base.as_deref(), &cloud_letters, &token)
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                if !generation.is_cancelled() && view.editing_address {
                    view.address_state.suggestions = results;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn move_suggestion(&mut self, previous: bool, cx: &mut Context<Self>) {
        let state = &mut self.address_state;
        let n = state.suggestions.len();
        if n == 0 || self.address.read(cx).is_composing() {
            return;
        }
        state.selected = Some(if previous {
            (state.selected.unwrap_or(0) + n - 1) % n
        } else {
            state.selected.map_or(0, |i| (i + 1) % n)
        });
        cx.notify();
    }

    pub(super) fn accept_suggestion(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(suggestion) = self.address_state.suggestions.get(index) else {
            return;
        };
        if self.address.read(cx).is_composing() {
            return;
        }
        let text = suggestion.text.clone();
        let directory = suggestion.directory;
        self.invalidate_address();
        self.address.update(cx, |input, cx| {
            input.set_text(text, false, window, cx);
            if input.content.starts_with('"') && input.content.ends_with('"') {
                let end = input.content.encode_utf16().count() - 1;
                input.set_selected_text_range(end..end, window, cx);
            }
        });
        // Continue completion inside directories. A completed file stays put.
        if !directory {
            self.address_state.draft = self.address.read(cx).content.clone();
        }
        cx.notify();
    }

    pub(super) fn escape_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.address.read(cx).is_composing() {
            return;
        }
        if self.address_state.suggestions.is_empty() {
            self.cancel_address(cx);
            window.focus(&self.focus, cx);
        } else {
            self.invalidate_address();
            cx.notify();
        }
    }

    pub(super) fn submit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editing_address || self.address.read(cx).is_composing() || self.address_pending {
            return;
        }
        if let Some(index) = self.address_state.selected {
            self.accept_suggestion(index, window, cx);
        }
        self.invalidate_address();
        let draft = self.address.read(cx).content.clone();
        self.address_state.draft = draft.clone();
        let Some(slot) = VALIDATIONS.try_acquire() else {
            self.address_error = Some("ほかのパスを確認中です。もう一度お試しください".into());
            cx.notify();
            return;
        };
        self.address_pending = true;
        let generation = self.address_state.generation.clone();
        let base = self.path().map(Path::to_owned);
        let validate = cx.background_executor().spawn(async move {
            let _slot = slot;
            let path = resolve_address(&draft, base.as_deref().unwrap_or(&HOME), &HOME)?;
            address_destination(path).map_err(|e| format!("開けませんでした: {e}"))
        });
        self.address_state.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = validate.await;
            let _ = view.update_in(cx, |this, window, cx| {
                if generation.is_cancelled() || !this.editing_address {
                    return;
                }
                this.address_pending = false;
                match result {
                    Ok((path, selection)) => {
                        this.editing_address = false;
                        window.focus(&this.focus, cx);
                        if let Some(name) = selection {
                            this.navigate_to_and_select(path, Some(name.clone()), window, cx);
                            if this.pending_select.is_some() {
                                // Reveal only this hidden item and center it again after sorting.
                                this.launch_reveal = Some(name);
                                this.launch_selection = true;
                            }
                        } else {
                            this.navigate_to(path, window, cx);
                        }
                    }
                    Err(error) => this.address_error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
