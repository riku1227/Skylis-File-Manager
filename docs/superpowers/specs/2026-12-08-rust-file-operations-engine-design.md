# Skylis-File-Manager Rust製高速ファイル操作システム設計書（v2）

- **対象リポジトリ**: `riku1227/Skylis-File-Manager`（ベースコミット `4affb86`）
- **作成日**: 2026-12-08
- **ステータス**: 設計レビュー（Codex CLI / GPT-6.2-Astra High）反映済み・段階実装対象

## 1. 背景と目的

現行のファイル操作（コピー・移動・削除）は `OperationCenter` の転送レーン経由で OS 標準 API（Windows は COM `IFileOperation`、macOS は `/usr/bin/osascript` 経由で Finder）に委譲されている。これには以下の課題がある。

- **Windows (`IFileOperation`)**: `UpdateProgress` が相対値のみのため実バイト数・転送速度・ETA を取得できず、衝突・ロック確認は OS ダイアログに委ねられる。さらに有効 `HWND`（`NativeOwner`）依存により転送中のウィンドウ閉鎖やタブ分離が制限される。
- **macOS (`osascript` + Finder)**: 進捗が `Indeterminate` 固定、アプリからのキャンセル不可、Automation 権限必須、置換選択不可、完全削除未対応。
- **Linux**: コピー・移動・削除・リネームすべて未対応。
- **共通**: `JobStatus::Paused` は enum とラベルのみで未実装、`ProgressMeasure::Measured` の速度・ETA も UI 未描画。

本設計では、UI・Shell COM 非依存の Rust 製ファイル操作エンジン（`JobBackend::Builtin`）を `crates/explorer-core::transfer` として導入し、Windows / macOS では設定オプション `Settings::use_legacy_os_io`（デフォルト `false`）で旧来の OS 標準 I/O（`JobBackend::OsDelegated`）へいつでも切り替えられるデュアルバックエンド構成を定義する。

## 2. 設計原則とデュアルバックエンド境界

### 2.1 段階的既定化と操作別能力表
コピー・移動・完全削除を一括でいきなり既定化せず、**OS × 操作種別ごとの能力表（`TransferCapabilities`）** に基づいて段階的に導入・既定化する。

| 操作 | `use_legacy_os_io = false`（既定） | `use_legacy_os_io = true`（Windows/macOS） | 備考 |
| :--- | :--- | :--- | :--- |
| コピー / 移動 | `JobBackend::Builtin` | `JobBackend::OsDelegated` | Linux はトグル非表示で常に `Builtin` |
| 完全削除 (`DeleteKind::Permanent`) | `JobBackend::Builtin`（確認プロンプト必須） | Windows: `OsDelegated` / macOS: 未対応 | macOS の `delete()` 分岐を必ず分離する |
| ゴミ箱移動 (`DeleteKind::Recycle`) | **常に `JobBackend::OsDelegated`** | **常に `JobBackend::OsDelegated`** | Windows `$Recycle.Bin` 3層防御・macOS `macos_trash.m` を維持。Linux は未対応を明示 |

### 2.2 クレート境界
- **`crates/explorer-core`**: GPUI 型および Shell COM に非依存を維持。`crates/explorer-core/src/transfer/` に型付き要求、制御ゲート、プロンプト調停契約、進捗・速度計測、OS 低レイヤ転送コアを配置する。
  - `archive::paths::rename_no_replace` の排他公開ロジックは共通部品として再利用できるが、アーカイブ固有の厳格な名前制限や cloud hydration 方針は通常コピーへ混入させない。
- **`apps/explorer`**: 設定管理・単一プロンプト UI・`OperationCenter` 調停・既存の `OsDelegated`（Windows `IFileOperation` / macOS `osascript` & `macos_trash.m`）を担当する。

### 2.3 ユーザーに見える仕様差
- **Windows**: `Builtin` では Shell の `FOFX_ADDUNDORECORD`（Explorer 側 Ctrl+Z Undo 履歴）は記録されない。
- **macOS**: `Builtin` では Finder Automation 権限は不要になる一方、Skylis プロセス自身の TCC / ファイルアクセス権限が必要となる。

## 3. データ安全性・状態遷移・クラッシュ保証

### 3.1 排他公開を既定とする衝突・マージ規則
- **初回の公開および通常 Move は必ず排他（非上書き）**で行う。
  - Windows: `MoveFileExW(..., 0)`（または置換フラグなしの `FileRenameInfoEx`）
  - macOS: `renameatx_np(..., RENAME_EXCL)`
  - Linux: `renameat2(..., RENAME_NOREPLACE)`（`EOPNOTSUPP` / `ENOSYS` 環境向けフォールバック付き）
- `AlreadyExists` 発生時のみ競合解決プロンプトへ遷移する。
  - `KeepBoth`: 連番候補名を排他作成で試行。
  - `Replace`: ユーザーが承認した対象・種別・範囲に限り実行。確認待機中に対象が差し替わった場合は再判定する。
- **既存ディレクトリへのマージ**:
  - 既存宛先ディレクトリへマージする際、**宛先ディレクトリの ACL / mode / mtime は元ディレクトリの属性で上書きしない**。
  - 元ディレクトリの属性（mtime / xattr / Read-Only）を復元するのは、当該ジョブが新規作成したディレクトリのみとする。

### 3.2 越境 Move の 4 段階状態遷移（移動元削除の厳格条件）
単なる「子エラーなし」だけで移動元を削除せず、項目・ディレクトリごとに以下の到達状態を厳格に区別する。

| 到達状態 | 許可する操作と保証 |
| :--- | :--- |
| 1. 一時出力へ書込完了 | 移動元を完全保持。必須メタデータ・競合承認・（有効時は）宛先再読検証が完了するまで公開しない |
| 2. 宛先を公開済み | 公開済みとして記録。これ以降の Cancel や元削除失敗は「宛先あり・元あり」の部分結果（`CompletedWithIssues` / `Aborted`）として報告 |
| 3. 元の同一性・未変更を確認済み | その元エントリ単体のみ削除を許可。同一性・未変更を保証できない共有や競合（コピー中の差し替え等）では元を残して issue 記録 |
| 4. ディレクトリ列挙が正常完了し全子が確定 | 元の同一ディレクトリに対する**空ディレクトリ削除**のみ実行。新規の子が残っていれば失敗として残す |

OS ごとに「カーネルが排他できる範囲（例：Windows の共有モード制御）」と「変更検出に留まる範囲（POSIX の `fstatat` → `unlinkat` 間）」を明確に区別し、保証できる範囲を超えて移動元を削除しない。

### 3.3 リンク境界防御・途中委譲禁止・クラッシュモデル
- **リンク境界防御**: 元・宛先の双方で親 FD/ハンドル基準の走査・作成・公開・削除を基本とし、パス再解決が入る箇所（例：`CopyFile2`）の保証境界を明示する。再帰削除は既定でマウント境界を越えない。リンク境界違反プロンプトに `ApplyToAll` は許可しない。
- **途中からの OS 委譲禁止**: `OsDelegated` へのフォールバック（Windows UAC 昇格等）は**副作用を起こす前の操作単位**に限定する。ジョブ途中で `ACCESS_DENIED` 等に遭遇した場合は部分結果を確定して転送レーンを解放する（既公開項目の二重実行および単一転送レーンでの自己デッドロックを防止）。
- **クラッシュ保証の分離**: 「プロセス強制終了」「OS / 電源断」「共有切断」を分けて規定する。Windows では `FlushFileBuffers` の後にタイムスタンプや属性を変更しない順序を徹底する。起動時に名前パターン一致だけで残存 `.tmp` を掃除する処理は禁止し、ジョブ所有のステージング出力のみ管理する。

## 4. パイプライン・制御状態機械・リソース上限

### 4.1 基準実装から並列化への段階構成
- **基準実装（Step 2〜4）**: 逐次 DFS・**1 ワーカー**でデータ安全性とエッジケースを完全に固める。
- **並列化（Step 5・実測ゲート後）**: Producer（Walker）→ Bounded Work Queue → Worker Pool → Post-Order Directory Finalizer（`DirBarrier`）へ拡張する際、以下の不変条件を満たす。
  - ディレクトリ衝突はサブツリー単位の未解決状態とし、方針確定後に子を投入する。
  - UI プロンプト応答と Cancel の配送は、データキューやワーカーの空きに依存させない。
  - `DirBarrier` は子登録を enqueue **前**、完了通知を子自身の属性設定・削除結果確定 **後** に行い、投入失敗・列挙失敗・Skip・Cancel・panic でも登録を必ず 1 回返却する。センチネルは「列挙終了」のみを表し、「列挙成功」は別フラグで管理する。
  - キュー件数だけでなく「パス総バイト数・未完親数・未解決競合数・開いた FD 数・未回収 I/O 数・バッファ総量」を上限管理し、単一要求サイズがプール総上限を超えない不変条件を置く。

### 4.2 単一プロンプト調停と Pause / Cancel 優先順位
`OperationCenter` の `Record.prompt` は 1 枠であり `install_prompt`（`operation_center.rs:574`）は `Running` 以外を拒否、`respond`（`L611`）は無条件で `Running` に戻す構造である。これと整合させるため以下を定義する。

- **単一プロンプト調停器（`PromptArbiter`）**: ジョブ内で UI へ出す確認を常に 1 件に直列化し、`ApplyToAll` は同一ジョブ・同一競合種別・許可操作に限定（通常上書きの承認を EFS 復号・属性喪失・完全削除・リンク境界へ流用しない）。
- **Pause 状態の分離**: `PauseRequested`（停止要求済み）と `PausedAtSafePoint`（新規 I/O 停止・安全点到達済み）を区別し、確認待ち中に Pause が押された場合は `respond()` 後に `Running` ではなく `Paused` へ遷移させる。
- **Cancel 最優先と安全な終了**: Cancel は Pause と確認待ちに優先して全待機を一斉起床させる。ただし **全子ワーカーと未完了 I/O の回収完了後にのみ** `terminal` を送信して `PathLease` を解放する。UI スレッドでの join、ロック・バッファを保持したままのプロンプト待ち、FFI コールバックからの unwind を禁止する。

## 5. Windows / macOS / Linux 低レイヤ I/O 仕様

### 5.1 Windows (`crates/explorer-core/src/transfer/platform/windows.rs`)
- **基準コピー経路（Step 2〜4）**: `CopyFile2` を採用。
  - 既存宛先に `HIDDEN` / `READONLY` があると `ERROR_ACCESS_DENIED` になり得るため、事前に `HIDDEN` な `.tmp` を作らず `CopyFile2` 自身に排他作成させる。最終公開名に `HIDDEN` / `TEMPORARY` を残さず、`CopyFile2` が保持する ADS は二重列挙しない。
  - キャンセルは `pProgressRoutine` コールバックが共有 `CancelToken` を読んで `COPYFILE2_PROGRESS_CANCEL` を返す安全構成とする。
- **名前空間・メタデータ・クラウド**:
  - `\\?\` 拡張長パスは Win32 ファイル API 専用とし、Shell parsing name と分離。UTF-16 は lossy 変換しない。
  - EFS（`FILE_ATTRIBUTE_ENCRYPTED`）の平文化は明示同意後に限定し、同意前に平文 `.tmp` を作らない。
  - Cloud Files は `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS` だけでなく、現行 `windows_reparse_tag` の name-surrogate / cloud tag 分類と placeholder state 照会を継承する。
- **実測ゲート後の高速化候補（Step 5）**:
  - ReFS Block Cloning（Win11 24H2+ `CopyFile2` と実測比較後、必要なら `FSCTL_GET_INTEGRITY_INFORMATION` + `FSCTL_SET_INTEGRITY_INFORMATION` 同期＋元 EOF 内クラスタ整列範囲のみ 4 GiB 未満チャンクで clone＋端数通常コピー）。
  - Overlapped `NO_BUFFERING` + IOCP（元・先双方の論理セクタ整列＋端数実書込＋`CancelIoEx` 完了回収保証）。
  - `FileDispositionInfoEx`（機能非対応時のみ同等の安全レベルでフォールバック）、`FindFirstFileExW(FindExInfoBasic | FIND_FIRST_EX_LARGE_FETCH)`、Restart Manager（`rstrtmgr.dll` 動的ロード）。

### 5.2 macOS (`crates/explorer-core/src/transfer/platform/macos.rs`)
- **基準コピー・列挙経路（Step 2〜4）**:
  - コピーは `fcopyfile(3)` を基準とし、入口で通常ファイルとシンボリックリンクを分離。コールバックで `COPYFILE_QUIT`（中断・`.tmp` 削除）と `COPYFILE_SKIP`（エラーなしで打ち切り得る）を厳格に区別し、不完全ファイルの公開を防ぐ。
  - ディレクトリ列挙の初版は `readdir` + `fstatat` で堅実に実装する。
  - `UF_IMMUTABLE` / `UF_COMPRESSED` は個別制御、`SF_DATALESS` は列挙・open・読出・検証の全段で検出して意図しないダウンロードを防ぐ。
- **APFS CoW クローン（Step 3〜5）**:
  - `clonefileat` / `fclonefileat`（`CLONE_NOFOLLOW | CLONE_NOOWNERCOPY`）は宛先が存在すると必ず `EEXIST` で失敗するため、同一ボリューム内の専用ステージングディレクトリ内の未作成名へ clone してから排他公開する。`EEXIST`（競合）、`EXDEV`/`ENOTSUP`（方式変更）、`ENOSPC`/`EACCES`（利用者エラー）を分離する。
- **Case-only rename**:
  - `(st_dev, st_ino)` 一致のみで別ハードリンクを誤認しないよう Unicode 正規化・大小文字比較・親一致を検証し、現行 `name_operations.rs:125` の単一 rename 優先を維持する。
- **実測ゲート後の高速化候補（Step 5）**:
  - `getattrlistbulk(2)`（`attrlist.commonattr = ATTR_CMN_NAME | ATTR_CMN_RETURNED_ATTRS`、`options = FSOPT_PACK_INVAL_ATTRS`。同一 FD での `readdir` 混用を禁止）。
  - `pread`/`pwrite` + `F_NOCACHE` / `F_PREALLOCATE`（`F_ALLOCATEALL` の明示と sparse 除外）＋メタデータのみ `fcopyfile(..., COPYFILE_METADATA)`。

### 5.3 Linux (`crates/explorer-core/src/transfer/platform/unix.rs`)
- `copy_file_range` / ストリーミングコピー、`renameat2(RENAME_NOREPLACE)`（`EOPNOTSUPP` / `ENOSYS` 時は `O_CREAT | O_EXCL` 等の安全なフォールバック）、`openat` + `O_NOFOLLOW` / `openat2(RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS)` を提供する。

### 5.4 整合性検証（Step 5）
- 「Read → Hash → Write」は宛先破損を検出できないため採用しない。検証モードは**公開前の宛先再読＋比較**とし、検証対象（本体データ / ADS / resource fork）と CoW・SMB offload・クラウドでのコストを明示する。

## 6. `Skylis-File-Manager` 既存コードベース統合仕様

| 対象ファイル | 統合内容 |
| :--- | :--- |
| `apps/explorer/src/file_operations.rs` / `operation_center/transfer.rs` | 受付時に `(OperationKind, JobBackend, JobCapabilities)` を 1 回で決定し UI と実行で共有。macOS の `delete()` が `kind` を無視して `macos_trash` へ落ちる分岐を必ず分離し、Windows `recycle_silently` の回収不能項目再確認を維持 |
| `apps/explorer/src/file_operations/volume.rs` | `TransferKind::Automatic` の論理ボリューム判定（親ごと・不明は Copy・混在は `CopyAndMove`）を維持。物理ディスク情報は Step 5 以降の性能ヒント専用 |
| `apps/explorer/src/explorer.rs` / `tabs.rs` / `folder.rs` | `last && operations_pending(cx)` と `request_quit` の終了契約を維持し、発行元タブ閉鎖時は残存窓へプロンプトを委譲。macOS `eject_volume` 待機とアクティブ転送のボリューム使用状態を調停 |
| `apps/explorer/src/folder/transfers.rs` | `TransferOutcome` と `cut_sequence_to_clear` 契約を維持。`FileTransferCompleted` に変更された宛先サブツリーと消えた可能性のある元を上限付きで通知 |
| `apps/explorer/src/operation_center/model.rs` / `activity.rs` | `JobProgress::normalized` が Skip を完了量に含めるため、速度は「実転送バイト数 / Pause 除外のアクティブ経過時間」で別計測し、`activity.rs` に速度・ETA・Pause/Resume UI を接続 |
| `apps/explorer/src/directory_watch.rs` | 名前パターン `.skylis-copy-*.tmp` 一律無視は採用せず、自前所有の一時出力のみ抑制（rename 両端・空パス・エラー・再走査通知は通す） |
| `apps/explorer/src/settings_data.rs` / `settings_panel.rs` | `use_legacy_os_io: bool`（デフォルト `false`）を追加し、旧 `file_transfer_engine` 互換テストを維持。既存 `1`〜`9` 数字キーと `explorer.rs:1260` テストを壊さない番号なし設定行として追加 |

## 7. 段階的導入ロードマップと受け入れゲート

1. **Step 1（基盤整備）**: 受付時の `(OperationKind, JobBackend, Capabilities)` 一元決定、macOS `delete()` 分岐分離、`ControlGate`（Pause/Resume/Cancel）と `PromptArbiter`、`Settings::use_legacy_os_io`（番号なし UI）、`explorer-core::transfer` コア骨格と単体テスト。
2. **Step 2（基準 Copy）**: 1 ワーカー基準実装（Windows `CopyFile2` / macOS `fcopyfile` / Unix ストリーミング）による通常ファイルの排他 Copy、速度/ETA 計測（Pause 除外）。
3. **Step 3（ディレクトリ & 同一ボリューム Move）**: ディレクトリコピー（新規作成 vs マージ属性規則）、同一ボリューム排他 rename、macOS ステージング `clonefileat`。
4. **Step 4（越境 Move & 完全削除）**: 4 段階元削除条件を満たす越境 Move、マウント境界遵守の完全削除、部分結果・サブツリー更新通知、`activity.rs` の速度/ETA・Pause UI 接続。
5. **Step 5（実測駆動の高速化）**: OS 標準経路との比較ベンチで明確に勝つ項目のみ個別採用（並列ワーカー＋容量 1 キュー試験、物理トポロジー推定、自前 ReFS FSCTL、Overlapped `NO_BUFFERING` + IOCP、`getattrlistbulk`、Restart Manager、宛先再読検証）。
