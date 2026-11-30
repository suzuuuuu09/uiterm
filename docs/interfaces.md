# インターフェース

GPUI製品版はRust内で描画・入力を処理し、herdr-coreとはUnixソケット上のJSON-RPC・Framed Modeで通信する。監視プロセスが専用coreを復旧し、「再接続」で同じセッションを新規アタッチして履歴と画面を再同期する。[ADR-0010](adr/0010-evaluate-native-gpui-terminal.md) を参照。

| 境界                        | 契約                                                    |
| --------------------------- | ------------------------------------------------------- |
| Rust ↔ herdr-core           | Unixソケット、JSON-RPC、Framed Mode                     |
| ツールバー・既定キー        | Rustの共通Action API（CLIと設定への公開はPhase 4）     |
| 設定ランタイム              | JSON-RPC over stdio（開発用PoCで検証）                  |

## 移行後も維持する条件

- SessionIdとAttachIdを分離し、切断後は新しいアタッチとスナップショットで再同期する。
- ユーザー入力と自動応答を分類する。未交渉の自動応答をユーザー入力へフォールバックしない。
- 消費した出力にクレジットを返し、バッファ・キューに上限を設ける。
- 外部データは実行時検証する。
- GUI操作は共通Actionを通し、端末出力は状態ストアに流さない。

GPUI版の単一端末ではツールバーと既定キーが型付きの内部Action APIを共有する。公開CLI・設定ランタイム・動的登録の契約はPhase 4で扱う。[ADR-0011](adr/0011-gpui-terminal-actions.md) を参照。

## 詳細仕様と実装

- [herdr-core接続と出力制御の実装](../src-gpui/src/herdr.rs)
- [GPUIの共通Action API](../src-gpui/src/actions.rs)
- [外部Node.js設定ランタイムのPoC](adr/0006-external-node-typescript-config.md)
- [旧Tauri IPCと実装の記録](poc/interface.md)
