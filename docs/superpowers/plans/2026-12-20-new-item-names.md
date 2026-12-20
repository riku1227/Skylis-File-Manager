# New Item Names Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans for inline work. Steps use checkbox syntax for tracking.

**Goal:** Apply editable defaults and one-off names to new folders and text documents.

**Architecture:** Share a pure name generator between preview and worker. Store bounded named patterns with preferences. Keep draft inputs local to each settings window and snapshot choices for the context menu.

**Tech Stack:** Rust, GPUI Fast, chrono, serde_json.

**Spec:** [New item names](../specs/2026-12-20-new-item-names-design.md)

## Global constraints

Keep existing names, .txt, inline rename and Escape behavior. Use local time once per operation, no directory scans, at most 1000 exclusive creates on the worker. Preserve version 1 and the 16 KiB settings limit.

## Review focus

1. A parent containing braces is literal.
2. A suffix can push a name beyond 255 UTF-16 units.
3. Invalid template data must not discard unrelated settings.
4. IME composition and typing digits must not trigger global settings shortcuts.
5. Selecting an alternate pattern must not change the default.

### 1. Defaults and atomic creation

- [ ] Test expansion with fixed local time, literal parent, invalid tokens, overflow, legacy settings, malformed configuration, and collision retries in apps/explorer/src/naming.rs, settings_data.rs and folder/name_operations.rs. Expect missing generator before implementation.
- [ ] Register naming in main.rs. Introduce NewItem, Templates and candidate(kind, pattern, parent, time, n) returning Result<String, String>. Share validation with rename. Store JSON on one version 1 settings line. Reject oversized edits before committing changes.
- [ ] Pass a snapshot from folder/name_editor.rs into the worker. Run cargo test -p explorer naming and cargo test -p explorer name_operations. Expect all cases to pass. Commit the default naming support.

### 2. Settings editor

- [ ] Use the settings window fixture in apps/explorer/src/explorer.rs to check independent defaults, typing and IME isolation. Confirm the category is missing initially.
- [ ] Add explorer/naming_panel.rs and integrate with explorer/settings_panel.rs. Use TextInput and Preferences::change for valid edits. Keep the standard entry available and restore it if the default is deleted.
- [ ] Run cargo test -p explorer settings. Verify the existing category and shortcut tests still pass. Commit the editor.

### 3. One-off selection

- [ ] Test a blank-area menu from apps/explorer/src/folder/context_menu.rs with a custom template. Check the created file and unchanged default.
- [ ] Add a bounded template chooser, retain normal actions, and document the interaction in both READMEs. Run cargo test --workspace --locked and cargo fmt --all -- --check. Commit the one-off selection and usage notes.
