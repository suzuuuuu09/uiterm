# 開発状況

2026-11-30時点。GPUIを正式採用した。[ADR-0010](adr/0010-evaluate-native-gpui-terminal.md) を参照。

| Phase                | 状態                                           |
| -------------------- | ---------------------------------------------- |
| 0 技術検証           | 完了                                           |
| 1 基盤構築           | 完了                                           |
| 2 ターミナル         | 未完了。製品版の実機回帰と性能検証が必要       |
| 3 ワークスペース     | Phase 2完了まで保留                            |
| 4 カスタマイズ       | 未着手。設定ランタイムのPoCあり                |
| 5 AIエージェント管理 | 未着手                                         |
| 6 MVP                | 未完成                                         |

## 実装状況

- GPUIの製品起動経路は `src-gpui` の `uiterm`。端末描画・入力とPTY接続を移行した。結果は [GPUI製品移行](implementation/phase2-gpui.md) を参照。
- Issue #10〜#13 の安定性修正は PR #18 で main にマージ済み（`8029326`）。検証範囲は [安定性修正](implementation/phase2-gpui.md#安定性修正issues-1013) を参照。
- GPUIの[内部端末設定](implementation/phase2-gpui.md#内部端末設定)を移植した。移植時の検証対象は `feat/gpui-terminal-settings` の実装（`78eebd7`）。
- 単一端末の共通Action APIを移植し、製品構成をGPUIに一本化した。旧Tauri版のコードと計測手順は [削除前のコミット](development.md#旧tauri版との性能比較) で参照できる。
- GPUI PoCはPR #4でマージ済み。アイドル負荷の調査記録はPR #5、ビルド・テスト用CIはPR #6、PoCの未使用コード整理はPR #7でマージ済み。PoCのソースと計測結果は移行前のコミットで参照できる。
- 旧Tauri版の統合修正 `5b5a6c4` の自動検証とmacOS隔離検証はローカルの報告。mainの実装・検証結果とは区別する。

## 検証状況と次の作業

採用判断に使った性能測定、自動テスト、ユーザーのmacOS実機検証の範囲は [ADR-0010の採用根拠](adr/0010-evaluate-native-gpui-terminal.md#採用根拠) を参照。PoCで得た結果を製品版の合格条件には流用せず、製品移行後に回帰検証する。

PR #20マージ後の `origin/main`（`e281816`）でRust検証・テスト・リリースビルドとGitHub Actionsが成功した。入力遅延の増加、バースト計測の不安定さ、三者の同条件比較不足、macOS実機操作が残るためPhase 2は未完了とする。[最終回帰検証](implementation/phase2-gpui.md#pr-20基準の最終回帰検証2026-11-30) を参照。NixOS / Hyprland実機検証、アイドル時CPUと表示同期通知、`grid` の上流対応は [ADR-0010の残課題](adr/0010-evaluate-native-gpui-terminal.md#consequences) で管理する。

`09d440c` を基準に、バースト診断の停止と出力不足の誤判定を再現した。不可視時に描画が止まると期限が判定されず、herdr-coreの滞留上限で中間出力が落ちても末尾マーカーが届く場合があった。診断に描画から独立した期限と最低受信量の判定を追加した。可視状態の修正前後のバーストは各5回完走し、過去に観測した入力遅延の増加は再測定で再現しなかった。[大量出力時の計測停止と出力欠落](implementation/phase2-gpui.md#大量出力時の計測停止と出力欠落)

ユーザーのmacOS手動回帰検証では、ウィンドウを閉じても起動元のシェルに制御が戻らなかった。他の手動検証項目で問題の報告はなかった。修正と再検証は [最後のウィンドウを閉じたときの終了](implementation/phase2-gpui.md#最後のウィンドウを閉じたときの終了) を参照。Phase 2の残課題は、macOS GUI・IMEの製品版検証、三者の同条件性能比較、NixOS / Hyprland実機検証。
