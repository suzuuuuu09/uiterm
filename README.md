# uiterm

**CLI First, Not CLI Only.**

CLIの自由度とGUIの利便性を両立する、日本語環境とキーボード操作を重視したターミナル・ワークスペース管理アプリケーション。

## 開発状況

Phase 0〜2が完了し、Phase 3のワークスペース開発に着手できる。MVPは開発中で、macOS Apple SiliconとNixOS / Hyprland（ネイティブWayland）を対象とする。macOS実IMEの再検証、NixOS / Hyprland実機検証、追加性能比較は [Phase 6](docs/plan/roadmap.md#phase-6--mvp完成) で行う。

製品版はRust、GPUI、ネイティブ版libghostty-vt、herdr-coreを使う。TypeScriptによる設定・拡張は外部Node.jsで実行する方針で、現在はPoCで検証できる。製品の端末は `src-gpui` にある。[ADR-0010](docs/adr/0010-evaluate-native-gpui-terminal.md) を参照。

## 開発環境

製品版はリポジトリルートから起動する。

```sh
nix develop --command cargo run --locked --manifest-path src-gpui/Cargo.toml
```

設定ランタイムのPoC、製品版の検証、旧版の性能比較は [開発手順](docs/development.md) を参照。

## ドキュメント

- [ドキュメント一覧](docs/README.md)
- [アーキテクチャ](docs/architecture.md)
- [開発状況](docs/status.md)
- [設計判断（ADR）](docs/adr/README.md)
