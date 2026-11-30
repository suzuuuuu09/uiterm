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

Pull Requestとmainへのpushで、macOS ARM64（`macos-15`）とLinux x86_64（`ubuntu-24.04`）のRustfmt、Clippy、Rustテスト、GPUIのデバッグ・リリースビルドを実行する。TypeScriptの型検査とFlakeの全対象システム評価はLinuxで一度行う。

CIはFlakeの既定開発シェルを使う。CargoとpnpmのダウンロードはGitHub Actions cache、Nixのビルド済み依存は `cache.nixos.org` を使う。ActionはコミットSHAで固定し、依存のロックファイルを維持する。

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

ログイン中のmacOS GUIセッションで実行する。実行元のアプリにはアクセシビリティ権限と、System Eventsのオートメーションを許可する。テストは隔離したHOMEとXDGで製品版を起動し、対象PIDのウィンドウの閉じるボタンを押す。起動中の試験ではFIFOでherdr-coreのバージョン確認を止め、閉じる操作が完了した後もそのPIDが生存していることを確認してから起動を再開する。PTY稼働中と起動中の閉じる操作、および起動中のmacOSアプリ終了要求は、起動元のシェルが終了コード0を受け取り、本体・supervisor・PTY・専用serve coreが終了することを確認する。終了要求を重ねる試験では、閉じる操作に続けてmacOSへの終了要求の送信を確認し、FIFO解放後にシェルへ終了コード0が返ることを確認する。終了要求を処理する順序には依存せず、両経路が同じ停止完了を待つことはRustテストで検証する。閉じる操作による停止待ち中にSIGINTとSIGTERMを送る試験では、それぞれ終了コード130と143を確認する。

```sh
nix develop --command python3 scripts/test-macos-shutdown.py ./src-gpui/target/release/uiterm
```

## 旧Tauri版との性能比較

削除直前の [`261aee68d1acde92f65a777f799c2517d698d329`](https://github.com/suzuuuuu09/uiterm/tree/261aee68d1acde92f65a777f799c2517d698d329) を別の作業ツリーで開き、[そのコミットの開発手順](https://github.com/suzuuuuu09/uiterm/blob/261aee68d1acde92f65a777f799c2517d698d329/docs/development.md#tauri版のmacos配布ビルド) でビルドする。WebKitプロセスの差分集計が必要な場合は、同じコミットの計測スクリプトを使う。

既存の計測値と比較するときは各レポートの測定対象リビジョンと条件を参照する。[Tauri版のPhase 2検証](implementation/phase2-terminal.md)、[採用時の三者比較](poc/gpui-terminal.md#4-3者比較gpui-poc-vs-baselinephase2-tauri-5ef4abb-vs-ghostty-140)、[製品版の回帰検証](implementation/phase2-gpui.md) に当時の記録がある。
