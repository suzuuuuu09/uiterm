---
description: "uitermの開発ロードマップをまとめる"
---

## Phase 0・1 — 技術検証と基盤構築（完了）

Tauri版でIPC、herdr-core連携、共通操作API、外部Node.jsによる設定実行方式を検証した。当時の実装と検証結果は [PoC検証](../poc/validation.md)、[Phase 1 Rust](../implementation/phase1-backend.md)、[Phase 1 TypeScript](../implementation/phase1-frontend.md) を参照。

## Phase 2 — ターミナル（完了）

[ADR-0010](../adr/0010-evaluate-native-gpui-terminal.md) による技術選定は完了した。製品実装の現状は [開発状況](../status.md) を参照。

1. GPUIの製品起動経路と端末機能を `src-gpui` に移し、herdr-coreの接続・監視・出力制御・再同期とIUTF8対応を継承した。[実装・検証記録](../implementation/phase2-gpui.md) を参照。
2. [内部端末設定](../implementation/phase2-gpui.md#内部端末設定)と[共通Action API](../implementation/phase2-gpui.md#共通action-api)をRust側へ移した。設定・拡張向けのTypeScriptと外部Node.jsの境界を維持し、製品向けの設定APIはPhase 4で扱う。
3. 製品版の自動テストとmacOSの回帰検証を実施した。終了とPTY起動の不具合を修正し、修正後の結果を [最終性能検証](../implementation/phase2-final-performance.md#phase-2の完了判定) に記録した。
4. 製品機能の移植後、Tauri・React・Zustand・wtermのGUI実装と依存関係を現行ツリーから削除した。

macOS実IMEの再検証、NixOS / Hyprland実機検証、追加性能比較は [Phase 6](#phase-6--mvp完成) で行う。

## Phase 3 — ワークスペース

着手可能。複数のプロジェクトを並行して管理できる環境を構築する。[設計案とPRごとの完了条件](phase3-workspace.md) を参照。

- [ ] 共有Workspace → Tab → Paneの階層構造とWindowの表示先分離
- [ ] ワークスペースの作成・切り替え・削除
- [ ] Workspacesサイドバー（Tab単位、上部タブバーなし）と共通ナビゲーション
- [ ] タブの作成・切り替え・削除・並べ替え
- [ ] ペイン分割・移動
- [ ] Gitブランチの表示
- [ ] GUIから独立したセッション管理PoCと製品実装
- [ ] ワークスペース切り替え・Window閉鎖・GUI終了後のプロセス維持と既存PTYへの再接続
- [ ] 明示的なセッション終了と回収
- [ ] レイアウトの保存・復元
- [ ] コンテキストメニュー
- [ ] キーボード操作

## Phase 4 — カスタマイズ

TypeScriptによる設定・拡張を実現する。

- [ ] TypeScript設定ファイルの読み込み
- [ ] 設定API・型定義
- [ ] テーマ・フォントの設定
- [ ] キーバインドの設定
- [ ] ヘルパー関数の提供
- [ ] ユーザー定義関数の実行
- [ ] 独自アクションの登録
- [ ] サイドバーのカスタマイズ
- [ ] CLIによるアプリケーション操作
- [ ] 設定エラーからの復旧

## Phase 5 — AIエージェント・タスク管理

既存のAIエージェントCLIとビルド・テスト・開発サーバーを効率的に管理する。[GUI仕様](workspace-ui.md) を参照。

- [ ] エージェント名・作業タイトル・状態の取得
- [ ] 状態の共通化
- [ ] Codexとの連携
- [ ] Agents / Tasksモードと対象Paneへの移動（Workspacesと同一の状態モデル）
- [ ] エージェントへの素早い移動
- [ ] 入力待ち・承認待ちの表示
- [ ] 複数エージェントの並行管理
- [ ] 管理対象タスクの起動・停止・再実行・ログ確認・終了結果
- [ ] 開発サーバー等の常駐タスクの表示

## Phase 6 — MVP完成

日常的に利用できる品質まで改善する。

- [ ] 日本語・英語のUI表示
- [ ] macOSでの動作確認
- [ ] NixOS / Hyprland実機でのネイティブWayland動作確認（ビルド・描画・Fcitx5・終了処理）
- [ ] macOS実IMEの再検証（日本語の合成・確定・取消、候補位置とフォーカス復帰）
- [ ] メモリ・CPU使用量の最適化
- [ ] ディスク容量の最適化
- [ ] 起動時間の最適化
- [ ] 30分の連続利用時の安定性とメモリ使用量の確認
- [ ] 追加性能比較（Ghostty・Herdrとの同条件比較、必要に応じて [旧Tauri版](../development.md#旧tauri版との性能比較) を参照）
- [ ] ビルド・パッケージ化
- [ ] ドキュメントの整備
- [ ] 日常的な開発環境としての利用

## Post-MVP — 将来的な拡張

実際の利用経験に基づいて必要性を判断する。

- Agent専用タブ
- ACP・既存ハーネスとの連携
- 内蔵ブラウザ
- OS再起動をまたぐ復元・外部herdrセッション共有（ローカルGUI終了後の維持・再接続はPhase 3）
- リモート操作
- イベントフックの拡充
- プラグインシステム
- Git worktree管理
- 設定のホットリロード
- 自動アップデート

## 開発方針

- 各Phaseの完了条件を満たしてから次のPhaseへ進む。
- 技術選定に問題がある場合は早期に見直す。
- 日常的に利用しながら問題を発見・改善する。
- 将来的な機能のために現段階の実装を複雑化しない。
- 開発状況に応じてロードマップを更新する。
