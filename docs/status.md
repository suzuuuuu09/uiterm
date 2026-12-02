# 開発状況

製品実装は2026-11-30時点、Phase 3の設計判断は2026-12-01時点。GPUIを正式採用した。[ADR-0010](adr/0010-evaluate-native-gpui-terminal.md) を参照。

| Phase                | 状態                                           |
| -------------------- | ---------------------------------------------- |
| 0 技術検証           | 完了                                           |
| 1 基盤構築           | 完了                                           |
| 2 ターミナル         | 完了                                           |
| 3 ワークスペース     | 着手可能                                       |
| 4 カスタマイズ       | 未着手。設定ランタイムのPoCあり                |
| 5 AIエージェント・タスク管理 | 未着手                                         |
| 6 MVP                | 未完成                                         |

## Phase 3の設計判断（2026-12-01）

GUI終了後の実行維持、共有Workspace、Workspaces / Agents / Tasksの3モードを採用する。[ADR-0013](adr/0013-persistent-local-sessions.md)・[ADR-0014](adr/0014-workspace-sidebar-projections.md)・[実装計画](plan/phase3-workspace.md) を参照。Phase 3の製品実装・PoC・実機検証は未着手として扱う。現在のPhase 2の終了挙動は変更されていない。

## 実装状況

- GPUIの製品起動経路は `src-gpui` の `uiterm`。端末描画・入力とPTY接続を移行した。結果は [GPUI製品移行](implementation/phase2-gpui.md) を参照。
- Issue #10〜#13 の安定性修正は PR #18 で main にマージ済み（`8029326`）。検証範囲は [安定性修正](implementation/phase2-gpui.md#安定性修正issues-1013) を参照。
- GPUIの[内部端末設定](implementation/phase2-gpui.md#内部端末設定)を移植した。移植時の検証対象は `feat/gpui-terminal-settings` の実装（`78eebd7`）。
- 単一端末の共通Action APIを移植し、製品構成をGPUIに一本化した。旧Tauri版のコードと計測手順は [削除前のコミット](development.md#旧tauri版との性能比較) で参照できる。
- GPUI PoCはPR #4でマージ済み。アイドル負荷の調査記録はPR #5、ビルド・テスト用CIはPR #6、PoCの未使用コード整理はPR #7でマージ済み。PoCのソースと計測結果は移行前のコミットで参照できる。
- 旧Tauri版の統合修正 `5b5a6c4` の自動検証とmacOS隔離検証はローカルの報告。mainの実装・検証結果とは区別する。

## Phase 2の完了判定

GPUIへの製品移行と単一端末の共通Action APIの移植を完了した。製品版の回帰検証で見つかったバースト診断の停止と受信量不足の誤判定をPR #22で修正した。ユーザーのmacOS手動回帰で報告された終了不具合はPR #23で修正し、最後のウィンドウを閉じると起動元のシェルに制御が戻ることを確認した。[バースト診断の修正](implementation/phase2-gpui.md#大量出力時の計測停止と出力欠落)・[終了不具合の修正](implementation/phase2-gpui.md#最後のウィンドウを閉じたときの終了)

PR #24のmacOS性能検証で見つかった約5秒のPTY起動遅延をPR #25で修正し、mainにマージした（`d23e498`）。専用supervisorはTokioランタイムの生成前に `SIGCHLD` のブロックを解除する。macOSの同条件比較では、PTY準備に5秒以上かかった試行が24回中10回から0回に減り、p95は5,280.21 msから254.40 msに短縮した。[PTY起動遅延の修正と測定結果](implementation/phase2-final-performance.md#pty起動遅延の修正)

PR #25ではRustの通常テスト115件とignoredテスト2件、macOS終了回帰6件が成功した。セッション復旧とIMEの自動テストも通過した。PRの最終コミットではmacOS・LinuxのRust CIとTypeScript・Nix評価が成功した。[PR #25](https://github.com/suzuuuuu09/uiterm/pull/25)

描画診断では、履歴スクロールの描画準備 p95 の中央値が1,661 µsから1,850 µsに上昇した。試行範囲は重なり、フレーム間隔 p95 の中央値は同じだった。修正前後の3組では描画性能の回帰の有無を確定できなかった。[描画の回帰検証](implementation/phase2-final-performance.md#終了セッション描画の回帰検証)

以上の製品版の実装と検証結果をもってPhase 2を完了とし、[Phase 3](plan/roadmap.md#phase-3--ワークスペース) に着手できる状態とする。macOS実IMEの再検証、NixOS / Hyprland実機検証、追加性能比較は [Phase 6の残課題](plan/roadmap.md#phase-6--mvp完成) とする。アイドル時CPUと表示同期通知、`grid` の上流対応は [ADR-0010](adr/0010-evaluate-native-gpui-terminal.md#consequences) を参照。
