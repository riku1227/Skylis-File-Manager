# New Item Names Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans for inline work. Steps use checkbox syntax for tracking.

**Goal:** Choose one of six presets or a single custom pattern independently for folders and text documents.

**Architecture:** Share a pure name generator between preview and worker. Store the last preset, the active mode and one custom pattern per item type. Keep invalid drafts local to each settings window.

**Tech Stack:** Rust, GPUI Fast, chrono, serde_json.

**Spec:** [New item names](../specs/2026-12-20-new-item-names-design.md)

## Global constraints

Keep existing names, .txt, inline rename and Escape behavior. Use local time once per operation, no directory scans, at most 1000 exclusive creates on the worker. Preserve version 1 and the 16 KiB settings limit.

## Review focus

1. A parent containing braces is literal.
2. A suffix can push a name beyond 255 UTF-16 units.
3. Invalid template data must not discard unrelated settings.
4. IME composition and typing digits must not trigger global settings shortcuts.
5. Switching to presets must preserve the custom pattern and vice versa.

### 1. Defaults and atomic creation

- [x] Test expansion with fixed local time, literal parent, invalid tokens, overflow, legacy settings, malformed configuration, and collision retries in apps/explorer/src/naming.rs, settings_data.rs and folder/name_operations.rs. Expect missing generator before implementation.
- [x] Register naming in main.rs. Introduce NewItem, Naming and candidate(kind, pattern, parent, time, n) returning Result<String, String>. Share validation with rename. Store JSON on one version 1 settings line. Reject oversized edits before committing changes.
- [x] Pass a snapshot from folder/name_editor.rs into the worker. Run cargo test -p explorer naming and cargo test -p explorer name_operations. Expect all cases to pass. Commit the default naming support.

### 2. Settings editor

- [x] Use the settings window fixture in apps/explorer/src/explorer.rs to check independent defaults, typing and IME isolation. Confirm the category is missing initially.
- [x] Add explorer/naming_panel.rs and integrate with explorer/settings_panel.rs. Use TextInput and Preferences::change for valid edits. Show choices and placeholders inline. Check preset examples, switching and retention using GPUI clicks.
- [x] Run cargo test -p explorer settings. Verify the existing category and shortcut tests still pass. Commit the editor.

### 3. Apply the selected pattern

- [x] Test that the ordinary text creation command applies the saved custom pattern and keeps the created item visible for editing.
- [x] Remove named pattern management from the development build and document the simplified controls in both READMEs. Verify migration, run cargo test --workspace --locked and cargo fmt --all -- --check.

### 4. One-time folder and text file names

- [x] Split the New folder command so the label and shortcut retain the default. Expand the arrow to choose a built-in preset by its actual output name, without changing preferences.
- [x] Probe candidate paths on a worker, freeze the displayed names and reject a collision at exclusive creation. Cover pointer, keyboard, narrow-window and collision behavior in tests.
- [x] Share the split command with New text document. Keep the .txt extension visible, create an empty file exclusively and test switching between the two lists without changing either default.
