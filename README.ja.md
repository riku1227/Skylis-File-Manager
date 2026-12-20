<div align="center">

<p><a href="README.md">English</a> · <b>日本語</b></p>

<img src="docs/assets/readme/hero.ja.png" alt="Skylis — 軽くて、ネイティブなファイルマネージャー。Windows · macOS · Rust · GPUI" width="100%">

<p>
  <strong>軽く、すばやく、気持ちよく。</strong><br>
  Rust と GPU 描画でつくった、Windows / macOS 向けのネイティブ ファイルマネージャー。
</p>

<p>
  <a href="https://github.com/riku1227/Skylis-File-Manager/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/riku1227/Skylis-File-Manager/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-3B82F6"></a>
  <img alt="Platform: Windows | macOS" src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS-0EA5E9">
  <img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust-F97316?logo=rust&logoColor=white">
</p>

<p>
  <a href="#-特長">特長</a> ·
  <a href="#-スクリーンショット">スクリーンショット</a> ·
  <a href="#-はじめる">はじめる</a> ·
  <a href="#️-キーボードショートカット">ショートカット</a> ·
  <a href="README_DEV.ja.md">開発者向け</a>
</p>

</div>

## ✨ 特長

<table>
<tr>
<td width="50%" valign="top">

### ⚡ 軽量・ネイティブ
WebView を使わず、[GPUI](https://crates.io/crates/gpui-fast) で GPU 描画。アイコン取得・サムネイル・サイズ計算はすべてバックグラウンドで行うので、大きなフォルダーでも UI が止まりません。

</td>
<td width="50%" valign="top">

### 🗂️ タブとウィンドウ
タブの追加・複製・並べ替え、閉じたタブの復元。タブをドラッグして別ウィンドウに切り離したり統合したり。前回のタブ構成は次回起動時に復元されます。

</td>
</tr>
<tr>
<td valign="top">

### 🖼️ ギャラリーとプレビュー
画像の多いフォルダーは自動でタイル表示に。<kbd>Space</kbd> で別窓クイックプレビュー、詳細ペインでサムネイルとメタ情報を確認できます。

Windows では、サイドバーの「ストレージ」またはホームでドライブを右クリックし、**ドライブ設定**を開きます。「クラウドドライブとして扱う」をオンにして、画像の先読みを「なし」「標準」（1回最大10枚・32 MiB）「多め」（最大50枚・256 MiB）から選び、**保存**を押します。Esc で変更を破棄できます。

クラウド指定は既定でオフです。オンにするとフォルダーサイズの計算と配下の検索は手動になり、ギャラリーや詳細ペインのサムネイルは引き続き表示されます。

先読みでは、画像フォルダーの先頭や選択位置の前後にある原本を読み込みます。1枚32 MiBまでが対象で、通信が発生します。ダブルクリックでは元のファイルを開き、<kbd>Space</kbd> では画像を送る方向に合わせてプレビューも準備します。キャッシュの再利用はクラウド側の実装によります。フォト内の移動は追跡しません。

対象は Windows が固定またはリムーバブルとして識別できる、ドライブ文字のある仮想ドライブです。pCloud Drive で動作を確認しました。フォルダーだけのマウント、ネットワーク共有、リンク先は対象外です。ドライブ文字やボリュームの識別情報が変わった場合は再設定してください。

</td>
<td valign="top">

### 📦 ZIP / 7z をそのまま開く
圧縮ファイルはダブルクリックで仮想フォルダーとして閲覧できます。中の項目を右クリックすると選択分だけを解凍できます。書庫全体を取り出すには、下部の **すべて解凍…** を使います。

作成するときはファイルやフォルダーを右クリックして **圧縮…** を選びます。保存画面で ZIP（既定）と 7z を切り替えられます。保存名の末尾を `.zip` または `.7z` に書き換えても形式が切り替わります。

</td>
</tr>
<tr>
<td valign="top">

### 🔎 すばやい移動と検索
パンくずをクリックしてパスを直接入力、名前の先頭へタイプでジャンプ、<kbd>Ctrl</kbd>+<kbd>F</kbd> で名前検索。ホーム画面にはドライブ容量と主要フォルダー、ピン留めした場所が並びます。

サブフォルダー内の検索結果も <kbd>Ctrl</kbd>+<kbd>C</kbd>（Mac は <kbd>Cmd</kbd>+<kbd>C</kbd>）でコピーできます。右クリックから **親フォルダーで表示** を選ぶと、戻ったときに検索条件を復元します。検索結果を残して作業するには **親フォルダーを新しいタブで開く** を選びます。

</td>
<td valign="top">

### 🪟 OS とのなじみ
Windows のコピー／移動エンジンとごみ箱、Shell の右クリックメニュー、OS のファイルアイコンをそのまま利用。外部変更は自動で一覧に反映されます。

</td>
</tr>
<tr>
<td valign="top">

### 🌗 ライト／ダーク
OS 設定に追従するテーマと、<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> での切り替え。高リフレッシュレートのディスプレイでもなめらかなアニメーション。

</td>
<td valign="top">

### 🔁 エクスプローラーの代わりに
設定の「Windows 連携」で、フォルダーを開く操作や <kbd>Win</kbd>+<kbd>E</kbd> を Skylis で開くよう切り替えられます。いつでも元に戻せます。

</td>
</tr>
</table>

## 📸 スクリーンショット

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme/list-dark.png">
  <img alt="Skylis のファイル一覧と詳細ペイン" src="docs/assets/readme/list-light.png">
</picture>

<p align="center"><sub>タブ・パンくず・詳細ペインを備えたファイル一覧（GitHub のテーマに合わせてライト／ダークが切り替わります）</sub></p>

<table>
<tr>
<td width="50%"><img alt="ギャラリー表示（ライト）" src="docs/assets/readme/gallery-light.png"></td>
<td width="50%"><img alt="ギャラリー表示（ダーク）" src="docs/assets/readme/gallery-dark.png"></td>
</tr>
<tr>
<td align="center"><sub>ギャラリー表示と詳細ペイン（ライト）</sub></td>
<td align="center"><sub>同じ画面のダークテーマ</sub></td>
</tr>
</table>

## 🚀 はじめる

> [!NOTE]
> Skylis は現在開発中（v0.1）です。ビルド済みバイナリの配布は準備中のため、今はソースからビルドして利用できます。

### 必要な環境

| OS | 状況 |
| --- | --- |
| Windows 10 / 11（x64） | メインの対応環境 |
| macOS（Apple Silicon） | ローカルビルドの `.app` で動作。公証済みの配布物はまだありません |

### Windows でのインストールとアンインストール

`Skylis-<version>-x64-setup.exe` を実行すると、管理者権限なしで現在の Windows ユーザーにインストールできます。既定の場所は `%LOCALAPPDATA%\Programs\Skylis` です。スタートメニューにショートカットが追加され、デスクトップへの追加も選べます。インストーラーをソースから作成する手順は [README_DEV.ja.md](README_DEV.ja.md#windows-インストーラーのビルド) を参照してください。

アンインストールするには、Skylis を閉じて、Windows の **［設定］→［アプリ］→［インストールされているアプリ］**（Windows 10 では **［アプリと機能］**）から削除します。アンインストーラーは、アプリを削除する前に Windows のフォルダー連携の復元を試みます。`%APPDATA%\Skylis\settings.conf` などのユーザー設定はそのまま残ります。

### ソースからビルド（Windows）

[Rust](https://www.rust-lang.org/tools/install) と Visual Studio の「C++ によるデスクトップ開発」を用意して、次を実行します。

```powershell
git clone https://github.com/riku1227/Skylis-File-Manager.git
cd Skylis-File-Manager
cargo build --release --locked -p explorer
.\target\release\skylis.exe
```

macOS の手順や詳しい環境構築は [README_DEV.ja.md](README_DEV.ja.md) を参照してください。

### 起動オプション

```powershell
skylis.exe                              # ホーム画面で起動
skylis.exe "D:\Photos"                  # フォルダーを開く
skylis.exe --select "D:\Photos\a.jpg"   # 親フォルダーを開いて項目を選択
skylis.exe --theme dark                 # light / dark / system
```

## フォルダーの移動と整理

- **パスを補完する**　<kbd>Ctrl</kbd>+<kbd>L</kbd> でアドレスバーに入力し、上下キーで候補を選びます。<kbd>Tab</kbd> で続きを補完し、<kbd>Enter</kbd> で移動します。ファイルのパスを確定すると、ファイルを実行せずに親フォルダーで選択します。候補は最大6件で、ネットワークやクラウドなどでは自動補完を控えます。
- **ピン留めを並べ替える**　サイドバーのピンをドラッグし、挿入線の位置で離します。ピン解除ボタンにフォーカスがあるときは <kbd>Ctrl</kbd>+<kbd>↑</kbd> / <kbd>↓</kbd> でも移動できます。順序はホームや別ウィンドウにも反映され、再起動後も残ります。
- **まとめて移動する**　ローカルフォルダーで複数の項目を選択し、右クリック → **選択項目を新しいフォルダーにまとめる** を選びます。名前を確認して **作成して移動** を押すまで、元の項目は変わりません。同名のフォルダーには統合しません。一部の移動に失敗したときは「ファイル操作」で詳細を確認できます。
- **ターミナルで開く**　一覧やギャラリーの余白、またはフォルダーを1つ右クリックし、**ターミナルで開く** を選ぶと、その場所で Windows PowerShell または macOS のターミナルが起動します。

## 新規作成時の名前

「設定」→「新規作成」で、フォルダーとテキストファイルの初期名を個別に設定できます。右クリックメニューの「新しいフォルダー」または「新しいテキスト ドキュメント」をクリックすると、それぞれの既定の書式で作成します。フォルダー作成のショートカットでも既定の書式を使います。

今回だけ別の名前を使うには、作成したい項目の右端の矢印にポインターを合わせるか、矢印をクリックします。候補には日付や空き番号が反映され、テキストファイルは `2026-12-20_メモ (2).txt` のように拡張子まで表示されます。選んでも既定の設定は変わりません。キーボードでは <kbd>→</kbd> で候補を開き、上下キーと <kbd>Enter</kbd> で選択、<kbd>←</kbd> または <kbd>Esc</kbd> で元の項目に戻れます。

- 「プリセット」では、名前の例を見ながら6種類の書式から選びます。
- 「カスタマイズ」では、入力欄の下にある日付や連番などをクリックして書式に挿入できます。各種類につき1件の書式を保存し、プリセットに切り替えても保持します。
- 例えば `{DATE}_制作_{NUMBER}` は `2026-12-20_制作_001` になります。テキストには `.txt` が自動で付きます。同名の場合は最初に空いている連番を使い、`{NUMBER}` がない場合は ` (2)` から番号を付けます。
- `{DATE}`、`{TIME}` は現地の年月日と時分秒です。個別の `{YYYY}`、`{YY}`、`{MM}`、`{DD}`、`{HH}`、`{mm}`、`{ss}`、曜日の `{WEEKDAY}`、作成先のフォルダー名 `{PARENT}` も使えます。ドライブ直下など親名のない場所では `{PARENT}` は使えません。

## ⌨️ キーボードショートカット

macOS では、タブ・検索・パス入力・コピー＆ペーストなどの主な操作に <kbd>Cmd</kbd> を使えます。

<details open>
<summary><b>タブとナビゲーション</b></summary>

| 操作 | キー |
| --- | --- |
| 新しいタブ／タブを閉じる | <kbd>Ctrl</kbd>+<kbd>T</kbd> / <kbd>Ctrl</kbd>+<kbd>W</kbd> |
| 新しいウィンドウ | <kbd>Ctrl</kbd>+<kbd>N</kbd> |
| タブの切り替え | <kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> |
| 閉じたタブを復元 | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| タブを複製 | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> |
| 戻る／進む／親フォルダーへ | <kbd>Alt</kbd>+<kbd>←</kbd>（<kbd>Backspace</kbd>） / <kbd>Alt</kbd>+<kbd>→</kbd> / <kbd>Alt</kbd>+<kbd>↑</kbd> |
| パスを直接入力 | <kbd>Ctrl</kbd>+<kbd>L</kbd> / <kbd>Alt</kbd>+<kbd>D</kbd> |
| 名前で検索 | <kbd>Ctrl</kbd>+<kbd>F</kbd>（<kbd>Esc</kbd> で解除） |
| 再読み込み | <kbd>F5</kbd> / <kbd>Ctrl</kbd>+<kbd>R</kbd> |

</details>

<details>
<summary><b>ファイル操作</b></summary>

| 操作 | キー |
| --- | --- |
| 開く | <kbd>Enter</kbd> / ダブルクリック |
| クイックプレビュー | <kbd>Space</kbd> |
| コピー／切り取り／貼り付け | <kbd>Ctrl</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>X</kbd> / <kbd>Ctrl</kbd>+<kbd>V</kbd> |
| すべて選択 | <kbd>Ctrl</kbd>+<kbd>A</kbd> |
| パスをコピー | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> |
| 名前の変更 | <kbd>F2</kbd> |
| 新しいフォルダー | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> |
| ごみ箱へ移動／完全に削除 | <kbd>Delete</kbd> / <kbd>Shift</kbd>+<kbd>Delete</kbd> |
| プロパティ（Windows） | <kbd>Alt</kbd>+<kbd>Enter</kbd> |
| 範囲選択 | <kbd>Shift</kbd>+矢印 / <kbd>Home</kbd> / <kbd>End</kbd> / <kbd>PageUp</kbd> / <kbd>PageDown</kbd> |
| 名前の先頭へジャンプ | 一覧で文字を入力 |
| 右クリックメニュー | <kbd>Shift</kbd>+<kbd>F10</kbd> / <kbd>Menu</kbd> |

</details>

<details>
<summary><b>表示</b></summary>

| 操作 | キー |
| --- | --- |
| 隠しファイルの表示切り替え | <kbd>Ctrl</kbd>+<kbd>H</kbd> |
| テーマ切り替え（ライト → ダーク → システム） | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>L</kbd> |
| ファイル操作の進行状況 | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>J</kbd> |
| 設定 | <kbd>Ctrl</kbd>+<kbd>,</kbd> |

</details>

## 🔁 Windows 連携

設定 →「Windows 連携」で、次の3つを個別にオン／オフできます。

- **フォルダーを開く操作** を Skylis で開く
- <kbd>Win</kbd>+<kbd>E</kbd> で Skylis を開く
- エクスプローラーの背景メニューに「**Skylis へ切り替え**」を追加

いずれも設定画面からいつでも元に戻せます。他のアプリが `explorer.exe` を直接起動する場合は対象外です。ソースからビルドした Skylis を直接使っている場合は、実行ファイルを移動・削除する前に `skylis.exe --restore-integration` を実行してください。

## 🐞 不具合の報告

[Issues](https://github.com/riku1227/Skylis-File-Manager/issues) で受け付けています。再現手順と、あればクラッシュログを添えてください。

| OS | クラッシュログの保存先 |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Skylis\logs\` |
| macOS | `~/Library/Logs/Skylis/` |

ファイル名は `crash-YYYYMMDD-HHMMSS-<pid>.log`（UTC）で、直近 20 件を保持します。

## 🛠️ 開発に参加する

ビルド環境の構築、テスト、リポジトリ構成、コミット規約は **[README_DEV.ja.md](README_DEV.ja.md)** にまとめています。

## 📄 ライセンス

[Apache License 2.0](LICENSE)。同梱している第三者ソースの出典とライセンスは [licenses/README.md](licenses/README.md) を参照してください。

<div align="center">
<br>
<img src="apps/explorer/assets/branding/skylis-64.png" width="40" alt="">
<br>
<sub>Made with 🦀 Rust and GPUI</sub>
</div>
