# アーキテクチャ

## 採用した製品構成

```text
GPUI（UI・端末描画）
  ├─ 共通Action API・レイアウト状態（Rust）
  └─ ネイティブ版libghostty-vt ↔ Rustアダプター ↔ herdr-core ↔ PTY / CLI
```

Rustを主要言語とする。herdr-coreがセッション状態の正となる。今後追加する共有Workspace → Tab → Paneのレイアウトと選択状態はuitermが所有し、Windowは表示先とする。GUIから独立したローカルセッションとWorkspaces / Agents / Tasksの表示は [ADR-0013](adr/0013-persistent-local-sessions.md)・[ADR-0014](adr/0014-workspace-sidebar-projections.md) の設計要件であり、現時点では未実装。設定・拡張は外部Node.jsでTypeScriptを実行し、JSON-RPC over stdioを介して接続する設計とする。開発環境はNixを使う。

移行後の構成と引き継ぐ契約は [ADR-0010](adr/0010-evaluate-native-gpui-terminal.md) と [設計資料](plan/architecture.md) を参照。

## 現行実装

製品の `uiterm` は `src-gpui` からビルドする。GPUIがウィンドウ・描画・入力を管理し、ネイティブ版libghostty-vtがVT状態を保持する。専用の監視プロセスは `native/herdr` にある。GPUIのベンチマークと診断UIは `src-gpui/src/diagnostics.rs` にある。内部端末設定はRust側で解決する。単一端末のツールバーと既定キーはRustの共通Action APIを使う。[ADR-0011](adr/0011-gpui-terminal-actions.md) を参照。

TypeScriptの設定API、サンプル、NodeワーカーとRust側の検証コードは `poc/config-runtime` にある。製品はこのPoCを起動しない。公開設定APIはPhase 4で扱う。通信境界は [通信・操作契約](interfaces.md)、実装の進捗は [開発状況](status.md) を参照。
