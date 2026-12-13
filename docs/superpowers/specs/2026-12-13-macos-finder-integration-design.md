# macOS Finder連携（「Skylisで開く」と安全なタブ切り替え）設計書

- 対象Issue: `#24` (`[macOS] FinderにSkylisで開くを追加する`)
- 作成日: 2026-12-13

## 目的

Windows版で実装済みの「ExplorerからSkylisへ切り替え」に相当する体験を macOS でも提供する。

1. Finder で開いているフォルダー（または選択中のフォルダー／ファイル）を Skylis で開けるようにする。
2. 切り替え時に設定が有効であれば、Skylis 側で対象フォルダーの一覧読み込みが成功した後に、元の Finder タブ（単一タブ時はウィンドウ）を安全に閉じる。

## 設計方針

- 常駐監視プロセスやアクセシビリティ権限（`System Events` の `Cmd+W` 等）は使わない。
- Finder 側の起点（App Sandbox 必須の Finder Sync Extension）と、実際の開閉・ファイル種別解決・AppleScript 実行（非サンドボックスの `Skylis.app` 本体）を分離する。
- GPUI (`gpui-fast-macos`) が標準で配線している `application:openURLs:` (`Application::on_open_urls`) を受け口に使い、コールド起動・ウォーム起動の両方を単一経路で処理する。

## コンポーネント構成

### 1. Finder Sync Extension (`SkylisFinderSync.appex`)

- 配置: `packaging/macos/finder-sync/`
  - `FinderSync.swift`
  - `Info.plist` (`dev.skylis.file-manager.finder-sync`, `com.apple.FinderSync`)
  - `SkylisFinderSync.entitlements` (`com.apple.security.app-sandbox = true`)
- 監視対象 `directoryURLs`: 既定で `/` のみとする（`/Volumes` を含めると macOS Sequoia 15.2+ / Tahoe 26.1+ で外付けドライブのサイドバーアイコンが壊れる既知OS不具合 `FB16171915` を回避するため）。
- メニュー構成:
  - `.contextualMenuForItems` では選択項目を対象とする `openSelectedInSkylis:` を提供。
  - `.contextualMenuForContainer` / `.contextualMenuForSidebar` / `.toolbarItemMenu` では表示中コンテナ（`targetedURL()`）を対象とする `openContainerInSkylis:` を提供。
  - いずれもフラットな1項目「Skylisで開く」とし、Sequoia のサブメニュー早期クローズ不具合を回避する。
- サンドボックス境界の考慮:
  - `.appex` 側では TCC 保護領域での `EPERM` を避けるため `resourceValues` によるファイル種別判定を行わず、生の `path` と `finder_window`（`targetedURL()`）を `skylis://switch?path=<percent-encoded>&finder_window=<optional>` として `NSWorkspace.shared.open(_:)` で本体へ渡す（クエリ内の `+` は `%2B` へ明示エンコード）。

### 2. `Info.plist` と URL スキーム / `CFBundleDocumentTypes`

- `CFBundleURLTypes`: `skylis://`（`open` / `switch`）
- `CFBundleDocumentTypes`: `public.folder`（`LSHandlerRank = Alternate`、右クリック→「このアプリケーションで開く」および Dock ドロップ対応）
- `NSAppleEventsUsageDescription`: Automation 権限（Finder 制御）の説明文

### 3. URL パーサ・対象解決 (`apps/explorer/src/url_launch.rs`)

- `skylis://open`、`skylis://switch`、`file://`（ローカルホストのみ）を純粋関数で解析・検証する。
- RFC 3986 パーセントデコードを行い、`+` をスペースへ誤変換しない。
- 相対パス、`..` (`Component::ParentDir`)、NUL バイト、32 KiB 超過、`select` 内のパス区切りや `..`、リモート `file://host/...` を拒否する。
- 非サンドボックスの本体側 `resolve_target` でファイル・シンボリックリンク・macOS バンドルパッケージ（`.app`, `.pkg`, `.rtfd` 等）を親ディレクトリ + `select` へ解決する。
- 1回の配送あたりの処理件数を `MAX_URLS_PER_BATCH = 8` で制限し、複数 URL の同時受信時は Finder クローズ要求の重複発火を防ぐ。

### 4. 本体受信とタブ管理 (`main.rs` / `explorer.rs` / `tabs.rs`)

- `gpui_platform::application().on_open_urls(...)` から有界チャネル（容量16）へ配送し、起動後にドレインする。
- 起動中ウィンドウがあればアクティブウィンドウを優先して新規タブで開き、前面化する。
- コールド起動直後で、未操作の初期 Home タブ1枚のみの場合はそのタブを置き換えて空タブ残留を防ぐ。

### 5. 安全な Finder タブクローズ (`shell_handoff/macos.rs`)

- macOS Finder ではネイティブタブ1枚が1つの `Finder window` として扱われるため、`close front Finder window` は複数タブ時はアクティブタブのみ、単一タブ時はウィンドウを閉じる（macOS バージョン差異への配慮として設定から無効化可能）。
- `FolderView::finish_launch()` により対象フォルダーの一覧読み込みが成功した後だけワーカースレッドで `/usr/bin/osascript` を起動する。
- パスは `on run argv` の引数として渡し、AppleScript 文字列結合によるインジェクションを排除する。
- 閉じる直前に最前面ウィンドウが最小化（`collapsed`）されていないこと、および `target of front Finder window as alias` が `finder_window` / 開いたパス（および `canonicalize` 結果）と一致するかを AppleScriptObjC `NSString` の NFC 正規化 (`precomposedStringWithCanonicalMapping`) + `considering case` で再確認する。不一致・最小化・ウィンドウなし・仮想ビュー（最近使った項目等）の場合は閉じずに通知する。
- 5秒タイムアウトと `Drop` によるキャンセル（`child.kill()` + `child.wait()`）を実装し、Finder が応答しない場合でも本体をブロックしない。
- Automation 権限拒否（`-1743`）時はシステム設定の案内メッセージを表示する。

### 6. 設定とビルド (`settings_data.rs` / `settings_panel.rs` / `macos_finder_integration.rs` / `scripts/build-macos.sh`)

- `Settings::macos_close_finder_on_switch: bool`（既定 `true`、`settings.conf` version 1 後方互換）。
- macOS 設定画面に「Finder 連携」カテゴリを追加し、`pluginkit` による拡張機能の状態確認・有効化／無効化・システム設定（ログイン項目と機能拡張／オートメーション）への導線を提供する。
- `scripts/build-macos.sh` に古い `.appex` の削除（`rm -rf "$APPEX"`）、`xcrun -sdk macosx swiftc -application-extension` によるビルド、inside-out 署名（`.appex` → `.app`）と `codesign --verify --deep --strict` 検証を組み込む。

## 既知の macOS 制約

- iCloud Drive / `~/Library/CloudStorage` 内では macOS 仕様により Finder Sync の右クリックメニューが表示されない（ツールバーボタンまたは「このアプリケーションで開く」を利用可能）。
- Finder Sync 拡張は初回デフォルト無効のため、設定画面の有効化ボタン（`pluginkit`）または「システム設定 → 一般 → ログイン項目と機能拡張 → ファイルプロバイダ」から有効化する必要がある。
- ad-hoc 署名（`-`）では再ビルドのたびにコードハッシュが変わるため Automation 権限が失効する。`scripts/macos-signing.sh` の証明書署名を利用することで維持できる。
