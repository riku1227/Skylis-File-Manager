use crate::{
    settings_data::{Settings, ThemePreference},
    theme::ThemeMode,
};
use gpui::{Context, Entity, Global, Task};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

struct SaveSettings {
    value: Settings,
    revision: u64,
    done: Option<async_channel::Sender<()>>,
}
pub struct Preferences {
    pub value: Settings,
    /// Shared by all windows; mirrors the persisted setting for existing UI readers.
    pub show_hidden: bool,
    pub error: Option<String>,
    writable: bool,
    revision: u64,
    saved_revision: std::sync::Arc<std::sync::atomic::AtomicU64>,
    writer: async_channel::Sender<SaveSettings>,
    pending: async_channel::Receiver<SaveSettings>,
    _result: Task<()>,
    pub folder_integration: Option<crate::folder_integration::Status>,
    pub integration_busy: bool,
    pub permission_busy: bool,
    pub permission_message: Option<String>,
    permission_task: Option<Task<()>>,
    pub macos_finder_extension_state: crate::macos_finder_integration::ExtensionState,
    pub macos_finder_busy: bool,
    pub macos_finder_message: Option<String>,
    macos_finder_task: Option<Task<()>>,
    pub integration_error: Option<String>,
    #[cfg(windows)]
    integration_sender:
        async_channel::Sender<Option<(crate::folder_integration::Integration, bool)>>,
    #[cfg(windows)]
    _integration_result: Task<()>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext;
    #[gpui::test]
    fn quitting_immediately_after_disabling_tabs_flushes_latest_preference(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.background_executor.allow_parking();
        cx.background_executor
            .set_block_on_ticks(1_000_000..=1_000_000);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        cx.update(|cx| {
            let preferences =
                cx.new(|cx| Preferences::new_at((Settings::default(), None), path.clone(), cx));
            preferences.update(cx, |p, cx| {
                p.change(|s| s.restore_tabs = false, cx);
                p.set_show_hidden(true, cx);
                assert!(p.value.show_hidden && p.show_hidden);
            });
            cx.set_global(SharedPreferences(preferences));
            cx.shutdown();
        });
        let saved = Settings::decode(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(!saved.restore_tabs);
        assert!(saved.show_hidden);
    }
    #[test]
    fn atomic_save_replaces_prior_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.conf");
        let mut settings = Settings::default();
        save(&path, &settings).unwrap();
        settings.compact = true;
        save(&path, &settings).unwrap();
        assert_eq!(
            Settings::decode(&std::fs::read_to_string(&path).unwrap()).unwrap(),
            settings
        );
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn larger_toggle_cannot_replace_the_last_readable_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.conf");
        let mut settings = Settings::default();
        let root = if cfg!(windows) { "C:/" } else { "/" };
        // Two hex-encoded paths fill the file. A true -> false edit adds one byte.
        for prefix in ['a', 'b'] {
            settings
                .pinned_folders
                .push(format!("{root}{prefix}").into());
        }
        let limit = crate::settings_data::MAX_SETTINGS_BYTES;
        if !settings.encode().len().is_multiple_of(2) {
            settings.compact = true;
        }
        let padding = (limit - settings.encode().len()) / 2;
        for (i, path) in settings.pinned_folders.iter_mut().enumerate() {
            path.as_mut_os_string().push("x".repeat((padding + i) / 2));
        }
        assert_eq!(settings.encode().len(), limit);
        save(&path, &settings).unwrap();
        let before = settings.clone();
        settings.restore_tabs = false;
        assert!(save(&path, &settings).is_err());
        assert_eq!(
            Settings::decode(&std::fs::read_to_string(path).unwrap()).unwrap(),
            before
        );
    }
    #[gpui::test]
    fn unchanged_preferences_do_not_rewrite_another_process_settings(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.conf");
        let newer = Settings {
            restore_tabs: false,
            ..Default::default()
        };
        save(&path, &newer).unwrap();
        cx.update(|cx| {
            let preferences =
                cx.new(|cx| Preferences::new_at((Settings::default(), None), path.clone(), cx));
            cx.set_global(SharedPreferences(preferences));
            cx.shutdown();
        });
        assert_eq!(
            Settings::decode(&std::fs::read_to_string(path).unwrap()).unwrap(),
            newer
        );
    }
}
#[derive(Clone)]
pub struct SharedPreferences(pub Entity<Preferences>);
impl Global for SharedPreferences {}

impl From<ThemePreference> for ThemeMode {
    fn from(value: ThemePreference) -> Self {
        match value {
            ThemePreference::Light => Self::Light,
            ThemePreference::Dark => Self::Dark,
            ThemePreference::System => Self::System,
        }
    }
}
impl From<ThemeMode> for ThemePreference {
    fn from(value: ThemeMode) -> Self {
        match value {
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark => Self::Dark,
            ThemeMode::System => Self::System,
        }
    }
}

pub(crate) fn settings_path() -> PathBuf {
    #[cfg(windows)]
    let root = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(explorer_core::platform::home_dir);
    #[cfg(target_os = "macos")]
    let root = explorer_core::platform::home_dir().join("Library/Application Support");
    #[cfg(not(any(windows, target_os = "macos")))]
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| explorer_core::platform::home_dir().join(".config"));
    root.join("Skylis").join("settings.conf")
}

pub fn load() -> (Settings, Option<String>) {
    let result = (|| {
        let file = match std::fs::File::open(settings_path()) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(e) => return Err(e.to_string()),
        };
        let mut text = String::new();
        file.take(crate::settings_data::MAX_SETTINGS_BYTES as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        Settings::decode(&text)
    })();
    match result {
        Ok(v) => (v, None),
        Err(e) => (
            Settings::default(),
            Some(format!(
                "設定を読み込めなかったため既定値を使用中（元のファイルは保持）: {e}"
            )),
        ),
    }
}

fn save(path: &Path, value: &Settings) -> std::io::Result<()> {
    let text = value.encode();
    if text.len() > crate::settings_data::MAX_SETTINGS_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "設定の容量を超えました。ピン留めを減らすか、名前の書式を短くしてください",
        ));
    }
    crate::atomic_file::write_atomic(path, text.as_bytes())
}

impl Preferences {
    pub fn new(initial: (Settings, Option<String>), cx: &mut Context<Self>) -> Self {
        Self::new_at(initial, settings_path(), cx)
    }

    fn new_at(initial: (Settings, Option<String>), path: PathBuf, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::bounded::<SaveSettings>(1);
        let pending = rx.clone();
        let (result_tx, result_rx) = async_channel::bounded(1);
        let result_pending = result_rx.clone();
        let saved_revision = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let completed = saved_revision.clone();
        let spawned = std::thread::Builder::new()
            .name("settings-writer".into())
            .spawn(move || {
                while let Ok(mut value) = rx.recv_blocking() {
                    let mut waiters = Vec::new();
                    if let Some(done) = value.done.take() {
                        waiters.push(done);
                    }
                    while let Ok(mut latest) = rx.try_recv() {
                        if let Some(done) = latest.done.take() {
                            waiters.push(done);
                        }
                        value = latest;
                    }
                    let error = save(&path, &value.value)
                        .err()
                        .map(|e| format!("設定を保存できません: {e}"));
                    if error.is_none() {
                        completed.store(value.revision, std::sync::atomic::Ordering::Release);
                    }
                    let _ = result_pending.try_recv();
                    let _ = result_tx.try_send(error);
                    for done in waiters {
                        let _ = done.try_send(());
                    }
                }
            });
        let error = initial.1.or_else(|| spawned.err().map(|e| e.to_string()));
        let writable = error.is_none();
        cx.on_app_quit(|this, _| {
            let writer = this.writer.clone();
            let value = this.value.clone();
            let writable = this.writable
                && this
                    .saved_revision
                    .load(std::sync::atomic::Ordering::Acquire)
                    < this.revision;
            let revision = this.revision;
            async move {
                if writable {
                    let (done, received) = async_channel::bounded(1);
                    if writer
                        .send(SaveSettings {
                            value,
                            revision,
                            done: Some(done),
                        })
                        .await
                        .is_ok()
                    {
                        let _ = received.recv().await;
                    }
                }
            }
        })
        .detach();
        let result = cx.spawn(async move |this, cx| {
            while let Ok(error) = result_rx.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.error = error;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        #[cfg(windows)]
        let (integration_sender, integration_busy, integration_error, integration_result) = {
            let (integration_sender, integration_requests) =
                async_channel::bounded::<Option<(crate::folder_integration::Integration, bool)>>(1);
            let (integration_results, integration_receiver) = async_channel::bounded(1);
            let spawned = std::thread::Builder::new()
                .name("folder-integration".into())
                .spawn(move || {
                    while let Ok(request) = integration_requests.recv_blocking() {
                        let result = match request {
                            Some((kind, enabled)) => {
                                crate::folder_integration::set_enabled(kind, enabled)
                                    .and_then(|()| crate::folder_integration::query())
                            }
                            None => crate::folder_integration::query(),
                        };
                        let result = match result {
                            Ok(status) => (Some(status), None),
                            Err(error) => (crate::folder_integration::query().ok(), Some(error)),
                        };
                        if integration_results.send_blocking(result).is_err() {
                            break;
                        }
                    }
                });
            let integration_error = spawned.err().map(|e| e.to_string());
            let integration_busy = integration_error.is_none();
            if integration_busy {
                let _ = integration_sender.try_send(None);
            }
            let integration_result = cx.spawn(async move |this, cx| {
                while let Ok(result) = integration_receiver.recv().await {
                    if this
                        .update(cx, |this, cx| {
                            this.integration_busy = false;
                            this.folder_integration = result.0;
                            this.integration_error = result.1;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            (
                integration_sender,
                integration_busy,
                integration_error,
                integration_result,
            )
        };
        #[cfg(not(windows))]
        let (integration_busy, integration_error) = (false, None);
        // Keep a receiver only to replace the pending snapshot without growing the queue.
        let show_hidden = initial.0.show_hidden;
        Self {
            value: initial.0,
            show_hidden,
            error,
            writable,
            revision: 0,
            saved_revision,
            writer: tx,
            pending,
            _result: result,
            folder_integration: None,
            integration_busy,
            permission_busy: false,
            permission_message: None,
            permission_task: None,
            macos_finder_extension_state: crate::macos_finder_integration::ExtensionState::Unknown,
            macos_finder_busy: false,
            macos_finder_message: None,
            macos_finder_task: None,
            integration_error,
            #[cfg(windows)]
            integration_sender,
            #[cfg(windows)]
            _integration_result: integration_result,
        }
    }
    pub fn permission_action(
        &mut self,
        action: crate::macos_permissions::Action,
        cx: &mut Context<Self>,
    ) {
        if self.permission_busy {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        match std::thread::Builder::new()
            .name("macos-permission-action".into())
            .spawn(move || {
                let _ = tx.send_blocking(crate::macos_permissions::perform(action));
            }) {
            Err(error) => self.permission_message = Some(error.to_string()),
            Ok(_) => {
                self.permission_busy = true;
                self.permission_message = None;
                self.permission_task = Some(cx.spawn(async move |this, cx| {
                    let result = rx.recv().await;
                    let _ = this.update(cx, |this, cx| {
                        this.permission_busy = false;
                        this.permission_message = Some(match result {
                            Ok(Ok(message)) => message,
                            Ok(Err(error)) => error,
                            Err(error) => error.to_string(),
                        });
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }
    pub fn set_folder_integration(
        &mut self,
        kind: crate::folder_integration::Integration,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        {
            if self.integration_busy {
                return;
            }
            match self.integration_sender.try_send(Some((kind, enabled))) {
                Ok(()) => {
                    self.integration_busy = true;
                    self.integration_error = None;
                }
                Err(error) => self.integration_error = Some(error.to_string()),
            }
            cx.notify();
        }
        #[cfg(not(windows))]
        {
            let result = crate::folder_integration::set_enabled(kind, enabled)
                .and_then(|()| crate::folder_integration::query());
            match result {
                Ok(status) => {
                    self.folder_integration = Some(status);
                    self.integration_error = None;
                }
                Err(error) => {
                    self.folder_integration = crate::folder_integration::query().ok();
                    self.integration_error = Some(error);
                }
            }
            cx.notify();
        }
    }

    pub fn refresh_macos_finder_extension(&mut self, cx: &mut Context<Self>) {
        if self.macos_finder_busy {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        match std::thread::Builder::new()
            .name("macos-finder-query".into())
            .spawn(move || {
                let _ = tx.send_blocking(crate::macos_finder_integration::query_extension_state());
            }) {
            Err(error) => self.macos_finder_message = Some(error.to_string()),
            Ok(_) => {
                self.macos_finder_busy = true;
                self.macos_finder_task = Some(cx.spawn(async move |this, cx| {
                    let result = rx.recv().await;
                    let _ = this.update(cx, |this, cx| {
                        this.macos_finder_busy = false;
                        match result {
                            Ok(state) => this.macos_finder_extension_state = state,
                            Err(error) => {
                                this.macos_finder_extension_state =
                                    crate::macos_finder_integration::ExtensionState::Unknown;
                                this.macos_finder_message = Some(error.to_string());
                            }
                        }
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }

    pub fn set_macos_finder_extension(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.macos_finder_busy {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        match std::thread::Builder::new()
            .name("macos-finder-toggle".into())
            .spawn(move || {
                let _ = tx.send_blocking(crate::macos_finder_integration::set_extension_enabled(
                    enabled,
                ));
            }) {
            Err(error) => self.macos_finder_message = Some(error.to_string()),
            Ok(_) => {
                self.macos_finder_busy = true;
                self.macos_finder_message = None;
                self.macos_finder_task = Some(cx.spawn(async move |this, cx| {
                    let result = rx.recv().await;
                    let _ = this.update(cx, |this, cx| {
                        this.macos_finder_busy = false;
                        match result {
                            Ok(Ok(state)) => {
                                this.macos_finder_extension_state = state;
                                this.macos_finder_message = Some(
                                    crate::macos_finder_integration::toggle_result_message(
                                        enabled, state,
                                    )
                                    .into(),
                                );
                            }
                            Ok(Err(error)) => this.macos_finder_message = Some(error),
                            Err(error) => this.macos_finder_message = Some(error.to_string()),
                        }
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }

    pub fn open_macos_finder_settings(&mut self, automation: bool, cx: &mut Context<Self>) {
        if self.macos_finder_busy {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        match std::thread::Builder::new()
            .name("macos-finder-settings".into())
            .spawn(move || {
                let res = if automation {
                    crate::macos_finder_integration::open_automation_settings()
                } else {
                    crate::macos_finder_integration::open_login_items_settings()
                };
                let _ = tx.send_blocking(res);
            }) {
            Err(error) => self.macos_finder_message = Some(error.to_string()),
            Ok(_) => {
                self.macos_finder_busy = true;
                self.macos_finder_message = None;
                self.macos_finder_task = Some(cx.spawn(async move |this, cx| {
                    let result = rx.recv().await;
                    let _ = this.update(cx, |this, cx| {
                        this.macos_finder_busy = false;
                        this.macos_finder_message = Some(match result {
                            Ok(Ok(message)) => message,
                            Ok(Err(error)) => error,
                            Err(error) => error.to_string(),
                        });
                        cx.notify();
                    });
                }));
            }
        }
        cx.notify();
    }

    pub fn toggle_macos_close_finder_on_switch(&mut self, cx: &mut Context<Self>) {
        self.change(
            |s| s.macos_close_finder_on_switch = !s.macos_close_finder_on_switch,
            cx,
        );
    }

    pub fn set_show_hidden(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.change(|s| s.show_hidden = enabled, cx);
    }

    pub fn change(&mut self, edit: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let before = self.value.clone();
        edit(&mut self.value);
        self.show_hidden = self.value.show_hidden;
        if self.value == before {
            return;
        }
        self.revision += 1;
        if before.restore_tabs && !self.value.restore_tabs {
            crate::session::restoration_disabled(cx);
        }
        if self.writable {
            let mut done = None;
            if self.writer.is_full() {
                if let Ok(evicted) = self.pending.try_recv() {
                    done = evicted.done;
                }
            }
            if let Err(e) = self.writer.try_send(SaveSettings {
                value: self.value.clone(),
                revision: self.revision,
                done,
            }) {
                self.error = Some(format!("設定を保存できません: {e}"));
            }
        }
        cx.notify();
    }
}
