# GPUI内蔵ブラウザの技術検証

[Issue #30](https://github.com/suzuuuuu09/uiterm/issues/30) の検証結果。基準は `origin/main` の `647020d202015a61e8bdcb1c07b25297800e25f9`。GPUI 0.2.2とherdr-core 0.1.22で、同じウィンドウ内に既存のライブ端末とWKWebViewを並べた。

**製品への採用は見送る。** macOSでは表示と入力を確認した。ネイティブWaylandでは現行のGPUIとWebKitGTKの公開APIをそのまま組み合わせて同じウィンドウ内に配置する経路がなく、XWaylandへ切り替える案は要件を満たさない。両OS共通の開発サーバー閲覧にはOS既定ブラウザを使う構成を推奨する。内蔵が再び必要になった場合は、macOSで上流GPUIのネイティブビュー合成、Linuxでテクスチャ合成型のWebViewを別々に評価する。

## 候補の比較

| 候補 | 同じGPUIウィンドウへの配置 | 依存関係・保守 |
| --- | --- | --- |
| WKWebViewをAppKitから直接使用 | macOSのGPUIネイティブビューに子ビューとして追加できる。WKWebViewのライフサイクル、ナビゲーション、権限とフォーカスのデリゲートを実装する | レンダリングエンジンはmacOSのシステムフレームワーク。更新はAppleのOS・WebKit更新に依存 |
| Wry 0.57.4経由のWKWebView | macOSで実測。GPUIのレイアウト座標を `set_bounds` に渡せる。ネイティブビューはGPUIの描画と別に合成される | PoCリリースバイナリは6,531,792 Bから7,010,176 Bに増加。WryはMIT/Apache-2.0。WryとAppKitアダプターの追従が必要 |
| WebKitGTKをGTKから直接使用 | GTKのコンテナを所有するアプリではネイティブWaylandで利用可能。GPUIの `wl_surface` を受け取って子ウィジェットとして描画する公開APIは確認できなかった | NixパッケージのWebKitGTK、GTK、libsoup、GStreamer、bubblewrap、libseccompなどが必要 |
| Wry経由のWebKitGTK | `build_as_child` はLinuxでXlibを要求する。`build_gtk` はGTKコンテナとGLibのイベント処理を要求する | WryのLinux経路ではWebKitGTK API 4.1とGTK 3を使う。GTKのフォーカス、IME、スケール処理がGPUI側と別になる |
| 別プロセスのブラウザ | OS既定ブラウザやGTKアプリの別ウィンドウならWaylandを維持できる。同一ウィンドウには描画を受け渡す仕組みが別途必要 | 既定ブラウザならuitermへのエンジン追加を避けられる。WPE WebKitやServo等からテクスチャを受け取る方式は、入力、IMEの候補位置、クリップボード、DPI、アクセス可能性、同期とクラッシュ処理の実装を要する |

Wryの `build_as_child` を使うmacOSでは、GPUIが親の `NSView` を提供し、Wryがその配下にWKWebViewを追加する。PoCはGPUIのcanvasが確定したポイント座標をWryに渡し、矩形が変わったときだけフレームを更新する。AppKitの子ビューは通常のGPUI描画より前に表示される。ブラウザの範囲にはGPUIのクリッピングやモーダルの重なり順が適用されないため、PoCでは操作バーを別の矩形に配置した。[GPUI 0.2.2 macOSウィンドウ](https://docs.rs/crate/gpui/0.2.2/source/src/platform/mac/window.rs)、[WryのWKWebView実装](https://github.com/tauri-apps/wry/blob/wry-v0.57.4/src/wkwebview/mod.rs)

LinuxのGPUI 0.2.2はWayland接続を `Connection::connect_to_env` で開き、GPUIが作った `wl_surface` を `WaylandWindowHandle` として返す。WryはXlib以外の子ウィンドウハンドルを拒否する。GTK経路でGDKから `wl_surface` を取り出せるのは、GTKが作成したウィンドウである。独立したWayland接続のオブジェクトIDを流用してGTKのサーフェスをGPUIの下に配置することはできない。同じ接続で `wl_subcompositor` を使う方式でも、WebKitGTKの描画、座席のフォーカス、IMEを扱う実装が必要になる。[GPUIのWaylandクライアント](https://docs.rs/crate/gpui/0.2.2/source/src/platform/linux/wayland/client.rs)、[ハンドル](https://docs.rs/crate/gpui/0.2.2/source/src/platform/linux/wayland/window.rs)、[WryのGTK実装](https://github.com/tauri-apps/wry/blob/wry-v0.57.4/src/webkitgtk/mod.rs)、[Waylandプロトコル定義](https://github.com/wayland-mirror/wayland/blob/main/protocol/wayland.xml)

### GPUIアプリの事例

- Zedは上流PR #67311でmacOSのネイティブビューをGPUIシーンに合成する経路を追加した。WKWebViewをペインに置きつつGPUIのダイアログを重ねる例がある。uitermが固定する0.2.2ではこのAPIを利用できない。[Zed PR #67311](https://github.com/zed-industries/zed/pull/67311)
- GPUI Kitの `gpui-webview` はWryを使い、LinuxではGTKのX11バックエンドを初期化してGTKイベントを処理する。GPUIのXCBハンドルからXlibハンドルを組み立て、Waylandハンドルは拒否する。[GPUI Kit PR #3395](https://github.com/longbridge/gpui-kit/pull/3395)、[WebViewガイド](https://gpui-kit.com/docs/webview/)
- MeridianはServoをGPUIへ埋め込むmacOSのブラウザ実装で、OSのWebViewを子ウィンドウにする方式以外の事例として参照できる。[Meridianソース](https://tangled.org/oppi.li/meridian)

## セキュリティと配布

- PoCのトップレベル遷移は起動時に指定した `http://127.0.0.1[:port]` と同じオリジン（ポート省略時は80）に限定する。資格情報付きURL、別ポート、外部リンク、ポップアップとダウンロードを拒否する。Webページへ特権IPC、PTY、コマンド実行、ローカルファイル用プロトコルを公開しない。遷移フィルターはサブリソース通信の遮断には使えない。同梱のHTTPサーバーはCSPでページの外向き通信を制限する。ローカルサーバーの出所は利用者が確認する。
- WKWebViewは `nonPersistent` データストアを使う。同じビューを非表示にして再表示するとページを保持する。製品化する際は、端末のセッションIDとブラウザのプロファイルIDを独立させ、ビュー間のCookie・ストレージ共有、消去の契約、プロセスのクラッシュ復旧を確認する。[AppleのデータストアAPI](https://developer.apple.com/documentation/webkit/wkwebsitedatastore/nonpersistent())
- macOSではカメラ・マイクの要求をWryのコールバックで拒否する。アップロード用のファイル選択はWryが別のAppKitデリゲートでシステムの選択ダイアログを開き、ユーザーが選択したファイルをページに渡す。ドラッグ操作、外部アプリ起動、ダウンロード、共有、権限ポリシーは製品化前に各エンジンで確認する。HTTPSを扱う場合は証明書エラーを既定で拒否し、ユーザー操作による外部ブラウザへの引き渡しを設計する。PoCはHTTPの同梱ページを対象にしたため、TLSエラー時の実機検証は未実施。[Wryの権限とナビゲーションAPI](https://github.com/tauri-apps/wry/blob/wry-v0.57.4/src/lib.rs)
- Linuxでは固定nixpkgs `2786a2a72088ecf32aea5b3ec52099e6a7cff78f` の `webkitgtk_4_1` が2.54.2、GTK 3が3.24.52、bubblewrapが0.13.1。x86_64-linuxのバイナリキャッシュで、WebKitGTKの出力はNAR 175.6 MiB、依存を含む全クロージャーは837.4 MiB（圧縮275.3 MiB）。既存のシステムと共有される依存を含む値。WebKitとGTKなどの依存にはBSD系・LGPL系等のライセンスが含まれ、配布形態に応じて各ファイルの通知・ソース提供条件を確認する。Nixロックの更新時はWebKitGTKのセキュリティ更新とbubblewrapによる隔離の有効化を確認する。[nixpkgsの定義](https://github.com/NixOS/nixpkgs/blob/2786a2a72088ecf32aea5b3ec52099e6a7cff78f/pkgs/by-name/we/webkitgtk_6_0/package.nix)、[WebKitGTKのセキュリティ情報](https://webkitgtk.org/security.html)

## macOSの再現手順

リポジトリルートで実行する。macOS 15.5、Apple M3、メモリ16 GB、内蔵Retinaディスプレイを使った。

```sh
nix develop --command cargo build --locked --release \
  --manifest-path src-gpui/Cargo.toml --features browser-poc
nix develop --command python3 poc/browser/measure.py --serve 8765
```

別の端末から、一時HOMEと表示するローカルURLを指定して起動する。

```sh
qa="$(mktemp -d /tmp/uiterm-browser-demo.XXXXXX)"
mkdir -m 700 "$qa/home" "$qa/config" "$qa/data" "$qa/cache" "$qa/runtime"
nix develop --command env HOME="$qa/home" XDG_CONFIG_HOME="$qa/config" \
  XDG_DATA_HOME="$qa/data" XDG_CACHE_HOME="$qa/cache" XDG_RUNTIME_DIR="$qa/runtime" \
  UITERM_BROWSER_POC_URL=http://127.0.0.1:8765/first \
  ./src-gpui/target/release/uiterm --minimal --cmd /bin/cat
```

上部の「表示」でブラウザを初めて生成する。「非表示」でそのビューを維持し、「破棄」で取り外す。「ページ」またはその入力欄をクリックするとWebViewへ移り、「端末」、左の端末のクリック、またはControl＋Option＋4で端末へ戻る。端末フォーカス中はControl＋Option＋1〜9が操作バーの左から順に対応する。URLは同じオリジンのURLをコピーし「URL貼付」で入力する。起動URLが無効な場合は標準エラーに案内を出し、端末を起動する。

1. 同梱ページの1・2をTabで選び、Returnで開く。「戻る」「進む」「再読込」でパスとページ内のカウンターを確認する。戻る・進むはWKWebViewの履歴APIを使う。
2. Webの入力欄でASCIIと日本語を入力し、変換中の表示・確定・キャンセルを確認する。IMEのテストには標準日本語入力とmacSKKを用いる。Web入力中に端末の内容と選択が変わらないことを確認する。Control＋Option＋4で戻り、端末側でも入力する。
3. 左右の領域を表示したままウィンドウ寸法を変える。WebのスクロールとGPUI端末の表示が独立し、ブラウザが操作バーにかぶらないことを確認する。
4. 表示・非表示・破棄・再生成を繰り返す。Web入力欄にフォーカスして⌘Qで終了し、別の起動ではウィンドウの閉じるボタンでも終了する。後述の計測スクリプトでも終了コードと残存プロセスを記録する。

### macOS実機の結果

| 確認項目 | 結果 |
| --- | --- |
| ローカルHTTP、URL入力、戻る・進む・再読み込み | URL貼付で `/first` から `/second` へ遷移。戻る・進むでパスが変わり、再読込でページ内カウンターが0に戻った |
| 配置、リサイズ、スクロール、HiDPI | 内蔵Retina上で幅を変えても右半分に追従し、ブラウザをスクロールして末尾を表示できた。混在DPIの外部ディスプレイは未検証 |
| キーボードとフォーカス | TabとReturnでリンクを操作できた。Web入力欄でのASCII入力とWeb側のキー操作中は端末に入力されず、端末のクリックまたはControl＋Option＋4で復帰できた。Caps Lockビット付きのキーイベントでも復帰と⌘Qでの終了を確認 |
| クリップボード | Web入力欄で⌘V・⌘A・⌘Cを使い、テスト文字列を貼り付け、選択、コピーできた。端末の表示・選択には変化がなかった |
| 日本語IME | 標準日本語入力とmacSKKで、Web入力欄の変換前のかなと変換候補の表示を確認。標準IMEはEscape、macSKKはControl＋Gで候補を取り消すと変換前の表示に戻り、PTYへの入力はなかった。両IMEでWeb入力欄と端末への確定も確認した。標準日本語入力は検証の間だけ有効にし、元の入力ソースへ戻した |
| ウィンドウ終了 | 閉じるボタンとWeb入力欄にフォーカスした状態での⌘Qで終了コード0。計測時の残存プロセスは性能計測の結果を参照 |

初期実装では、Web入力欄をクリックした後もGPUI側の端末にフォーカスが残り、⌘Aが端末のActionを実行した。PoC側のAppKitイベントモニターは、対象ウィンドウでWKWebViewがファーストレスポンダーを持つ場合に、GPUIの端末フォーカスを解除する。Control＋Option＋4はこの状態からAppKitとGPUIの双方を端末へ戻す。Wryの子WebViewが処理しないCommandキーの編集操作は、AppKitの編集ActionをWebのレスポンダーに渡す。WebViewフォーカス中の⌘Qも、端末と同じ終了処理を要求する。アプリ共通ショートカットとの共存は製品化前の設計課題。[Wryの子WebViewのキー処理](https://github.com/tauri-apps/wry/blob/wry-v0.57.4/src/wkwebview/class/wry_web_view.rs)

## NixOS / Hyprlandの確認手順

ARM64・x86_64 LinuxのNix開発シェルを `nix flake check --no-build --all-systems --no-write-lock-file` で評価した。NixOS機がオフラインだったため、Linuxのビルド、Hyprland実機、Fcitx5/Mozc、分数スケール、性能は未検証。

Hyprlandのセッション内で、元のWaylandソケットを絶対パスで指定し、検証用のHOMEとXDGへ切り替える。

```sh
nix develop --command cargo build --locked --release \
  --manifest-path src-gpui/Cargo.toml --features browser-poc
case "${WAYLAND_DISPLAY:?Hyprlandのセッション内で実行してください}" in
  /*) qa_wayland="$WAYLAND_DISPLAY" ;;
  *) qa_wayland="${XDG_RUNTIME_DIR:?}/$WAYLAND_DISPLAY" ;;
esac
qa="$(mktemp -d /tmp/uiterm-browser-wayland.XXXXXX)"
mkdir -m 700 "$qa/home" "$qa/config" "$qa/data" "$qa/cache" "$qa/runtime" "$qa/state"

run_qa() {
  nix develop --command env -u DISPLAY -u WAYLAND_DEBUG \
    HOME="$qa/home" XDG_CONFIG_HOME="$qa/config" XDG_DATA_HOME="$qa/data" \
    XDG_CACHE_HOME="$qa/cache" XDG_RUNTIME_DIR="$qa/runtime" XDG_STATE_HOME="$qa/state" \
    WAYLAND_DISPLAY="$qa_wayland" UITERM_BROWSER_POC_URL=http://127.0.0.1:8765/first \
    "$@" ./src-gpui/target/release/uiterm --minimal --cmd /bin/cat
}

run_qa WAYLAND_DEBUG=client
```

この起動では入力せず、`hyprctl clients -j` の対象PIDで `xwayland: false`、Waylandトレースで `wl_compositor.create_surface` と `xdg_wm_base.get_xdg_surface` を確認して閉じる。PoCはWaylandハンドルを検出すると `native Wayland handle has no GTK container; terminal only` を出し、端末を起動する。

`run_qa` でトレースを無効にして起動し直し、Fcitx5/Mozc、コピー・ペースト、分数スケールでのリサイズを確認する。WaylandトレースにはIMEの文字列が含まれ得るため、IME確認時は無効にする。独立したGTK版のWebKitGTKアプリでも同じセッションで `GDK_BACKEND=wayland` と `xwayland: false` を確認すれば、GTK内での動作とGPUIへの埋め込みの制約を切り分けられる。

## 性能計測

計測対象は基準コミットの端末単体、機能付きバイナリのPoC無効、PoC有効の未作成・表示・非表示・破棄3回。リポジトリの固定Nix環境を使い、どちらのバイナリもリリース設定でビルドした。PoC有効時は起動後に表示操作を行うため、起動時間はWebView生成前の値。表示操作からページ読み込み完了までは別に測定した。

端末はMenlo、カーソル点滅なし、ウィンドウ482×907ポイント。入力時のグリッドは端末単体・無効で55×48、未作成・非表示・破棄で55×46、表示中は26×46。端末単体とPoC無効は同じグリッドで比較できる。PoC有効時は配置に伴うグリッド変更の影響も含むため、表示状態による差からWebView単体の負荷は切り分けられない。測定器は各段階でCPUとRSSを3回取得し、合成した20回のキー入力を送る。入力遅延はCoreGraphicsイベント生成直前からPTYのテストコマンドの `read` 完了まで。描画完了や物理キーの遅延は含まない。

CPUは `ps` の瞬時推定値の合計で、測定初期には起動負荷の影響が残る。RSSはアプリと子孫、隔離ソケットに紐付くcore、試行中に現れたWebKit XPCプロセスを合算する。macOSではXPCの親PIDはlaunchdなので、開始前との差分で加えた。別アプリが同時に生成したWebKitプロセスを区別できない。RSSには共有ページの重複があり、物理メモリ使用量とは異なる。

```sh
git worktree add --detach ../uiterm-browser-baseline 647020d
(
  cd ../uiterm-browser-baseline
  nix develop --command cargo build --locked --release --manifest-path src-gpui/Cargo.toml
)
nix develop --command python3 poc/browser/measure.py \
  --baseline ../uiterm-browser-baseline/src-gpui/target/release/uiterm \
  --poc ./src-gpui/target/release/uiterm --repeats 3 > browser-macos.jsonl
```

ログイン中のmacOSで、実行元にアクセシビリティとSystem Eventsの権限を与える。ほかのWebKitアプリを操作せず、試行は直列に行う。スクリプトは一時HOME・XDGと専用のHerdrを使い、入力内容は記録せず、時刻、バイト数、グリッドのみを内部で扱う。[生データ](browser-macos.jsonl)

| 起動条件 | ウィンドウ表示までの中央値［範囲］ms | PTY準備までの中央値［範囲］ms |
| --- | ---: | ---: |
| 基準の端末単体 | 157.2［141.2–159.0］ | 314.0［287.8–341.5］ |
| PoC無効 | 137.3［136.8–155.4］ | 258.1［248.5–302.0］ |
| PoC有効・未作成 | 141.1［132.5–153.6］ | 254.5［240.7–304.3］ |

| ブラウザの状態 | RSS中央値［範囲］MiB | CPU中央値［範囲］% | キー→PTY p50 / p95 ms |
| --- | ---: | ---: | ---: |
| 基準の端末単体 | 99.55［99.44–100.56］ | 4.8［3.8–8.4］ | 3.21 / 7.77 |
| PoC無効 | 99.75［99.28–100.95］ | 4.3［3.5–9.0］ | 3.09 / 7.26 |
| 未作成 | 101.75［100.78–101.98］ | 4.8［2.7–9.4］ | 3.05 / 9.06 |
| 表示 | 217.08［216.00–218.06］ | 5.6［3.0–11.1］ | 3.03 / 6.18 |
| 非表示 | 216.69［216.14–218.14］ | 5.7［2.8–11.8］ | 3.04 / 6.57 |
| 破棄1回目 | 167.05［166.33–167.06］ | 2.0［0.4–8.0］ | 3.58 / 7.11 |
| 破棄2回目 | 167.50［166.16–167.98］ | 2.1［0.4–8.1］ | 3.70 / 7.36 |
| 破棄3回目 | 152.31［150.08–167.59］ | 2.1［0.5–8.0］ | 3.52 / 7.19 |

表示操作からローカルページ読み込み完了までの初回は125.2〜137.2 ms、同じプロセス内で再生成した6回は99.3〜111.9 ms。初回・再生成時のディスクキャッシュは制御していない。キー→PTYは各条件60標本、RSSとCPUは9標本。各試行は基準、無効、ライフサイクルの順で実施した。

ブラウザ未作成の全試行で新規WebKit XPCは0件だった。無効時のRSS中央値の差は0.20 MiB。起動時間と入力遅延の中央値に目立った悪化は見られなかった。PoC有効・未作成時の入力p95は基準の7.77 msに対して9.06 msだった。試行数と実行順の制約があり、入力遅延の裾への影響は判断できない。既定のビルドにはPoC機能とWebKitへのリンクが入らない。

表示・非表示中は未作成より約115 MiB増え、非表示でもWebContent・Networking・GPUが残った。破棄後のサンプルではWebContentとNetworkingが消えた。GPUプロセスは27標本すべてで残り、RSSは破棄前より下がったが未作成時の水準には戻らなかった。破棄1回目から3回目にかけてRSS中央値が積み上がる傾向は見られなかった。初回計測では、アプリ終了2秒後に親子関係・ソケット所有・WebKitの差分から観測できた残存プロセスは全9試行で0件だった。現在の計測スクリプトは、試行中に観測したプロセスのPID・開始時刻・実行ファイルも保持し、終了後に親が変わったプロセスの残存を確認する。修正後に各起動条件を1試行ずつ再実行し、終了2秒後の残存は3試行とも0件だった（[修正後の生データ](browser-macos-review.jsonl)）。製品化する場合は破棄後の長時間計測と、同一条件での起動・入力p95の再測定が必要になる。
