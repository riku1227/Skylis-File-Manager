# Windows 版 Skylis で pCloud Drive の読み込みを減らす

2026-12-20 調査。対象は Skylis `178019b` と Windows 版 pCloud Drive 5.2.8.0。以下の「結論」以降は調査当時の評価と提案。

## 追記　連続閲覧のための先読み

フォトでの画像送りを優先し、Windows 版に [ドライブごとの画像先読み](../../apps/explorer/src/folder/prefetch.rs) を追加した。マウント経由で原本を少数ずつ読み、フォトには元のパスを渡す。追加認証や独自のディスクキャッシュは不要。下記の軽量一覧モードや API 連携は未実装。

サイドバーまたはホームでドライブを右クリックし、「ドライブ設定」のダイアログで「クラウドドライブとして扱う」をオンにして保存する。既定はオフ。旧試作版の pCloud 専用設定はボリュームを特定できないため自動では引き継がない。クラウド指定時は先読みが「なし」でもサイズの自動集計と配下の自動検索を抑える。通常のギャラリーと詳細ペインには引き続き通信が発生しうる。

[Windows のマウント判定](../../apps/explorer/src/cloud_drive/windows.rs) では、ドライブ文字、ボリュームシリアル、種類・ラベル・ファイルシステムから得た識別値を照合する。固定またはリムーバブルとして直接割り当てられたドライブが対象。ネットワーク共有、SUBST、再解析ポイントは除外する。同じ識別情報を返す別アカウントは判別できない。

Google ドライブの Windows 版は[ストリーミング先にドライブ文字またはフォルダーを指定できる](https://support.google.com/drive/answer/13470231?hl=ja)。ドライブ文字でマウントし、上記の判定とファイルを開いた後の照合を通過する場合に使える。Google ドライブの実機検証は未実施。[ミラーリング](https://support.google.com/drive/answer/13401938?hl=ja)やフォルダーへのマウントのために、親のローカルドライブ全体をクラウド指定することは推奨しない。

別プロセスから同じ画像を読み直したところ、約725 kBの画像で初回899 ms、再読0.48 ms。別の約276 kBの画像を2プロセスでほぼ同時に読み取ると、両方の完了まで約488 ms、アダプター全体の受信量は約299 kBだった。各条件1回で、フォト自体の起動・描画時間は含まない。[pCloudのキャッシュ](https://blog.pcloud.com/how-does-pcloud-drives-cache-work/)の再利用と整合するが、再ダウンロードが起きない保証はない。

画像中心の一覧では先頭付近から、選択後は並び順と進行方向から対象を決める。フォト内の移動は追跡できない。Space プレビューでは次の候補を最大2枚まで先にデコードする。[読み込みワーカー](../../apps/explorer/src/media/prefetch.rs) は1本で、待機するバッチは最新1件。移動・タブ切り替え・転送開始で古い予測を取り消す。読み込みは128 KiBごとに中断を確認するため、実行中のOS呼び出しの復帰までは待つ場合がある。

## 結論

**ドライブ単位で、一覧を開くときに原本を読まない設定を用意する。** 通常の一覧ではファイルの種類別アイコンを使い、詳細ペインとギャラリーには取得済みの画像を使う。原本の読み込みは Space や「読み込む」などの明示操作に限る。ここまでなら pCloud の追加認証は不要で、他社の仮想ドライブにも適用できる。

初めて見る写真も一覧で確認したい場合は、別の選択肢として pCloud 公式 API から縮小画像を取得する。Windows のサムネイルキャッシュは空のことがある。転送や同期の仕組みに手を入れる前に、閲覧だけで生じる読み込みを減らす価値がある。

## 実機で確認した範囲

- ボリューム名は `pCloud Drive`、ファイルシステムは exFAT。[GetDriveTypeW](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getdrivetypew) は `DRIVE_REMOVABLE (2)` を返した。リモート判定の `4` には該当しない。
- [再解析ポイント対応フラグ](https://learn.microsoft.com/en-us/windows/win32/fileio/reparse-point-operations) は立っておらず、直下の通常ファイル11件は列挙時の属性がすべて `0` だった。[OFFLINE や RECALL 属性](https://learn.microsoft.com/en-us/windows/win32/fileio/file-attribute-constants) だけからこのマウントの原本がローカルにあるかは分からない。
- `HKCU\Software\pCloud` の値 `SyncDrive` は実際のマウント先と一致した。公開仕様としての保証は確認できていない。ドライブ文字の固定、exFAT やリムーバブルだけでの自動判定は USB メモリなどを巻き込む。
- ルートで .NET の非再帰監視を開始・解除できた。別端末の変更通知の配信、連続更新時の頻度、Skylis の監視ライブラリ経由での動作は未検証。

### 読み取り専用の小規模測定

| 測定対象 | 結果 | 解釈 |
| --- | --- | --- |
| ルート17件の列挙 | 初回 0.491 ms、続く10回の中央値 0.200 ms | 事前に属性確認済み。キャッシュが空の状態は未測定 |
| ルート直下の通常フォルダー5か所 | 各2〜7件、最初のバッチまで 0.232〜0.649 ms | 子階層の走査なし。多数の画像がある場合は別途検証が必要 |
| 17件に個別の `symlink_metadata` を追加する対照実験 | 17呼び出しの合計 2.47〜3.02 ms、3回 | 現行の通常一覧にはこの追加処理はない |
| 同じ5フォルダーの小アイコン取得 | 実パス指定は 5.32 / 3.82 / 5.75 ms、種類指定は 2.15 / 1.84 / 2.84 ms | 各値は [SHGetFileInfoW](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shgetfileinfow) 5回の合計。種類指定で1回準備後、各組で種類指定を先に実行。アプリ内での再利用は含まない |
| 直下の画像2件の Windows キャッシュ照会 | 112 px・232 px の各サイズで計4回とも画像なし | [GetImage](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-ishellitemimagefactory-getimage) に `SIIGBF_THUMBNAILONLY` と `SIIGBF_INCACHEONLY` を指定。両方とも Shell 項目の作成には成功。一般的なヒット率は不明 |

列挙は現行の [list_dir](../../crates/explorer-core/src/listing.rs) と [Entry::from_dir_entry](../../crates/explorer-core/src/entry.rs) を使う最適化ビルドの独立した測定。フォルダーごとに最初のバッチまで、最大200件に制限した。アイコンとキャッシュの測定は Win32 API を直接呼んだ。測定プログラムから画像原本を直接読み出す操作や、コピー、キャッシュ消去は行っていない。Shell や pCloud 内部の通信量、実行中の Skylis の画面表示時間、全体の高速化率は測っていない。

## Skylis でアクセスが発生する箇所

| 操作 | 現状と対策 |
| --- | --- |
| フォルダーを開く | 専用スレッドで直下を列挙。Windows では [DirEntry::metadata](https://doc.rust-lang.org/std/fs/struct.DirEntry.html#method.metadata) が列挙情報を再利用する。最初の200件または列挙完了で通知し、以降は40 ms間隔。大きなフォルダーで初回通知が遅ければ、最初のバッチにも経過時間の条件を加える。最初の OS 応答待ちには効かない |
| 一覧・タブ・サイドバー | [shell_icons.rs](../../apps/explorer/src/shell_icons.rs) の `type_only` は UNC が対象。ドライブ文字では種類別に加えて実パスでも Shell に問い合わせる。既存の `Key::file_type` と `SHGFI_USEFILEATTRIBUTES` を使い回せる。個別フォルダーや実行ファイル固有のアイコンは省くことになる |
| 画像フォルダーを開く・画像を選ぶ | [media_view.rs](../../apps/explorer/src/folder/media_view.rs) でファイルの80%以上が対象画像で自動切替が有効ならギャラリーに切り替わり、描画範囲の画像を要求する。詳細表示でも詳細ペインが開いていれば単一選択した画像の縮小版を要求する。両方を制御する必要がある |
| サムネイルの生成 | [decode.rs](../../apps/explorer/src/media/decode.rs) は原本を開き、32 MiB 以下なら基本的に末尾まで読み込んでから縮小する。[media.rs](../../apps/explorer/src/media.rs) では Windows のサムネイルは成功後も [Shell で再取得](../../apps/explorer/src/media/windows.rs) を試す。上限超過などの内蔵デコード失敗時も Shell に進み得る。32 MiB はネットワーク転送上限ではない |
| 再訪・選択変更 | メディアのメモリキャッシュは64 MiB・384件、内蔵デコードと Shell は各1ワーカー。用途・解像度で別の要求になる。既存画像を再利用し、原本を読む前に取得方針を確認する。進行中の読み込みは世代を無効化しても直ちに止まる保証がない |
| サイズ・名前検索 | [サイズ自動計算](../../apps/explorer/src/size_service.rs) は固定ドライブ限定。[配下検索](../../crates/explorer-core/src/name_search/policy.rs) は固定・RAM 以外では開始操作が必要。今回のマウントでは既に自動の再帰走査が抑えられる。直下の絞り込みはメモリ内で行う。自動サイズが有効な場合、[表示行ごとの判定依頼](../../apps/explorer/src/folder/sizes.rs) は残るので、対象ドライブならその手前で省ける |
| 同期通知 | [監視](../../apps/explorer/src/directory_watch.rs) はリモートを除外するため、今回のマウントでは登録を試す。開始時の取りこぼし防止の再確認と、通知を集約した後の[直下一覧の再取得](../../apps/explorer/src/folder/watch.rs)がある。負荷を測ってから非表示タブの更新をまとめる。初回の整合確認、F5、アプリ内操作後の再確認は維持する |
| 移動・コピー | [転送処理](../../crates/explorer-core/src/transfer/mod.rs) は移動のみなら総量の事前走査を省き、同一ボリュームで名前変更を先に試す。既定の転送エンジンでコピーを含む場合は事前走査があり、Windows では [CopyFile2](../../crates/explorer-core/src/transfer/platform.rs) を使う。仮想ドライブ内部の実転送は未測定。大量コピーの開始待ちが問題なら総量の遅延集計を別途評価する |

## 実装の優先順位

1. **対象の明示指定と軽い一覧表示。** 設定はドライブやフォルダー単位とし、pCloud の登録値とボリューム名は候補提示に使う。判定はワーカーで行い、ドライブの取り外しや再割り当て時は再確認する。判定待ちの間に先回りして画像を開かない。サイドバーも種類別アイコンに統一する。
2. **画像の取得を操作に合わせる。** 既存画像を保持し、まずメモリ内で探す。必要なら Windows のキャッシュ限定照会をワーカーで試す。失敗時は種類別アイコンを維持し、通常の Shell 抽出に進めない。Space プレビューの選択追従は連続移動中の読み込みを抑え、移動後の古い要求を破棄する。キャッシュ限定でも Shell 項目の作成やディスクアクセスは起こり得る。照会を省く選択肢も残す。
3. **初見の写真を並べる必要があれば公式 API を追加。** [OAuth 認可と保存地域](https://docs.pcloud.com/methods/oauth_2.0/authorize.html) に対応し、マウントとアカウントの対応を確認する。[listfolder](https://docs.pcloud.com/methods/folder/listfolder.html) で対象フォルダー直下の [fileid・thumb・hash](https://docs.pcloud.com/structures/metadata.html) を取得。`thumb=true` の表示範囲内の項目だけ [getthumbslinks](https://docs.pcloud.com/methods/thumbnails/getthumbslinks.html) でリンクをまとめて取得し、縮小画像本体は別途、並列数とバイト数を制限して取得する。キャッシュはアカウント・ファイル ID・内容の hash・サイズで分ける。[リンク期限と原本の変更](https://docs.pcloud.com/methods/thumbnails/getthumblink.html) を区別する。未同期、アカウント不一致、暗号化領域、未対応形式は自動取得を見送る。
4. **転送・同期への API 導入は後段。** [copyfile](https://docs.pcloud.com/methods/file/copyfile.html) はクラウド内コピーの候補。[diff](https://docs.pcloud.com/methods/general/diff.html) は変更追跡に使える。マウント側への反映遅延、競合、取り消し、オフライン時の扱いを検証するまでは、既存の書き込み処理を維持する。

### すぐに試せる設定

Skylis の表示設定で「詳細」を選び、「詳細ペイン」を閉じる。複数フォルダーを同じ条件で試す場合は「画像フォルダーの自動ギャラリー」を一時的に無効化する。これは全体設定で、個別の Shell アイコン取得は残る。

再訪が遅い場合は pCloud の [Settings → Disk usage](https://help.pcloud.com/article/pcloud-drive-settings-overview) を確認する。公式の推奨最小キャッシュは 5,120 MB。作業中のフォルダーだけを [Sync](https://help.pcloud.com/article/pcloud-drive-vs-pcloud-sync) でローカルにも置き、ローカル側で開く選択肢もある。ローカル容量を使い、変更が双方向に反映される。

### 検証の合格条件

- 通常一覧を開く、スクロールする、画像を選択する、別フォルダーへ移る操作で、対象ドライブの自動の原本読み込みと通常の Shell サムネイル抽出が各0件。明示プレビューは選択中の対象だけを読み、表示中の有効な画像を読み込み表示で消さない。
- 画像中心・文書中心の大きなフォルダーで、初回と再訪の最初の行が出るまでの時間、アプリ読み込み量、pCloud プロセスの通信量、監視による再列挙回数を別々に記録する。同期中のバックグラウンド通信と切り分ける。
- USB メモリやローカル SSD の従来動作、再マウント、切断、同名別ファイル、複数タブ、F5、編集後の整合性を確認する。
