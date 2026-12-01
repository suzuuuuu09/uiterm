# GUIから独立した永続ローカルセッション

Issue #29のPoC。基準は `origin/main` の `647020d202015a61e8bdcb1c07b25297800e25f9`。herdr-core v0.1.22（`6e2984629fcd600b0165f69b2e5b0bda5985ec1c`）を使用した。macOS 15.5（24F74）、Apple M3で2026-12-01に検証した。 [Issue #29](https://github.com/suzuuuuu09/uiterm/issues/29)

## 採用構成

短命の制御CLIがプロファイル単位のcoreを起動し、端末の作成・列挙・停止を行う。coreはholderにPTYと子プロセスを任せ、端末状態と画面・履歴を管理する。GPUIは端末ごとに既存のFramed Mode経路を使う。GUIの終了では、その接続と入力用viewerのロックを解放する。再起動時に同じcore IDと操作ラベルを照合し、既存端末の画面・履歴を取り直す。

| 構成 | 検証結果と判断 |
| --- | --- |
| 現行の専用supervisor | GUIのstdinが閉じると、supervisorがcoreに停止を要求してPTYを回収する。隔離診断に必要な構成として維持する。 |
| v0.1.22の `server start` と既存holder | 採用。macOSではcore自身の一時launchd起動経路を使う。GUIの終了・SIGKILLを経てもPTYが継続した。coreを強制終了するとholderがcoreを再起動し、同じPTYを引き渡した。 |
| GUIから独立したuiterm専用supervisorまたは常駐OSサービス | 今回の寿命分離とcore復旧は既存core・holderで成立した。監視プロセスを追加する判断材料は得られなかった。 |
| Herdr TUIのServerを使用 | PR #31ではHerdr 0.9.5の公式アタッチ経由で同じPTYへの復帰を確認した。今回のcoreは公開Framed ModeでGPUIと直接接続でき、Herdr TUIのServerや中継CLIを組み込む必要はない。 |

設計上の前提はPR #28のADR-0013とPhase 3計画を用いた。 [PR #28](https://github.com/suzuuuuu09/uiterm/pull/28)・[PR #31の検証結果](herdr-session-sharing.md)

### 所有権と停止

- `/tmp/uiterm-poc-<uid>/<profile>/hc.sock` を使う。プロファイルディレクトリは所有UIDとモード0700を確認し、coreの設定・状態・ランタイムを隔離する。名前はASCIIの英数字、ハイフン、アンダースコアで1～32文字。ファイルシステム上の名前と大文字・小文字が異なる指定は拒否する。
- プロファイルのファイルロックで作成・照合・停止を直列化する。操作名ごとのviewerロックにより、同じ端末へのPoC GUIからの二重入力を避ける。競合したコマンドは終了コード1を返す。ファイルロックはプロセス終了で解放される。
- 制御接続とFramed Mode接続それぞれの `hello` で、保存済みのcore IDと固定版のバージョンを照合する。無応答はタイムアウトとして扱う。起動前に接続が拒否された場合は、以前に確認したソケットと同一のときにcoreの古いソケット回収を利用する。比較にはデバイス・inode・変更時刻を使う。
- 記録した操作名を一意な `uiterm_operation` ラベルとして `terminal.run` に渡す。記録にはcore IDを含め、要求送信前に確保する。同じ操作名は、その世代では応答喪失後も再送できない。`inspect` はラベルと世代を照合する。まだ列挙に現れない場合は結果不明を返す。端末に `keep=false` を指定し、プログラムの再実行を抑止する。
- `kill NAME` はラベルで照合した端末だけを止め、coreの終了記録を残す。`stop` は指定プロファイル全体を停止する。停止応答後に接続のEOF、coreロック解放とholderソケットの消失を待ち、状態と操作記録を回収する。coreが報告するholder PIDとOSが返すソケット接続先のPIDを照合し、所有を確認したソケットを記録する。停止時にそのソケットが残った場合は、同一性と接続拒否を確認して取り除く。手動起動では所有を確認できないholder候補を上流coreに渡さない。安全に照合できない場合は状態を保持する。プロファイルとviewerのロックファイルは競合防止のため保持する。

holder自身によるcoreの自動復旧は上流v0.1.22が担当する。上流は同じ専用ディレクトリを探索するため、同一UIDの外部プロセスからもこのディレクトリへの書き込みを避ける。

[制御実装](../../src-gpui/src/persistent.rs)・[Framed Mode接続](../../src-gpui/src/herdr.rs)・[core v0.1.22のRPC](https://github.com/herdrdev/herdr-core/blob/v0.1.22/schema/released.openrpc.json)

## 再現手順

`nix develop` に入り、Rustリリースビルドと試験を実行する。試験は毎回ランダムなプロファイル名、専用HOME、XDG設定・状態・データディレクトリを使用する。GUIモードはmacOSのログイン済みデスクトップとアクセシビリティおよびSystem Eventsのオートメーション権限が必要。

```sh
cargo build --locked --release --manifest-path src-gpui/Cargo.toml
python3 -B poc/persistent-session/probe.py src-gpui/target/release/uiterm
python3 -B poc/persistent-session/probe.py src-gpui/target/release/uiterm --macos
```

手動検証では、Nix開発シェルで検証専用の名前を作り、2つの操作名で別々の端末を開く。GUIの起動コマンドの復帰を確認した後、同じ指定で開き直す。

```sh
profile="poc-$(uuidgen | cut -c1-24)"
uiterm=./src-gpui/target/release/uiterm
"$uiterm" session "$profile" run alpha /bin/sh
"$uiterm" session "$profile" run beta /bin/sh
"$uiterm" session "$profile" list
"$uiterm" --persistent-session "$profile" alpha
"$uiterm" --persistent-session "$profile" beta
"$uiterm" session "$profile" inspect alpha
"$uiterm" session "$profile" kill alpha
"$uiterm" session "$profile" stop
```

`stop` はこのプロファイル内の実行中プログラムをすべて終了する。coreに接続できない場合、`stop` は状態を保持する。holderがPTYを保持していることがあるため、`session "$profile" start` で同じcoreを復旧してから `stop` を再実行する。所有を確認できないholderソケットが残っている場合は手動起動を拒否して状態を保持する。旧版のholder記録は所有確認に使わないため、旧版のプロファイルは更新前の正常停止を推奨する。復旧後に端末を調査するには `list` と `inspect` を使う。`run` の結果が不明な場合も同じ操作名を `inspect` で照合する。

NixOS/Hyprlandでは同じビルドとヘッドレス試験を行い、Waylandセッション内の端末から手動手順を実行する。GUIを閉じる経路と、起動時に記録したGUI PIDだけをSIGKILLする経路で試す。別々のシェル変数に一意な値を入れ、長時間コマンドの継続出力と、再接続後の日本語IME・リサイズを確認する。

## 検証結果

| Issue #29の条件 | 結果 |
| --- | --- |
| 2つのPTY、通常終了、SIGKILL、再接続 | macOSのGPUIで最終ウィンドウを閉じる操作、OSの正常終了要求、Cmd+Q、SIGKILLを実行。両PTYでcore ID・操作ラベル・アドレス・作成時刻・PIDが継続し、別々のシェル変数を含む新しい出力を確認した。開き直したGUIから既存シェルへキーを送り、同じ変数を含む応答を確認した。起動元プロセスは通常終了で0、SIGKILLでシグナル終了を観測した。 |
| 試行ごとの識別 | プロファイル、2つのシェルの固有値、終了・再接続後に要求する出力値を毎回生成した。過去の出力やPIDだけでは成功条件を満たせない。 |
| 同時起動と応答喪失 | 2つのCLIから同じ操作名で同時に起動し、1件が成功した。Unixソケット中継でcoreが作成を確定した後の応答だけを破棄し、`inspect` で同じ端末を確認した。同名再送は拒否された。holderの所有情報を書き込めない場合も、確定済みの作成結果をCLIから受け取れた。 |
| 無応答とソケット回収 | coreをSIGSTOPして応答を止めてもソケットのinodeとcore PIDを維持した。未確認のソケットは接続待機中・停止済みの両方で保持した。確認済みのcoreが残した古いソケットから復旧した。 |
| 障害と分離 | coreのSIGKILL後は同じholderが新しいcoreへPTYを引き渡した。別プロファイルでholderをSIGKILLした場合、端末は `holder_lost` で終了し、再実行されなかった。元のプロファイルの端末は継続した。 |
| 個別停止と全停止 | 片方の停止後ももう片方の新規出力を確認。全停止と同時の作成を排他した。全停止後にcoreのロック解放、core・holderのソケット、PTY・holderプロセス、core状態の回収を確認した。holder障害で残った識別済みソケットも、別プロファイルの全停止で回収できた。 |
| macOSの自動検証 | Rustfmt、Clippy、Rustテスト88件、隔離PTYのfish・Neovim・Codex互換テスト1件、デバッグ・リリースビルド、ヘッドレスおよびmacOS GUI PoC、現行のmacOS終了回帰6ケースに成功した。 |
| Linux | Flakeの `x86_64-linux`、`aarch64-linux` の評価に成功した。PRの `0273880` ではUbuntu Rust CIのテストと開発ビルド検査に成功した。Linuxリリースビルド、NixOS/Hyprland実機検証は未実施。 |

[ライフサイクル・障害試験](../../poc/persistent-session/probe.py)

## 性能比較

下表はPoCの初回検証時の値。macOSで、基準コミットとPoCを同じNix開発シェルのリリースビルドで比較した。Menlo、単一PTY、同じPython応答プログラムを使った。両GUIに104列×32行を指定し、アイドル計測後の入力サンプルで読み取ったPTYは両構成とも55列×46行だった。現行 → PoC → PoC → 現行 → 現行 → PoC の順で計測し、下表の「入力可能」は操作開始からGUI経由のキー受信を確認するまでを指す。PoCの新規起動の数値にはCLIでのcoreとPTYの起動時間を含む。入力可能の計測は25 ms間隔でファイルをポーリングするため上限値になる。

CPUは約5秒間の累積CPU時間差から計算し、1コアを100%とする。RSSは区間の始点と終点におけるプロセス合計の平均で、共有ページを含む。既存の `bench-app.py` とPR #31で追加された集計を使い、GUI、その子プロセス、対象ソケットを保有するcore・holderとその子プロセスを含めた。入力遅延はGUI PIDへのキーイベント送信からPTY内の1バイト読み取りまでを各試行24回測定した。描画までの遅延は含まない。

| 試行 | プロセス数 | Window表示 ms | 入力可能 ms | 再接続で入力可能 ms | CPU % | RSS MiB | 入力 p50 ms | 入力 p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 現行 1 | 5 | 166.10 | 360.67 | — | 5.09 | 90.04 | 2.471 | 7.113 |
| PoC 1 | 4 | 315.60 | 346.25 | 264.41 | 5.68 | 87.51 | 2.178 | 6.547 |
| PoC 2 | 4 | 270.37 | 301.01 | 227.72 | 5.48 | 87.45 | 1.055 | 4.859 |
| 現行 2 | 5 | 155.14 | 245.97 | — | 2.55 | 90.41 | 0.972 | 3.589 |
| 現行 3 | 5 | 198.09 | 287.73 | — | 4.31 | 90.42 | 1.497 | 5.535 |
| PoC 3 | 4 | 347.40 | 378.08 | 211.78 | 5.12 | 87.09 | 1.152 | 5.011 |

新規起動から入力可能になるまでの中央値は287.73 msから346.25 ms。PoCで既存PTYに戻る場合は中央値227.72 msだった。常時稼働するプロセス数は5から4、RSS中央値は90.41 MiBから87.45 MiBになった。CPU中央値は4.31%から5.48%に上がり、入力p95の中央値は5.535 msから5.011 msに下がった。各構成3試行のため、CPU・入力遅延の恒常的な差は判断できない。

レビュー対応後のスクリプトは、新規接続と再接続の準備確認で、応答が得られるまで約50 ms間隔でキーを送る。「入力可能」には次のキー送信までの待ち時間が含まれ得る。入力遅延の24サンプルは各1回の送信で測る。PoC単独の再試行では、試験側で最初のキー送信を意図的に省いても次の送信に応答した。比較の再実行では55列×46行と84列×46行が混在し、同一条件の比較結果は得られなかった。現在のスクリプトは入力遅延の24サンプルで実測したグリッドが試行内・試行間で一致することを検査する。初回接続準備時のグリッドは別に出力する。

レビュー修正後の再計測は macOS で各構成3試行。入力遅延を測る時点のPTYは全試行で84列×46行だった。接続準備時の最初のキー応答は84〜104列で、起動時間と入力遅延の計測は異なる段階で行った。

| 構成 | 入力可能 ms | 再接続で入力可能 ms | CPU % | RSS MiB | 入力 p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 現行 | 365.68 | — | 5.30 | 96.09 | 3.676 |
| PoC | 303.64 | 222.29 | 2.96 | 83.30 | 4.388 |

同じ開発シェルで基準のソースを別ディレクトリに展開してリリースビルドし、比較スクリプトに両バイナリを渡す。

```sh
base=$(mktemp -d /tmp/uiterm-baseline.XXXXXXXX)
git archive 647020d | tar -xf - -C "$base"
cargo build --locked --release --manifest-path "$base/src-gpui/Cargo.toml"
cargo build --locked --release --manifest-path src-gpui/Cargo.toml
python3 -B poc/persistent-session/measure.py \
  "$base/src-gpui/target/release/uiterm" src-gpui/target/release/uiterm
```

## 残課題

- 製品移植では、OS標準の状態保存先と短いランタイムパス、起動前から残る操作記録の管理、全停止の確認UIを決める。PoCの保存先は一時ディレクトリで、OS再起動・ログアウトをまたぐ保証は範囲外。
- 応答を確認できなかった停止、所有情報を保存する前に失われたholder、外部から変更された状態では復旧手順と利用者向けの通知が必要。coreクラッシュ後はPTYが継続しても、上流の復旧仕様上、以前の画面履歴が部分的になる場合がある。
- GUIのウィンドウはPTYへの接続が完了する前に表示される。接続準備中の入力は受理されないため、接続完了を表示上も判別できるか追加検証する。
- 復旧したcoreへの同一ウィンドウ内の再接続操作、実IME、NixOS/Hyprland、複数Paneでの長時間負荷、core更新は追加検証が必要。Workspace UIへの移植は後続の作業で扱う。
