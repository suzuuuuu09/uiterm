# ワークスペース管理GUI

2026-12-01の設計判断。[ADR-0014](../adr/0014-workspace-sidebar-projections.md) を参照。ネイティブGPUIの管理画面であり、端末にTUIのWorkspace管理画面を描く方式ではない。

## 確定した要件

- 左サイドバーの上部でWorkspaces / Agents / Tasksを切り替える。右側は選択されたTabのPaneを表示する。上部タブバーは設けない。
- WorkspacesではWorkspaceを折りたたみ可能なグループにしてTab単位で表示する。Tabは通常端末もエージェントもビルドも含む自由な分割領域。
- Agentsは全Workspaceを横断する。対応するエージェント名（Codex、Claude Code等）と作業タイトルを両方表示する。状態・所属も判別できるようにする。
- Tasksは全Workspaceを横断し、ビルド・テスト・Lint・開発サーバー等の実行中と終了済みを確認できる。ログ・対象への移動、管理対象の停止・再実行を提供する。
- 一覧は同じ実体への異なる入口とする。切り替えてもPTYやレイアウトは変わらない。エージェントやタスクを選ぶと対象Paneへ移動する。
- GUI終了後もプロセスを維持する。Window間でWorkspaceを共有し、同じWorkspaceは同時表示しない。

## 画面構造（概念図）

```text
┌─────────────────────────────────────────────────────────────┐
│ uiterm                                                      │
├─────────────────────────┬───────────────────────────────────┤
│ Workspaces Agents Tasks │ uiterm / Development              │
│                         ├───────────────────────────────────┤
│ ▾ uiterm                │ Codex — Workspace管理の実装       │
│   Development       !   │                                   │
│   Review                │ Permission required               │
│   Terminal              │                                   │
│ ▾ dotfiles              ├─────────────────┬─────────────────┤
│   Development           │ Claude Code     │ cargo build     │
│   Nix build             │ Review          │ Compiling...    │
│ ▸ Sasayaki              │                 │                 │
└─────────────────────────┴─────────────────┴─────────────────┘

Agents                       Tasks
Codex                        Release build
Workspace管理の実装          uiterm · 実行中
uiterm / Development         Unit tests
承認待ち                     uiterm · 成功

Claude Code                  Nix build
設定ランタイムのレビュー     dotfiles · 失敗
uiterm / Development         Frontend server
作業中                       Sasayaki · 稼働中
```

図は情報構造を示す例であり、ピクセル仕様ではない。実装時は小さな状態インジケーター、簡潔なタイトル、補助情報の控えめな表示を基本とする。カードの多重化、常設のOverview、過度なフィルターを避ける。色だけで状態を伝えず、意味のあるアイコン、アクセシビリティ名、必要時の文字情報を用いる。サイドバーの幅・配色・余白は実装後に調整する。

## 表示と状態の契約

- Workspaces: Tab内の全Paneの状態を参照する。承認待ちや失敗が折りたたまれたWorkspace内でも見落とされないようにする。集約の優先順位は未決定。
- Agents: エージェント製品名、作業タイトル、端末タイトルは別の情報。対応元から作業タイトルが得られない場合は不明・未設定として扱い、CLIの起動を妨げない。
- Tasks: 管理対象の実行IDと結果を紐付ける。シェルの終了コードとシェル内コマンドの終了コードを混同しない。再実行は取得済みの実行定義に対する明示操作とし、不明なコマンドを画面から推定して実行しない。未対応の通常端末からの自動検出は保証しない。
- プログラム状態（working、blocked、idle、done、error、unknown等）、PTYの生存、ユーザーによる結果確認は別概念。状態報告の欠落・古い情報・再接続中は確定状態として扱わない。
- ビルド進捗・サーバーポートは信頼できる報告がある場合だけ表示する。GUI終了中も実行は続き、再接続後に状態を同期する。
- 状態とレイアウトの更新は共通Actionと状態モデルを経由する。表示モードごとの別の端末所有権を作らない。

## 参考にしたアプリと採用範囲

| アプリ・根拠 | 取り入れる考え方 | そのまま採用しない部分 |
| --- | --- | --- |
| [T3 Code](https://github.com/pingdotgg/t3code/blob/v0.1.14-nightly.20261130.5508/docs/user/thread-sidebar.md)（2026-12-01 JSTのNightly） | 作業タイトルの優先、確認すべき作業の視認性 | Thread中心のデータモデル、外観のコピー、状態別の強制移動 |
| [Orca](https://github.com/stablyai/orca) | 作業環境と端末の関連付け、独立した実行環境 | worktreeを必須にする構成 |
| [Paseo](https://github.com/getpaseo/paseo/blob/main/docs/terminal-activity.md)、[Service Proxy](https://github.com/getpaseo/paseo/blob/main/docs/service-proxy.md) | 端末の状態報告、タスクと常駐サービスの扱い | 独自エージェントUI、HTTPプロキシの先行実装 |
| [bb](https://github.com/get-bb/bb/blob/main/docs/system-overview.md) | 実行環境と作業単位の分離 | 独自の会話・委譲・プラグイン基盤 |
| [Herdr core v0.1.22](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/README.md) | PTY、イベント、状態報告、再接続 | HerdrのTUIをGUIの外観として再現すること |
| [TUIOS](https://github.com/Gaurav-Gosain/tuios/blob/main/docs/PROGRAM_STATUS.md)・[Rex Program Status](https://www.superlogical.com/rex/docs/build/program-status) | エージェントに限らないプログラム状態の共通化 | 同じデーモンや画面構造を再実装すること |
| [muxel](https://github.com/ProjectHax/muxel/blob/master/CLAUDE.md) | 永続メタデータと実行時状態の分離 | 描画エンジンの変更 |
| [Zed Tasks](https://zed.dev/docs/tasks)・[VS Code Tasks](https://code.visualstudio.com/docs/debugtest/tasks) | 実行定義、再実行、結果管理 | エディター向けの全機能を先行実装すること |

競合調査は公開資料・リポジトリの仕様を根拠とする。実機比較や各アプリの全ソース監査は行っていない。上記リンクのうちmain/masterは可変であり、外観や最新版の完全一致を保証する資料ではない。

## 未決定・実装順序

Tabの自動命名・手動上書きの優先順位、複数エージェントがいるPaneの扱い、プロバイダーごとのタイトル取得、タスク自動検出・定義形式、完了履歴の保持上限・削除、再実行の詳細、通知・ピン留め・並べ替え、worktreeの自動作成・削除は未決定。ユーザーが選んでいないメインPane方式や自動分類を確定事項にしない。

Phase 3は独立実行環境・共有レイアウト・Workspaces表示と対象Paneへのナビゲーションを優先する。Phase 5でエージェントとタスクの情報取得・管理を実装し、Agents・Tasksを利用可能にする。3モードはMVPの最終構成であり、未完成のモードを先行公開する必要はない。
