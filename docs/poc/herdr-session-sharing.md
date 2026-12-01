# Herdr TUIとuitermのセッション共有

2026-12-01。uitermは `origin/main` の `442d47333e5898a453e9aa735c8765ad8a1ba147`。Herdr TUIの実行試験は v0.9.5、製品側は Nix で固定された herdr-core v0.1.22 を使用した。Herdr TUIの最新公開ソースは `e8d7d9705a7a2c89cef4dd42079379f05685af87`、herdr-coreは `9b1208b513ec9390d7007a186767121cdbe996fb` まで確認した。TUI v0.9.5のソースは `2ecf19a92fc3a7fff75b6ce3655ef04f4625ec01`。 [Herdrリリース](https://github.com/herdrdev/herdr/releases/tag/v0.9.5)・[herdr-core変更履歴](https://github.com/herdrdev/herdr-core/blob/9b1208b513ec9390d7007a186767121cdbe996fb/CHANGELOG.md)

## 結論

Herdr ServerがレイアウトとPTYを所有する構成なら、同じセッションを共有できる。公開Socket APIでWorkspace・Tab・PaneとAgentの状態を読み、同じ端末IDを公式CLIで開ける。macOSのuitermでキーを送り、通常終了・強制終了の後にHerdr TUIから接続し直して、同じシェルPIDとシェル内だけに保持した値を確認した。Codexも未認証の起動画面を操作し、同じプロセスへの復帰を確認した。

**Phase 3では現行のherdr-core構成を維持する。** Herdr TUIとの相互操作を提供する場合は、明示的に指定した外部HerdrのPaneを公式CLIで開く機能から始められる。セッション全体をuitermのネイティブUIで共有する製品機能は、Pane単位の時点表示と入力権限、バージョン互換のコストを受け入れる別の設計判断とする。

## 通信と状態の所有者

| 接続面 | 内容 | 互換性の扱い |
| --- | --- | --- |
| TUIの公開Socket API | Unixソケット上の行区切りJSON。 `ping`、`session.snapshot`、`events.subscribe`、レイアウト操作、`pane.read`、`pane.send_input` 、`agent.get` 等。 `herdr api schema --json` でインストール済みバイナリのスキーマを取得できる。 | 外部連携の入口。 `pane.read` は画面や履歴の抽出。対話描画のフレーム、端末モード、入力・リサイズ権の取得には別の接続面を使う。 |
| 公式の単一端末CLI | `terminal attach <terminal_id>` は端末用に描画済みANSIを出力する。 `terminal session observe/control` は連番・寸法・全画面フラグ付きのbase64 ANSIをNDJSONで出す。controlは入力・リサイズ・スクロール・マウス・releaseを受け取る。 | CLIは公開。ソケットに直接接続する下位経路は `TerminalHello` と `AttachTerminal/ObserveTerminal/ControlTerminal` を使い、0.9.5では内部バージョン22の一致が必要。異なる版間での直接接続を保証する契約はない。 |
| TUIのクライアント描画用ソケット | 制御APIとは別経路。長さ付きbincodeフレーム上に世代1の `endpoint.hello.v1` / `endpoint.welcome.v1` があり、snapshot・surface・semantic input・blob codec、利用可能なメソッド・能力を交渉する。レイアウトの投影とPaneの画面・差分・カーソル・装飾などを転送する。 | upstreamが同世代の公式クライアントとサーバーに互換性を設計している。第三者向けの安定したRust SDKとして公開されているかは確認できなかった。ネイティブのセル描画、差分適用、再同期、意味的入力を実装する方式。 |
| herdr-core | JSON-RPC 2.0。 `hello` でFramed Modeを交渉し、 `terminal.attach` のチャネルで初期画面・履歴、PTY出力、credit、入力・リサイズ・フォーカスを扱う。GUI側VTでの端末応答は交渉済みの場合に専用フレームで送る。 | coreの公開契約。PTY・holderと端末状態を管理する。herdr-core単体にTUIのWorkspace・Tab・分割木の正本はない。 |

根拠は [Socket API](https://herdr.dev/tui/docs/socket-api/)・[直接アタッチ](https://herdr.dev/tui/docs/persistence-remote/#direct-terminal-attach)・[公式CLI実装](https://github.com/herdrdev/herdr/blob/v0.9.5/src/client/terminal_sessions.rs)・[endpointの互換性契約](https://github.com/herdrdev/herdr/blob/v0.9.5/src/protocol/endpoint.rs)・[wire定義](https://github.com/herdrdev/herdr/blob/v0.9.5/src/protocol/wire.rs)・[herdr-core Framed Mode](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/README.md) を参照。

### 構成の同期

公開API側で先に購読を開始し、応答を得てから別接続でスナップショットを取得する。通知は再読込の契機とし、スナップショットを正本として差し替える。通知とスナップショットの共通シーケンス境界がなく、購読項目をまたいだ順序は保証されない。 `events_lost`・切断時は入力を止め、購読し直して対象端末の同一性を再照合する。結果不明の変更やキー入力の自動再送は二重実行につながる。

実際にPaneを別Workspaceへ移動すると `w1:p2` から `w2:p3` へ変わったが `terminal_id` は同じだった。Paneの位置はスナップショットのIDで扱い、実行中PTYはサーバーの同一性と `terminal_id` の組で照合する。また0.9.5では購読指定が `workspace.created`、受信したライフサイクルイベント名は `workspace_created` で、Agent状態は `pane.agent_status_changed` のままだった。リリースごとの実データで検証する。 [購読・再同期の契約](https://herdr.dev/tui/docs/socket-api/#event-subscriptions)・[イベント型](https://github.com/herdrdev/herdr/blob/v0.9.5/src/api/schema/events.rs)

### 上流計画

公開Issue・PRを `herdr-core`、`migration`、`switch to herdr-core`、TUI関連の件名で検索し、両リポジトリのソース・変更履歴と照合した。TUIのCargo構成には組み込みのVTとPTY実装があり、0.9.5と調査時点のmasterでherdr-coreへの置き換えは確認できなかった。TUIとデスクトップ間の共有要望 #5945 とcore向けTUI要望 #6101 は #5944 に集約されている。#5944 は調査時点で公開・未解決で、移行時期や実装PRを示すメンテナーの決定は確認できなかった。Herdr.appはcore側の製品であり、その進展だけで既存TUIのPTYと互換にはならない。 [共有の要望](https://github.com/herdrdev/herdr/issues/5945)・[core向けTUIの要望](https://github.com/herdrdev/herdr/issues/6101)・[追跡Issue](https://github.com/herdrdev/herdr/issues/5944)・[TUIの依存関係](https://github.com/herdrdev/herdr/blob/e8d7d9705a7a2c89cef4dd42079379f05685af87/Cargo.toml)

## 方式比較

| 方式 | 実装規模と互換性 | 性能 | 保守性と将来性 |
| --- | --- | --- | --- |
| 1. Herdr ServerのネイティブGUIクライアント | 中〜大。公開APIと公式control CLIを組み合わせると選択Paneの画面・操作は実装可能。全体を同時描画する場合は複数surface、履歴、入力・フォーカス、画像、codec交渉の実装が増える。Herdr ServerをレイアウトとPTYの所有者にすることで既存TUIと同じ実体を参照できる。 | control CLIは描画済みANSIをJSON/base64にしてさらにVTで処理する。endpointのセルフレームなら再パースを省けるが、画像・複数Pane・差分復旧を含めて別途計測が必要。 | 明示的な接続モードなら既存ローカルセッションから独立できる。GUIの独自レイアウトとHerdrのレイアウトの両方から同じPaneを変更できる設計は避ける。 |
| 2. Herdr TUIをherdr-coreにつなぐ | 大。TUIのPTY、VT、状態検知、再接続、レイアウト所有を移植するか、別TUIが必要。既存TUIが保持中のPTYを別ランタイムへ移す公開手段は確認できなかった。 | プロセスの配置次第で描画の重複を避けられる。繋ぎ替えだけで比較できる現行経路はない。 | upstreamの正式移行があれば再評価。下流でTUIをforkして更新を追う費用が大きい。 `hc attach` で同じcore端末をCLI操作する部分は既に可能。 |
| 3. uitermで二つのバックエンドを製品化 | 大。外部Herdrの所有・ID・操作と、uitermの所有・ID・操作の両方を見せる。各操作の可否、削除の影響、永続化・復旧が別。バックエンドを切り替えて実行中PTYが移るわけではない。 | 個々の経路を最適化できる。両方を同時に起動・購読したときのリソースも要測定。 | プラットフォーム、バージョン、終了、IME、エージェント連携の試験が増える。共通化は同じ挙動を確認した操作から進める。 |
| 4. 公開CLIで選択Paneを開く | 小。今回のPoC。公開APIで選択した端末IDを `herdr terminal attach` に渡す。全体のTUIが必要なら同じ隔離サーバーに普通のHerdr TUIを起動する方法もある。 | 現状のuitermを再利用するため専用core・中継PTY・Herdr CLIが加わる。下記の実測はこの方式。 | ソケットのバイナリ型を複製せずに運用できる。サーバーと同系統のCLIを使う必要があり、画面・履歴・入力体験は単一端末CLIの機能に従う。 |

既存の第三者実装SheprdはHerdr TUI系とherdr-core系を異なる端末バックエンドとして実装している。ネイティブGPUI接続の実例であり、同一PTYを二種類のデーモンが共有する根拠にはならない。 [Sheprdの端末バックエンド](https://github.com/sheprd-labs/sheprd/blob/3a1d71486274141ba9e4a268aa6b0653a2eba0b6/README.md)

### 入力と所有権

直接接続とcontrolは同じ所有者テーブルを使う。二つ目の直接接続は拒否され、明示的な `--takeover` で置き換えられる。リサイズのロックは端末ごとに付く。TUIのPane入力や公開Socket APIの入力まで排他にする契約はない。同時操作を許す製品機能にはサーバー側の共通入力権限が必要になる。現在のPoCではTUIをデタッチしてからGUIを開き、GUIの切断を確認して戻る。

GUIのフォーカス遷移では入力先の端末IDと接続世代を照合する。ローカルIMEの確定文字と未確定文字を分け、フォーカス移動前の変換が別Paneへ届かないことを実機で確認する。ANSIフレームは描画結果であり、原始PTY出力とは異なる。新しいネイティブクライアントで端末の自動応答を生成する場合は、Herdr側で処理済みの照会と二重送信しないようにする。 [直接接続と入力の処理](https://github.com/herdrdev/herdr/blob/v0.9.5/src/server/headless.rs)・[TUIのPane操作](https://github.com/herdrdev/herdr/blob/v0.9.5/src/server/client_shell.rs)

## 再現手順

Herdr 0.9.5とNeovimをPATHに置く。Herdrは `--herdr /絶対パス/herdr` で指定できる。PoCは毎回ランダムな専用HOME、XDG、設定、ローカルソケットを作り、終了時に自分が起動したデーモンだけにSIGTERMを送る。通常のHerdr設定と認証を引き継がない。テスト用ワークスペースの中だけで操作する。

```sh
nix develop --command cargo build --locked --release --manifest-path src-gpui/Cargo.toml
nix develop --command python3 -B poc/herdr-session-sharing/probe.py
nix develop --command python3 -B poc/herdr-session-sharing/probe.py \
  --uiterm src-gpui/target/release/uiterm --walkthrough
```

手動検証では、起動したHerdr TUIで `Ctrl+B` → `Shift+N` でWorkspaceを作成し、 `nvim --clean` などの対話プロセスを実行する。 `Ctrl+B` → `q` でTUIをデタッチし、対象のIDが表示されたらEnterで既存Paneをuitermに開く。端末内で入力し、ウィンドウを閉じてTUIに戻る。終了時はTUIをデタッチして `q` を入力する。ログインシェルがPATHを変更する環境では、NeovimやCodexを実行ファイルの絶対パスで起動する。

Codexの未認証画面を試すには、隔離TUIのPaneで `codex -c cli_auth_credentials_store=file -c check_for_update_on_startup=false` を起動し、ログイン画面のままデタッチする。uiterm側で下矢印のみを送って項目を切り替え、GUI終了後にTUIで同じ画面へ戻る。ログインやモデルへの送信はこの試験に含まれない。

macOSの自動試験と比較計測にはログイン中のデスクトップと、実行元アプリへのキーイベント送信権限が必要。ANSI配列の `a` キーを試験対象のGUI PIDに送る。

```sh
nix develop --command python3 -B poc/herdr-session-sharing/probe.py \
  --uiterm src-gpui/target/release/uiterm --macos
```

NixOS/HyprlandではWaylandセッション内の端末から `--walkthrough` を実行する。Neovimの入力だけでなく、Fcitx5/Mozcの未確定文字を残したフォーカス切り替え、確定・キャンセル、画面リサイズとスケール、貼り付け、Altキー、GUI強制終了時のTUI復帰を確認する。強制終了を試す場合は検証中のuitermのPIDを特定して、そのプロセスだけを終了する。

## 検証結果

| 項目 | 結果 |
| --- | --- |
| Workspace・Tab・Pane | TUIのキー操作で作ったWorkspaceの初期Tab・Paneを `session.snapshot` から取得。手動モードはTUIで選んだPaneを同じIDで開く。 |
| 画面・履歴・状態 | control CLIで既存シェルの画面フレームを受信。表示領域外へ押し出した行を `pane.read recent` で再取得。uitermの既存ローカル履歴にHerdr全履歴を移す処理は実装していない。追加するならサーバー側のスクロール位置を操作する。 |
| 入力・対話TUI | 同じPTYにcontrol CLIとmacOSのuitermから入力し、サーバー側の出力を確認。Neovim 0.12.6の起動、日本語入力、ファイル保存をcontrol CLIで確認。Codex CLI 0.172.0の未認証画面で、uitermの下矢印で選択を変更し、TUI復帰後も `pane.process_info` のCodex PIDとフォアグラウンドプロセスグループが同一だった。 |
| TUIとGUIの切り替え、GUI終了とクラッシュ | Cmd+Qで終了する場合とSIGKILLで強制終了する場合の両方で、TUIを開き直して同じ `terminal_id`、同じシェルPIDとシェル内の固有値を確認。 |
| サイズ・フォーカス・IME・競合 | controlで27行×91列に変更し、PTY内の `stty size` で確認。二つ目の直接入力クライアントは拒否された。TUIとGUIの交代運用で検証。日本語の文字列送信はOSのIME合成を経ていない。実IME、同時フォーカスと入力漏れは未検証。 |
| Agentと承認待ち | テスト用Agentが報告した `blocked` をスナップショットと購読で受信。承認待ちとユーザーへの質問はどちらも `blocked` に含まれ得る。Codexの実承認待ちの検出・承認送信は未検証。 |
| 追加・削除・移動の同期 | Workspace・Tab・Paneそれぞれの追加・移動・削除をAPIで実行し、各イベントを受信。別Workspaceに移動した端末の `terminal_id` 継続をスナップショットで確認。GUI側の分割ツリー描画とドラッグ操作は未実装。 |
| 切断・再接続・バージョン不一致 | GUI終了と強制終了後の再接続を確認。隔離サーバーは内部バージョン21の `TerminalHello` を拒否し、その後も操作可能。再接続では初期画面を取得する。ネットワーク障害・イベントあふれ・サーバー再起動は未検証。 |
| CPU・メモリ・応答 | macOS ARM64の製品リリースビルドで下記の比較を実施。 |
| macOS・NixOS/Hyprland | macOS 15.5、Apple M3で検証。CLI直接アタッチは公式にLinux対応。PoCで使用するUnixソケットとPTYはWaylandに依存しない。Flakeの全対象システム評価は通過。Linux用バイナリの実行とNixOS/Hyprland実機の入力・描画は未検証。 |

## 性能

Apple M3、macOS 15.5（24F74）。同じuitermのリリースバイナリ、既定フォント・ウィンドウ、実測84列×46行、単一端末、同じPython応答プログラムで比較。現行 → 共有 → 共有 → 現行の順で2セット計測した。共有時にはHerdr TUIクライアントを閉じた状態で、Herdr Server・対象シェルとHerdr CLIを製品の専用core・holder・supervisorに加えて集計した。RSSはプロセスごとの合計で共有ページを含み、各試行の開始・終了2点を平均した。CPUは約5秒間の累積CPU時間差を壁時計で割った値で、1コアを100%とする。子プロセスの集合が変わった観測は破棄して計測し直す。

入力は同じキーを各24回、macOSのPID指定キーイベントの送出直前から対象PTY内の `read(0, 1)` 直後までを計測した。表示更新、画面フレーム取り込みや描画の遅延はこの値に含めていない。p95はnearest rank。

| 試行 | プロセス数 | RSS MiB | CPU % | 入力 p50 ms | 入力 p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 現行 1 | 5 | 81.69 | 4.70 | 2.495 | 12.811 |
| 共有 1 | 8 | 108.08 | 6.07 | 3.275 | 5.493 |
| 共有 2 | 8 | 111.06 | 5.90 | 1.841 | 3.991 |
| 現行 2 | 5 | 81.07 | 5.49 | 3.281 | 11.311 |
| 現行 3 | 5 | 91.04 | 5.88 | 2.892 | 5.574 |
| 共有 3 | 8 | 148.09 | 6.66 | 3.836 | 8.004 |
| 共有 4 | 8 | 151.86 | 5.69 | 3.410 | 6.292 |
| 現行 4 | 5 | 93.20 | 4.70 | 2.959 | 5.530 |

前後の現行試行と対にすると、共有構成のRSSは約26〜59 MiB増えた。CPUは現行4.70〜5.88%、共有5.69〜6.66%で範囲が重なった。入力p95はセット間で大小が逆転した。連続出力、多Pane・画像、描画完了までの応答、Waylandの負荷は別測定が必要。スクリプトは試行ごとの入力24件もJSONで出力する。

## Phase 3とADRへの影響

- [ADR-0002](../adr/0002-adopt-herdr-core.md) と [ADR-0010](../adr/0010-evaluate-native-gpui-terminal.md) を基に、Phase 3の所有構成を継続する。uitermプロファイル内のレイアウトとPTYの寿命はPR #28の提案とIssue #29の検証で判断する。Herdrに直接アタッチできる結果は、製品のsupervisorがGUIから独立して動作することの検証には相当しない。 [PR #28](https://github.com/suzuuuuu09/uiterm/pull/28)・[ADR-0013案を含むPR時点の文書](https://github.com/suzuuuuu09/uiterm/blob/45e61f0b95bf6389bbb18e8e2dbbeea9bf062aaf/docs/adr/0013-persistent-local-sessions.md)・[Issue #29](https://github.com/suzuuuuu09/uiterm/issues/29)
- ADR-0014のWorkspaces・Agents・Tasks表示では、対応するセッションの正本を一つに絞る。外部モードを採用する場合、Herdr由来のデータはHerdr側を正本とし、Phase 3のローカルID、保存ファイル、明示停止と別のライフサイクルを定義する。Issue #30のブラウザ検証には接点がない。 [ADR-0014案を含むPR時点の文書](https://github.com/suzuuuuu09/uiterm/blob/45e61f0b95bf6389bbb18e8e2dbbeea9bf062aaf/docs/adr/0014-workspace-sidebar-projections.md)・[Issue #30](https://github.com/suzuuuuu09/uiterm/issues/30)
- 本格的な外部モードを採用する時点で、新規ADRに外部サーバーの識別と所有権、再同期、互換バージョン、フォーカス・入力権、終了の意味を記録する。選択Paneを順番に操作する範囲は現行のHerdrで実現できる。TUI・公開APIを含む厳密な相互排他や、既存TUIのPTYとレイアウトをherdr-coreへ移す機能には上流の共通契約が必要。
