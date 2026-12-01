# 開発・検証手順

コマンドはリポジトリルートで実行する。製品構成は [ADR-0010](adr/0010-evaluate-native-gpui-terminal.md) を参照。

## GPUI製品版の起動

開発時は `cargo run`、手動検証と性能比較はリリースビルドを使う。

```sh
nix develop --command cargo run --locked --manifest-path src-gpui/Cargo.toml
nix develop --command cargo build --locked --release --manifest-path src-gpui/Cargo.toml
nix develop --command ./src-gpui/target/release/uiterm --font-preset menlo --font-size 14
```

開発シェル外では `uiterm` と同じディレクトリに固定版 `herdr-core` v0.1.22 を置くか、`HERDR_CORE_BIN` に実行ファイルの絶対パスを指定する。Linuxでの実行にはGPUIのフォント・Vulkan・Waylandの実行時依存も必要。

## 自動検証

```sh
nix develop --command cargo fmt --check --manifest-path src-gpui/Cargo.toml
nix develop --command cargo clippy --locked --manifest-path src-gpui/Cargo.toml --all-targets -- -D warnings
nix develop --command cargo test --locked --manifest-path src-gpui/Cargo.toml
nix develop --command cargo build --locked --manifest-path src-gpui/Cargo.toml
nix develop --command cargo build --locked --release --manifest-path src-gpui/Cargo.toml
nix flake check --no-build --all-systems --no-write-lock-file
```

fish、Neovim、CodexがPATHにある環境では、隔離PTYを使う互換テストも実行できる。

```sh
nix develop --command cargo test --locked --manifest-path src-gpui/Cargo.toml --test compatibility -- --ignored
```

## 設定ランタイムPoC

Node.js 24で同梱のTypeScriptサンプルを読み込み、Rustのテストから外部ワーカーとJSON-RPC over stdioで通信する。通常のRustテストに含まれ、単独実行もできる。pnpmはサンプルとAPIの型検査に使う。

```sh
nix develop --command cargo test --locked --manifest-path src-gpui/Cargo.toml --test config_runtime
nix develop --command pnpm install --frozen-lockfile
nix develop --command pnpm typecheck
```

## GitHub Actions CI

Pull Request、mainへのpush、手動実行（`workflow_dispatch`）で実行する。先頭の `changes` ジョブで変更パスを判定し、ドキュメントのみの変更ではRustとTypeScript・Nixの重いジョブを省略する。各プラットフォームのジョブは `matrix` を使わず明示的なジョブ定義（`Rust (macos-15)`、`Rust (ubuntu-24.04)`、`TypeScript and Nix evaluation`）として配置しており、省略時でも対象チェックがGitHub上で `skipped` として報告され、必須チェックの未報告によるマージ不能を防ぐ。変更判定に失敗した場合は、そのイベントで対象となる検証ジョブを実行する。

- **Pull Request**: macOS ARM64（`macos-15`）とLinux x86_64（`ubuntu-24.04`）で `rustfmt`、Clippy（`--all-targets -- -D warnings`）、Rustテスト（`--locked`）、dev-dependenciesなしの製品ビルド検査（`cargo check --lib --bins`）を実行し、LinuxでTypeScriptの型検査とFlakeの全対象システム評価を行う。`cargo test` が製品バイナリをリンク・実行するため、`cargo build`（debug）の重複ビルドは行わない。
- **mainへのpush・手動実行**: 上記に加えて `Release build (macos-15)` と `Release build (ubuntu-24.04)` を並列ジョブとして実行し、`cargo build --locked --release` を検証する。同じPRの古い実行だけを自動キャンセルする。mainへのpushと手動実行には実行ごとに異なる並行実行グループを割り当てるため、待機中の実行も後続の実行で置き換わらない。

ブラウザPoCやGPUI本体、計測スクリプトの変更時は、macOSのRustジョブで `browser-poc` の単体テストとPythonの残存プロセステストを実行する。LinuxのRustジョブでは同機能を有効にした構成を `cargo check` で検査する。macOSでPoCのテストを個別に実行する場合は次のコマンドを使う。

```sh
nix develop --command cargo test --locked --manifest-path src-gpui/Cargo.toml \
  --features browser-poc --bin uiterm browser_poc::
nix develop --command python3 -B -m unittest discover -s poc/browser -p test_measure.py
```

CIはFlakeの既定開発シェルを使う。Cargoのレジストリとコンパイル済み依存クレート（`src-gpui/target` の `deps` / `build`）は `Swatinem/rust-cache` でキャッシュし、Nixの `rustc` 版・`Cargo.lock`・`flake.nix` / `flake.lock` ハッシュおよび `dev` / `release` の区別をキーに含めて古い成果物の混入を防ぐ。テスト時の `HOME` 隔離では `CARGO_HOME` を固定してレジストリの再取得と再コンパイルを防ぎ、pnpmのストアは `actions/cache`、Nixのビルド済み依存と固定版 `herdr-core` の土台は `cache.nixos.org` を使う。ActionはコミットSHAで固定し、依存のロックファイルを維持する。

### CIの回帰確認

| 操作 | 期待結果 |
| --- | --- |
| ドキュメントだけを変更したPRを開く | 変更判定が成功し、後続ジョブが `skipped` になる |
| 検証用リポジトリで判定ステップを `exit 1` に差し替え、PRのCIを実行する | 判定ジョブは失敗するが、両OSのRustとTypeScript・Nixのジョブは実行される |
| 検証用リポジトリのmainへ、先行CIの実行中にRustの変更とドキュメントだけの変更を順にpushする | Rustの変更に対するCIが維持され、両OSのRustとリリースビルドが実行される |

## GPUIの実機検証と性能測定

- fish、Neovim、Codex、IME、Nerd Font、コピー・ペースト、リサイズを実機で確認する。テスト用HOMEとXDGを隔離し、起動中の他のHerdrに接続しない。
- 内部計測はリリース版の `--bench-window --scenario input-latency` などを使う。macOSのプロセス計測にはPython 3と下記のコマンドを使う。
- リリースビルド、グリッド・フォント・履歴・負荷条件を揃え、関連プロセスを含めて測定する。[GPUI製品版の計測・回帰検証記録](implementation/phase2-gpui.md) を参照。

```sh
nix develop --command python3 scripts/bench-app.py measure \
  --binary ./src-gpui/target/release/uiterm --core-socket auto \
  --stage idle-1 --condition "release, idle, default font"
```

記録には実測グリッド、シェル、ウィンドウの表示状態も添える。計測後は起動したウィンドウを閉じる。

### macOSでの終了回帰テスト

ログイン中のmacOS GUIセッションで実行する。実行元のアプリにはアクセシビリティ権限と、System Eventsのオートメーションを許可する。テストは隔離したHOMEとXDGで製品版を起動し、対象PIDのウィンドウの閉じるボタンを押す。起動中の試験ではFIFOでherdr-coreのバージョン確認を止め、閉じる操作が完了した後もそのPIDが生存していることを確認してから起動を再開する。PTY稼働中と起動中の閉じる操作、および起動中のmacOSアプリ終了要求は、起動元のシェルが終了コード0を受け取り、本体・supervisor・PTY・専用serve coreが終了することを確認する。終了要求を重ねる試験では、閉じる操作による停止待ちを確認してからmacOSへ終了を要求する。macOSの終了コールバックも停止待ちに入ったことを確認してからFIFOを解放し、シェルに終了コード0が返ることを確認する。閉じる操作による停止待ち中にSIGINTとSIGTERMを送る試験では、それぞれ終了コード130と143を確認する。

```sh
nix develop --command python3 scripts/test-macos-shutdown.py ./src-gpui/target/release/uiterm
```

## 旧Tauri版との性能比較

削除直前の [`261aee68d1acde92f65a777f799c2517d698d329`](https://github.com/suzuuuuu09/uiterm/tree/261aee68d1acde92f65a777f799c2517d698d329) を別の作業ツリーで開き、[そのコミットの開発手順](https://github.com/suzuuuuu09/uiterm/blob/261aee68d1acde92f65a777f799c2517d698d329/docs/development.md#tauri版のmacos配布ビルド) でビルドする。WebKitプロセスの差分集計が必要な場合は、同じコミットの計測スクリプトを使う。

既存の計測値と比較するときは各レポートの測定対象リビジョンと条件を参照する。[Tauri版のPhase 2検証](implementation/phase2-terminal.md)、[採用時の三者比較](poc/gpui-terminal.md#4-3者比較gpui-poc-vs-baselinephase2-tauri-5ef4abb-vs-ghostty-140)、[製品版の回帰検証](implementation/phase2-gpui.md) に当時の記録がある。
