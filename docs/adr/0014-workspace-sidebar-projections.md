# ADR-0014: Workspace・Agent・TaskのGUI表示の分離

- Status: Accepted
- Date: 2026-12-01

## Context

uitermはCLI First, Not CLI Onlyを掲げるネイティブのターミナルである。CLIエージェントを専用チャットUIへ移さず、作業タイトル・状態・所属をGUIで把握したい。ビルドやテスト、開発サーバーも管理対象とする。単一Workspaceのツリーだけでは並行作業を見落とし、すべてを一画面に並べると情報過多になる。

## Decision

共有レイアウトの階層はWorkspace → Tab → Pane。WindowはWorkspaceの表示先に限定する。各Workspaceは基準ディレクトリを持てるが、端末の作業場所は固定しない。Tabは分割Paneを保持する作業領域である。

左サイドバーで次の3モードを切り替える。上部タブバーは設けない。

| モード | 単位 | 主な表示 |
| --- | --- | --- |
| Workspaces | Workspace内のTab | Workspace名、Tab名、必要な集約状態 |
| Agents | エージェントの実行対象 | Codex、Claude Code等の名前と作業タイトル、状態、所属 |
| Tasks | 対象となる実行タスク | タスク名、実行・終了結果、所属。取得できる場合のみ進捗・ポート |

Agents・TasksはWorkspace内の実体への別の入口であり、端末・PTY・レイアウトを複製しない。選択すると所属Tabを表示し、対象Paneへ移動する。別Windowで開かれていればそのWindowへ移る。独立したエージェントハーネス・チャットUI・タスク実行エンジンは導入しない。

状態と未確認・確認済みの区別、タイトル情報の取得元、タスクの識別・終了コードの取得を表示レイアウトから分離する。状態や進捗が得られない場合は不明として扱い、推測を確定情報にしない。固定版herdr-coreのOSC 7501とイベントは利用候補。未対応CLIの連携はPhase 5で検証する。

## Alternatives Considered

- Workspaceツリーに全Paneを表示する：分割数と同時作業数に応じて肥大化するため、WorkspacesはTab単位とする。
- AgentsとTasksを統合したActivityのみ：エージェントのタイトルとビルドの終了結果に異なる表示要求があるため、今回は分ける。
- Overviewや状態別ダッシュボードを常設する：情報の重複を避けるためMVPでは追加しない。
- T3 CodeのThread中心のUIをそのまま再現する：通常端末・分割レイアウト・CLIの自由度を優先するため採用しない。

## Consequences

3モードは同じ実行状態から導出する。Tabの自動命名、代表Paneの選び方、実行中CLIの検出方法、タスク履歴の保持・削除、状態による並べ替え、通知、worktree自動管理、細かな見た目は未決定。Phase 3でWorkspacesと共通のナビゲーション契約を実装し、Phase 5で利用可能なAgents・Tasksを提供する。未完成の操作を既定UIに出さない。タイトルの意味と取得元を混同しない。

## References

- [GUI仕様・競合調査の記録](../plan/workspace-ui.md)
- [Phase 3実装計画](../plan/phase3-workspace.md)
- [ADR-0013](0013-persistent-local-sessions.md)
