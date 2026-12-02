# ADR-0012: ワークスペースの端末と専用coreの寿命

- Status: Superseded
- Superseded by: [ADR-0013](0013-persistent-local-sessions.md)、[ADR-0014](0014-workspace-sidebar-projections.md)
- Date: 2026-11-30

## Context

Phase 2では単一の `LiveTerminalView` が端末アタッチと専用supervisorを保持する。端末の再起動やウィンドウの終了に合わせてcore全体を停止できる。Phase 3では複数のPaneが同時に動き、Paneの削除、タブの切り替え、Windowの終了はそれぞれ異なる範囲に作用する。

herdr-core v0.1.22では、接続を外してもPTYは稼働を続ける。入力用viewerがなくなるとcoreはヘッドレス寸法を適用する。再アタッチでは画面・履歴を再送する。出力を消費しないviewerには滞留上限があり、超過分は画面再送に置き換わり得る。

## Decision

アプリごとに一つの専用coreを持ち、既存supervisorに監視と終了を委ねる。各Paneには独立したFramed Mode接続を割り当てる。WindowはWorkspace・Tab・Paneの階層と選択を所有する。coreは端末・プロセスの状態を所有し、uitermはPaneと端末アドレスの対応を実行中だけ保持する。

タブやWorkspaceの切り替えではアタッチとVT処理を維持し、非表示Paneの描画を止める。Paneを明示的に閉じるときはcoreの `terminal.kill` と `terminal.rm` を使う。アプリを終了するときは専用coreを停止する。保存された構成からは新規シェルを起動する。

## Alternatives Considered

- Paneごとに従来のguardを使うと終了の分離は容易だが、ランタイム・supervisor・coreをPane数だけ起動する。共有coreで端末単位の終了を利用できるため、プロセスの重複を避ける。
- 接続一本での多重化はソケット数を減らせるが、現行の単一チャネル実装からはRPC応答の振り分けとクレジット待ちの分離が必要になる。まず個別接続でFD数とCPUを計測する。
- 非表示中にアタッチを外すとuiterm側の出力処理量を減らせるが、PTY寸法の変更と履歴の再同期が発生する。アタッチを維持して読み取りだけを止める方式は、画面再送までの滞留と応答遅れが発生する。

## Consequences

coreの一時停止は同じアプリのすべてのPaneに影響する。既存supervisorによる復旧後は、各Paneが自分のアドレスに再アタッチできる。作成とアタッチの境界で失敗すると稼働中の端末が残り得るため、確定済みアドレスと作成ラベルによる照合を行う。非表示中もVT処理、関連するメモリと出力クレジットの管理が必要になる。採用判断は隔離coreの複数PTY検証、実IME、負荷計測に基づく。

## References

- [Phase 3 ワークスペース管理](../plan/phase3-workspace.md)
- [ADR-0002](0002-adopt-herdr-core.md)、[ADR-0010](0010-evaluate-native-gpui-terminal.md)、[ADR-0011](0011-gpui-terminal-actions.md)
- [herdr-core v0.1.22のviewerとリサイズ](https://github.com/herdrdev/herdr-core/blob/v0.1.22/crates/herdr-core/src/viewers.rs)、[公開RPC](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/released.openrpc.json)
