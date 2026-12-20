use super::*;
use gpui::Stateful;

fn badge(label: &'static str, active: bool, t: Theme) -> Div {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(10.))
        .text_size(px(12.))
        .bg(t.c(if active {
            "accent.soft"
        } else {
            "surface.field"
        }))
        .text_color(t.c(if active {
            "accent.fg"
        } else {
            "text.secondary"
        }))
        .when(active, |d| {
            d.child(div().size(px(5.)).rounded_full().bg(t.c("accent.fg")))
        })
        .child(label)
}

fn card(title: &'static str, detail: &'static str, status: impl IntoElement, t: Theme) -> Div {
    div()
        .mt(px(12.))
        .p(px(12.))
        .rounded(px(8.))
        .bg(t.c("surface.card"))
        .border_1()
        .border_color(t.c("border.card"))
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(10.))
                .child(div().flex_1().min_w_0().child(row_title(title, None, t)))
                .child(status),
        )
        .child(caption(detail, t))
}

fn actions() -> Div {
    div().flex().flex_wrap().gap(px(8.)).mt(px(10.))
}

impl Explorer {
    pub(super) fn windows_integration(
        &self,
        mut body: Stateful<Div>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        use crate::folder_integration::Integration;
        let p = self.preferences.read(cx);
        let busy = p.integration_busy;
        body = body.child(caption("現在のユーザーに適用します。登録後は Skylis の実行ファイルを移動しないでください。", t))
            .when_some(p.integration_error.clone(), |d, error| d.child(caption(error, t).text_color(t.c("danger.fg"))));
        for (index, kind, title, description) in [
            (
                0usize,
                Integration::Folders,
                "フォルダーをSkylisで開く",
                "ほかのアプリから通常のフォルダーを開く要求に対応します。explorer.exeを直接指定するアプリや特殊な場所は対象外です。",
            ),
            (
                1,
                Integration::WinE,
                "Win+EでSkylisを開く",
                "WindowsキーとEでSkylisのホームを開きます。フォルダーの関連付けとは独立した設定です。",
            ),
            (
                2,
                Integration::Switch,
                "Explorerに切り替えメニューを追加",
                "フォルダー背景の右クリック（Windows 11では「その他のオプション」）に「Skylisへ切り替え」を追加します。読み込み成功後、呼び出し元が単一タブと確認できたときだけ元のウィンドウを閉じます。確認できない場合は残します。",
            ),
        ] {
            let status = p.folder_integration.as_ref().map(|s| s.get(kind));
            let enabled = status.is_some_and(|s| s.enabled);
            let label = if busy {
                "確認・変更中…"
            } else if status.is_none() {
                "未確認"
            } else if enabled {
                "有効"
            } else {
                "無効"
            };
            let mut buttons = actions();
            for (position, label, install, available) in [
                (0usize, "有効にする", true, !enabled),
                (
                    1,
                    "元の設定に戻す",
                    false,
                    status.is_some_and(|s| s.can_restore),
                ),
            ] {
                let available = !busy && available;
                buttons = buttons.child(
                    button(
                        ("shell-integration", index * 2 + position),
                        label,
                        install,
                        available,
                        t,
                    )
                    .when(available, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            this.preferences
                                .update(cx, |p, cx| p.set_folder_integration(kind, install, cx));
                        }))
                    }),
                );
            }
            body = body.child(
                card(title, description, badge(label, enabled && !busy, t), t).child(buttons),
            );
        }
        body
    }

    pub(super) fn finder_integration(
        &self,
        body: Stateful<Div>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        use crate::macos_finder_integration::ExtensionState;
        let p = self.preferences.read(cx);
        let state = p.macos_finder_extension_state;
        let ready = !p.macos_finder_busy;
        let enable = state != ExtensionState::Enabled;
        let label = if !ready {
            "確認・変更中…"
        } else {
            match state {
                ExtensionState::Enabled => "有効",
                ExtensionState::Disabled => "無効",
                ExtensionState::NotInstalled => "未登録",
                ExtensionState::Unknown => "未確認",
            }
        };
        let toggle_label = if enable {
            "Finder拡張を有効化"
        } else {
            "Finder拡張を無効化"
        };
        let ext = card("Finder 拡張機能（Skylis で開く）",
            "Finder の右クリックメニューやツールバーから開けます。初回は有効化が必要です。iCloud Drive 内ではツールバーを使ってください。",
            badge(label, ready && !enable, t), t)
            .child(actions()
                .child(button("macos-finder-toggle-ext", toggle_label, false, ready, t)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.preferences.update(cx, |p, cx| p.set_macos_finder_extension(enable, cx));
                    })))
                .child(button("macos-finder-refresh-ext", "状態を再確認", false, ready, t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preferences.update(cx, |p, cx| p.refresh_macos_finder_extension(cx));
                    })))
                .child(button("macos-finder-open-login-items", "ログイン項目と機能拡張を開く", false, ready, t)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preferences.update(cx, |p, cx| p.open_macos_finder_settings(false, cx));
                    }))));
        let close = p.value.macos_close_finder_on_switch;
        let switch = badge(if close { "オン" } else { "オフ" }, close, t)
            .id("macos-finder-close-on-switch")
            .role(Role::Switch)
            .aria_label("切り替え時に元の Finder タブを閉じる")
            .aria_toggled(toggled(close))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.preferences
                    .update(cx, |p, cx| p.toggle_macos_close_finder_on_switch(cx));
            }));
        let handoff = card("切り替え時に元の Finder タブを閉じる",
            "Skylis でフォルダーが開いたら、元の Finder のアクティブなタブだけを閉じます。初回はオートメーション権限が必要です。",
            switch, t)
            .child(actions().child(button("macos-finder-open-automation", "オートメーション設定を開く", false, ready, t)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.preferences.update(cx, |p, cx| p.open_macos_finder_settings(true, cx));
                }))));
        body.child(ext)
            .child(handoff)
            .when_some(p.macos_finder_message.clone(), |d, message| {
                d.child(caption(message, t))
            })
    }

    pub(super) fn mac_permissions(
        &self,
        mut body: Stateful<Div>,
        t: Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let p = self.preferences.read(cx);
        use crate::macos_permissions::{Action, Observation};
        let observation = self.tabs[self.active]
            .read(cx)
            .permission_observation
            .observation;
        let status = match observation {
            Observation::Unknown => "未確認：フルディスクアクセスの許可状態は自動判定できません。",
            Observation::Denied => {
                "このフォルダーへのアクセスが拒否されました。下の手順でアクセス権限を確認できます。"
            }
            Observation::Accessible => {
                "このフォルダーは開けます。フルディスクアクセスの許可状態は未確認です。"
            }
            Observation::OtherFailure => {
                "このフォルダーで別のエラーが発生しました。フルディスクアクセスの許可状態は未確認です。"
            }
        };
        body = body.child(div().id("permission-status").debug_selector(|| "permission-status".into()).mb(px(16.)).child(status))
                .child(div().mb(px(16.)).child("「ファイルとフォルダ」は書類・デスクトップなどの場所ごとの許可です。「フルディスクアクセス」は保護されたデータにもアクセスできる広い権限なので、必要な場合だけ許可してください。フォルダーの所有者や読み取り権限が原因の場合は、この設定だけでは開けません。"))
                .child(div().mb(px(16.)).child("システム設定 → プライバシーとセキュリティ → フルディスクアクセスで、＋からSkylis.appを追加し、スイッチをオンにします。下のFinderボタンで、いま実行中のアプリを確認して追加してください。debug版とrelease版は保存場所が異なります。変更後はSkylisを終了して再起動し、対象フォルダーを開いてください。F5でそのフォルダーを再読み込みできます。"))
                .child(div().mb(px(16.)).child("署名方式を変更した後は、一度だけ現在のSkylis.appを追加し直す必要がある場合があります。証明書による安定した署名を使わない開発版では、更新後にも再追加が必要になることがあります。macOSの確認がすべて不要になるわけではありません。"));

        let mut buttons = actions();
        for (index, label, action) in [
            (0usize, "システム設定を開く", Action::OpenPrivacy),
            (1, "実行中の.appをFinderに表示", Action::RevealBundle),
        ] {
            buttons = buttons.child(
                button(
                    ("macos-permission-action", index),
                    label,
                    false,
                    !p.permission_busy,
                    t,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.preferences
                        .update(cx, |p, cx| p.permission_action(action, cx));
                })),
            );
        }
        body.child(buttons)
            .when_some(p.permission_message.clone(), |d, message| {
                d.child(caption(message, t))
            })
    }
}
