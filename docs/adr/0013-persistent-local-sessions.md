# ADR-0013: GUIから独立したローカルセッションの維持

- Status: Accepted
- Date: 2026-12-01
- Supersedes: [ADR-0012](0012-workspace-session-lifetime.md)

## Context

Phase 2の専用supervisorはGUI側のstdin切断で停止する。旧Phase 3案も最後のWindowを閉じるとcoreを停止し、再起動時に新しいシェルを作る設計だった。しかしCodexやClaude Code、ビルドなどの実行をGUIの終了で中断しないことが要件になった。単にレイアウトを復元することと同じPTYへ再接続することは異なる。

固定版herdr-core v0.1.22は端末の作成・終了・列挙・アタッチ、状態イベント、ラベルを公開する。viewerの切断は端末の終了ではない。最後の入力用viewerが外れるとヘッドレス寸法へ移行し、再接続時は画面・履歴を同期する。製品の現在の監視経路はこの要件を満たしていない。

## Decision

- 通常起動のローカル実行環境はGUIと独立した寿命を持つ。Windowの閉鎖、最後のWindowの閉鎖、Cmd+QなどのGUI終了は実行環境からの切断であり、PTYの停止ではない。GUIクラッシュ時も生存することを受け入れ条件とする。
- プロファイル内でWorkspaceと端末の管理を共有する。Windowは表示先でありWorkspaceの所有者ではない。同じWorkspaceを複数Windowで同時操作しない。別Windowで開こうとした場合は既存Windowへフォーカスする。
- herdr-coreをPTY・プロセス・実行状態の正とする。uitermは共有レイアウト・Paneと端末の対応・GUI状態を管理する。既存のcoreを利用できる限り別のPTYエンジンや常駐サービスの二重実装は行わない。独立した監視経路や追加の管理プロセスの必要性はPoCで決定する。
- 再起動したGUIは既存端末の同一性を照合して再アタッチする。端末が失われた場合は終了・切断・結果不明を区別して表示する。過去のコマンドやエージェントを自動で再実行しない。
- Pane・Tab・Workspaceの明示的な終了は対象の端末を停止する操作として扱う。実行中の処理を停止する範囲を明示し、失敗した端末の管理情報を残す。全セッションの停止はGUI終了とは別の明示操作とする。
- 通常起動のプロファイルは他のherdrインスタンスと隔離する。診断・隔離テストのcoreは従来どおり個別に回収する。ユーザーの既存herdrセッションを無断で取り込まない。

## Alternatives Considered

- アプリ終了と同時にcoreを停止する方式（旧ADR-0012）：実装は単純だが継続実行の要件に反する。
- Window閉鎖だけ維持しCmd+Qで停止する方式：明示的なGUI終了でも作業が失われるため採用しない。
- 常に終了確認を表示する方式：通常のGUI終了を安全な切断にできるため必須にしない。実行環境の明示停止時には影響範囲を示す。
- 独自PTYデーモンを実装する方式：herdr-coreの責務と重複するため採用しない。OSサービス化・起動方式は検証後に最小の構成を選ぶ。

## Consequences

GUI終了時のリソース回収と端末の停止を分離する必要がある。プロファイルの安定した識別、権限を限定したUnixソケット、同時起動・再接続・不明な作成結果の照合、GUIクラッシュ直前の保存、明示停止と再起動の競合を検証する。端末アドレス単独を永続的な識別子にしない。ラベルと実行環境の同一性を組み合わせ、旧セッションと新規端末を誤認しない。

GUI終了後の継続はOS再起動・ログアウト・スリープ中の実行やcore/holder自身のクラッシュ後の生存を保証しない。core更新時の無停止移行、外部herdr GUI/TUIとの共有、リモート接続、自動ログイン起動は今回の対象外。実装方式・保存先・ヘッドレス寸法・coreのアイドル終了方針はPoCで確定する。Acceptedは設計要件の採用を表し、実機検証の完了ではない。

## References

- [Phase 3 ワークスペース管理](../plan/phase3-workspace.md)
- [ADR-0002](0002-adopt-herdr-core.md)、[ADR-0014](0014-workspace-sidebar-projections.md)
- [herdr-core v0.1.22 RPC](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/released.openrpc.json)、[接続・イベント・状態](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/README.md)
- [Orcaの端末デーモン設計](https://github.com/stablyai/orca/blob/main/src/main/daemon/AGENTS.md)、[T3 Codeのバックグラウンドサービス](https://github.com/pingdotgg/t3code/blob/v0.1.14-nightly.20261130.5508/docs/user/background-service.md)
