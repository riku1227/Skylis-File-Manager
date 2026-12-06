# Codebase Audit & Refactoring Summary (2026-12)

全 107 ファイル（約 48,450 行）を対象に、4 つの専門領域（コア・I/O / UI アーキテクチャ / メディア・描画性能 / プラットフォーム・FFI）でコードベース全体を横断精査し、**Phase 1（安定性・メモリ安全性）→ Phase 2（パフォーマンス）→ Phase 3（保守性・軽量化）** の 3 段階で修正・リファクタリングを実施した記録です。

---

## Phase 1: 安定性・メモリ安全性・バグ修正

### 1. メディア・アイコン・Quick Look (`fix(media)`)
- **GPU テクスチャ（VRAM）リーク修正** (`apps/explorer/src/media.rs`, `apps/explorer/src/shell_icons.rs`, `apps/explorer/src/folder/media_view.rs`, `apps/explorer/src/folder/preview_window.rs`, `apps/explorer/src/explorer/tab_motion.rs`)
  - GPUI の `RenderImage` には `Drop` 実装がなく、`HashMap` から eviction / 置換しても GPU 側 `sprite_atlas` から解放されていなかったため、置換・evict された古い `Arc<RenderImage>` に対して `cx.drop_image(old, None)` を呼ぶように修正。
  - 表示中ビュー（`FolderView::inspector_image` / `PreviewWindow::displayed` / `TabFace.image`）がキャッシュ外で保持中の `Arc<RenderImage>` を早まって `drop_image` しないよう、`Arc::strong_count > 1` の画像は `pending_drops` へ保留し、最後の参照が外れたタイミングおよびビュー側解放時に安全に `cx.drop_image` する遅延解放を導入。
  - `ShellIcons::new` でワーカースレッド起動に失敗した際にキューを `closed = true` にして空振りを防止。
- **macOS Quick Look レスポンダーチェーン修復** (`apps/explorer/src/media/quicklook.m`)
  - `closeActive()` で `owner` から `nextResponder` チェーンを辿って `controller` の直前ノードを安全にバイパスするよう修正（間に別レスポンダーが挿入されてもチェーンが断絶しない）。

### 2. UI 層の状態不整合・パニック修正 (`fix(ui)`)
- **空タブ時 `Explorer::focus_handle` パニック防止** (`apps/explorer/src/explorer.rs`, `explorer/tabs.rs`, `explorer/activity.rs`, `explorer/settings_panel.rs`)
  - `Explorer` に `fallback_focus: FocusHandle` を追加し、`merge_windows` で `other.tabs` が空になった後も範囲外アクセスしないように修正。`close_settings` / `activity.rs` も安全参照へ統一。
- **タブ切替・設定画面遷移クリーンアップの統一** (`explorer.rs`, `explorer/tabs.rs`, `folder.rs`)
  - `FolderView::deactivate_for_switch` に離脱時クリーンアップを集約し、`switch` / `accept_tab` / `finish_tab_drag_with_hit_test` の全経路で旧アクティブタブに対して確実に適用（`quicklook_sync_path` の短絡評価残留を防止し、`marquee.bounds` も維持）。`OpenSettings` / `OpenPermissions` も `open_settings` に統合。
- **エラーバナー消去・フォーカス強奪防止・細かな UI バグ修正** (`explorer.rs`, `folder.rs`, `folder/media_view.rs`, `folder/name_editor.rs`, `folder/name_operations.rs`)
  - `Explorer::tab_error` バナーに閉じるボタンを追加し、タブ切替時にもクリア。
  - `create_new_item` にナビゲーション世代チェックを追加し、`begin_pending_rename` で非アクティブタブ・入力欄フォーカス中のフォーカス強奪を防止。
  - フィルターのみ適用 0 件時の空状態表示を `self.search_active()` に修正。
  - macOS APFS の大文字小文字のみリネーム（`foo.txt` → `FOO.txt`）を、`AlreadyExists` ＋同一親＋case-fold 名一致＋同一 `(dev, ino)` の条件付きで `libc::rename` へフォールバック（別ハードリンク衝突は引き続きエラーとして保護）。
  - `icon_button` の暗黙 `"テーマ切替"` フォールバックを廃止し、ピン解除ボタン ID を `("unpin", i)` で一意化。
  - インスペクタ用に `inspector_scope: MediaScope` を分離し、プレビュー開閉やマーキー操作での巻き添えキャンセルを防止。

### 3. コア・I/O・ワーカー堅牢化 (`fix(core)`)
- **リースパス正規化** (`apps/explorer/src/operation_center/leases.rs`): `Component::CurDir` をスキップし、Windows `VerbatimUNC` 正規化を `OsString` で明示構築（ユニットテスト追加）。
- **シンボリックリンク転送＆macOS バッチ転送** (`apps/explorer/src/file_operations.rs`): リンクは親ディレクトリのみ `canonicalize` して壊れたリンクやディレクトリリンクの転送を可能にしつつ、Windows のリパースポイント判定を name-surrogate ビット（`0x2000_0000`）限定として OneDrive 等のクラウドフォルダーを通常フォルダーとして安全に検証。macOS `Automatic` 転送を `Copy`/`Move` バッチにまとめてバッチ間でキャンセル確認。
- **ワーカー保護・スターベーション解消・TOCTOU 検証統一** (`size_service.rs`, `name_search.rs`, `directory_watch.rs`, `crates/explorer-core/src/archive/mod.rs`)
  - `size_service` に `catch_unwind` とキャンセル監視付き送信 `deliver` を導入し、Windows の `RECALL_ON_OPEN`/`RECALL_ON_DATA_ACCESS` チェック追加、macOS のクラウド判定で `/System/Volumes/Data` ファームリンク除去・大文字小文字非区別比較・`HOME` 未設定時フォールバックを実装。
  - `DrainBudget` の非アクティブ先頭キーによる永久スターベーションを解消（テスト追加）し、`name_search.rs` / `directory_watch.rs` の `.lock().unwrap()` をポイズニング耐性のある `unwrap_or_else(PoisonError::into_inner)` へ統一。
  - `archive::extract` 完了後の再検証を `fs::symlink_metadata` + `check_not_redirect` + `!is_link` の共通ヘルパー `verify_source_unchanged` に統一。

### 4. プラットフォーム・FFI 安全性 (`fix(platform)`)
- **C++ / COM / Win32 / ObjC 境界保護** (`shell_handoff/windows.cpp`, `shell_handoff.rs`, `native_shell/{properties,windows}.rs`, `macos_volumes.{rs,m}`)
  - `windows.cpp` の全 `extern "C"`・COM メソッドを `try / catch (...)` で保護し、`CallBudget lifetime` を `try` 外に配置して例外時の COM 解放までウォッチドッグを維持。`process_identity` の 128 KiB スタック配列を `std::vector<wchar_t>` へ変更。
  - `WM_NCCREATE` に NULL ガード、`window_proc` / `collect` / `on_volume_event` に `catch_unwind`、`ScanCoordinator::run` に `RunningGuard`、`SkylisVolumeObserver` に型検証と `@autoreleasepool` / `@try/@catch` を追加。
- **既定アプリ起動・クラッシュレポート・レジストリ復元** (`crates/explorer-core/src/platform.rs`, `platform/windows_photos.rs`, `crash_report.rs`, `folder_integration.rs`)
  - macOS は相対パスの絶対パス化 + `"/usr/bin/open"` + `"--"` + `.status()` 回収、Linux は絶対パス化 + バックグラウンド回収スレッドでゾンビ化とワーカー閉塞を両立回避。Windows `shell_open` / `windows_photos` に内部 NUL チェック追加。
  - `crash_report::save` に `thread_local!` 再入ガードを追加。
  - `folder_integration.rs` の TxR 競合時（`RegOpenKeyTransactedW` / `RegQueryInfoKeyW` / `RegDeleteKeyTransactedW` / `CommitTransaction`）に `Ok(false)` を返して復元全体を継続。

---

## Phase 2: パフォーマンス改善

### 1. UI レンダリング・イベント最適化 (`perf(ui)`)
- `Explorer` の全タブ無条件 `cx.observe` を独立イベント `TabMetaChanged` 購読へ切り替え、`folder/watch.rs` の権限ステータス変化も含めて通知しつつ、`last_window_title` キャッシュにより毎フレームの OS タイトル更新とウィンドウクローム再描画ストームを解消。
- `FolderView::render` の macOS `quicklook::close` 毎フレーム呼び出しを除去しつつ、`preview_open == true` 時のネイティブ閉鎖検知および選択なし（`selected_entry() == None`）時の閉鎖を維持。
- `render_rows` の `Entry` クローン削減、`on_mouse_up` の不要 `cx.notify()` 削減、`PreviewWindow` の `set_frame_rate_limit` 差分適用。
- マーキー選択（`folder/marquee.rs`）: `Rc<Cell<bool>>` による非ドラッグ時ショートサーキット、`Mode::Replace` の不要 `BTreeSet` クローン削除、5 回の `paint_quad` を border 付き単一 `quad` へ統合。
- 配下検索（`folder/name_search.rs`）: 16ms の常時ポーリングを `poll_fn` によるイベント駆動待機へ移行し、`DrainGuard`（RAII）と早期リターン時の `drain_charge` により全終了・キャンセル経路で `DrainBudget::ready` の stale key 残留を防止。

### 2. メディア・アイコン性能最適化 (`perf(media)`)
- `MediaCache` に `recency: BTreeMap<u64, Key>`（$O(\log N)$ LRU）と `by_path: HashMap<PathBuf, Vec<Key>>`（$O(1)$ 副次インデックス）を導入し、`!cached.complete` 時の `cached_thumbnail` フォールバックも有効化。
- Windows サムネイルの二重 BGRA↔RGBA スワップを `render_image_bgra` でゼロ化。
- `shell_icons.rs` の Windows アイコン抽出を in-place `composite_to_bgra`（`Vec` 確保 3 回 → 1 回）と RAII GDI ガード化。

### 3. コア・アーカイブ・ファイル操作・OS API 最適化 (`perf(core)`)
- **アーカイブ**: `Work` に 256 KiB 再利用バッファを保持、`zip::preflight` に 64 KiB `BufReader` 適用、Windows `apply_zone` のボリューム機能確認・`sync_all()`・リードバック検証をステージルート初回 1 回に集約（2 ファイル目以降も `check_regular` による全祖先＋末端の転送・通常ファイル検査を維持）。
- **名前検索**: `depth == 1` の軽量パス化と `de.path()` 二重確保の解消。
- **ファイル操作**: `prepare` の重複・親子除外を $O(N^2)$ から `HashSet` + `ancestors()` の $O(N \cdot \text{depth})$ へ改善。バッチ内キャッシュ付き `volume::Resolver` と `recycle::RecyclePrecheck` を導入。
- **Windows 統合**: `folder_integration.rs` の `RegFlushKey` を個別 write ごとから永続化バリア単位（キー作成前の `KEY_PENDING` 保存後、関連付け書換前の全バックアップ保存後、および `install`/`restore` の復元・削除境界）へ集約し、`HKEY_CURRENT_USER`（`NTUSER.DAT`）と `HKCU\Software\Classes`（`UsrClass.dat`）の両ハイブをフラッシュ。`shell_handoff/windows.cpp` で TOCTOU 二重検証契約を維持しつつ `TabChecker` の UIA COM オブジェクト再利用と短絡評価を導入。

---

## Phase 3: 軽量化・保守性向上

- **原子ファイル保存の共通化と `settings.rs` 整理** (`refactor(storage)`)
  - `apps/explorer/src/atomic_file.rs` に PID + `AtomicU64` 一時ファイル・`sync_all`・原子置換・失敗時クリーンアップを統合（ユニットテスト 3 件追加）。
  - `settings-writer` のコアレス時に `done` 送信端を `Vec` 集約し、終了時フラッシュの早期ドロップレースを解消。
  - Windows 専用 `"folder-integration"` 常駐スレッドを `#[cfg(windows)]` 限定とし、非 Windows での無駄なスレッド生成とテスト非決定性を解消。
- **`FolderView` モジュール分割と軽量化** (`refactor(ui)`)
  - 死蔵フィールド `title_dirty` を削除し、`pin_remove_focus` を `pin_remove_focus_handle`（`.get(...)` フォールバック＋縮小回避）で安全化。
  - `folder.rs` から `toolbar.rs` / `sidebar.rs` / `inspector.rs` を切り出し、`folder.rs` 本体を約 765 行スリム化（3,632 行 → 2,866 行）。
- **ビルド設定・プラットフォーム整合・警告解消** (`chore(build)`)
  - `apps/explorer/Cargo.toml` の `raw-window-handle` 重複記述を統合、`crates/explorer-core/src/platform/macos_volumes.rs::drives()` を `classify_volume()` と整合させ、Linux ビルド時の `dead_code` 警告をゼロ化。

---

## 検証結果と Windows / macOS 実機確認ポイント

### Linux 環境での自動検証
- `cargo fmt --all -- --check`: **PASS**
- `cargo check --workspace --bins --tests --locked`: **PASS（警告 0 件）**
- `cargo test -p explorer-core --locked`: **59 passed / 0 failed**
- `cargo test -p explorer --locked`: **348 passed / 3 failed（Linux 非対応 OS 機能テストのみ）/ 1 ignored**（レビュー指摘対応の新規ユニットテスト 10 件を追加・通過）

### Windows / macOS 実機・CI で確認したい項目
1. **Windows CI**: `cargo +stable test --workspace --locked`、`cargo +stable build --release --locked -p explorer`、`cargo +stable deny --locked check licenses sources bans` がすべてグリーンであること（`operation_center::tests::native_transfer_waits_in_a_bounded_fifo` のワーカースレッド起動同期も修正済み）。
2. **Windows 動作**: ZIP/7z 展開（Zone.Identifier 付与含む）、OneDrive 等クラウドフォルダーを含むコピー/移動/ゴミ箱削除、フォルダー統合の有効化/復元（`NTUSER.DAT` + `UsrClass.dat` フラッシュ）、シェルハンドオフ、ネイティブアイコン・サムネイル表示。
3. **macOS 動作**: `navigation_render_avoids_pinned_and_missing_path_lookups` を含む全テスト通過、Quick Look の開閉・選択追従・選択解除時閉鎖・パネル側からの閉鎖検知、APFS での大文字小文字のみリネーム（`foo.txt` → `FOO.txt`）、ボリュームマウント/イジェクト通知、Finder 自動転送。

---

## 今後の推奨フォローアップ（本 PR では意図的に分離）

- **Windows 依存クレートのバージョン統合**: 現在 `Cargo.lock` 上で `windows-sys`（`0.48.0` / `0.59.0` / `0.61.2`）と `windows`（`0.57.0` / `0.61.3` / `0.62.2`）が各 3 バージョン並存しています。API 破壊的変更を伴うため、Windows 実機環境で `windows-sys` を `0.61`、`windows` / `windows-core` を `0.62` へ揃える別 PR での対応を推奨します。
- **`MediaCache` と `ShellIcons` の共通キャッシュ基盤化**、**Win32 RAII (`OleApartment` / `RegKey` / `wide_checked`) の共通モジュール化**、**`macos_volumes.rs` の `volumes/{mod,macos,windows}.rs` への再編**。
