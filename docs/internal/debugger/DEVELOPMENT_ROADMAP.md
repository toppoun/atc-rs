# DBG0: MVP の開発ロードマップ（提案）

開発者向け。暫定のロードマップ（DBG0〜DBG6）を、DBG0 の結果に合わせて調整した提案です。確定していません。M3〜M6、U1・U2 は保留のままです。

## 1. フェーズ

| フェーズ | 目的 | 主な成果物 | 完了の条件 |
| --- | --- | --- | --- |
| DBG0（済） | 技術調査 | この文書群、Windows の PoC | — |
| DBG0-M（追加の提案） | macOS 実機で DBG0 の残りを確認 | lldb-dap の版と `stdio`、FIFO、Restart、変数の部分取得、Xcode の有無の記録 | 同じ PoC（DAP クライアントは共通）が macOS で通る。通らない場合は代替（CodeLLDB）を評価 |
| DBG1 | MVP の最小縦切り（Windows を先、macOS を次） | CLI だけの試作（例: 隠しサブコマンド）でサンプル 1 件をスナップショットにし、デバッグ用ビルドを作り、開発用の拡張機能から VS Code で開始し、名前付きパイプで出力を受ける | TUI なしで、サンプルの入力・停止・ステップ・出力・終了・回収が一通り動く。下の 3 つの課題の結論が出ている |
| DBG2 | UI 非依存の Debugger Service | `debugger` モジュール（Command・Query・Event、状態遷移の純粋関数、準備・起動仕様・出力・回収）と単体テスト | 実際のアダプタなしで状態遷移・失効・回収をテストできる。アダプタありの統合テストは環境依存として分ける |
| DBG3 | VS Code 連携 | 拡張機能（要求の受付、`startDebugging`、状態の通知、終了依頼）、ファイルプロトコル、配布方法 | 複数ウィンドウ、受け手なし、エディタの終了、Restart の各場合が仕様どおり |
| DBG4 | TUI 統合 | Start Debugger の操作、状態と出力の表示、終了操作 | Sample を選んで開始し、デバッグ後に通常の Watch に戻る |
| DBG5 | User Input・Stress 反例・Watch との共存 | 入力の種類の追加、6 章（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md)）の各ケースの実装とテスト | 保存・削除・Contest 切り替え・Refresh・Home・終了の各ケース |
| DBG6 | Windows・macOS の総合検証 | 両 OS の検証記録、利用者向け文書、INVARIANTS・ARCHITECTURE の更新 | 両 OS の回帰と手動の画面確認 |

### DBG1 で結論を出す課題

1. **Windows の非 ASCII パス**: 明示的に拒否するか、回避策（ASCII の作業場所へのコピー、`-fdebug-prefix-map`、パスの写像）を作るか。成果物の置き場所（ユーザー名を含む `%LOCALAPPDATA%`）も含めて決める。
2. **GDB DAP の Locals の失敗**: GDB の Python のプリティプリンタ API で例外を包むスクリプトを `-x` で読み込む案を試す。だめなら cppdbg を第一候補にするか、拡張機能内の薄いプロキシで 1 件ずつの取得に切り替える。
3. **GDB DAP の文字列の `args`**: 文書化されていない挙動への依存を受け入れるか。受け入れない場合は cppdbg、または GDB の版の固定と回帰テストで守る。

### 順序の理由

- macOS は lldb-dap の `stdio` の対応状況で起動仕様の形が変わり得るので、Service（DBG2）の型を固める前に確認する。
- Service を先に作ると、DBG1 で見つかるアダプタの制約で作り直しになる可能性があるため、縦切りを先にする（暫定案と同じ）。

## 2. 環境の準備（無断では導入しない）

### macOS（Apple Silicon）

- Xcode または Command Line Tools: `xcrun -f lldb-dap` で場所、`lldb-dap --version`（または `--help`）で版を確認する [公式の取得方法]。
- `stdio` は lldb-dap 22.0 から [公式]。Xcode 付属の版が満たさない場合の選択肢は、LLVM の配布物の lldb-dap、または CodeLLDB（LLDB を同梱）。
- VS Code 拡張: 「LLDB DAP」（`llvm-vs-code-extensions.lldb-dap`、lldb-dap は同梱しない）または CodeLLDB（`vadimcn.vscode-lldb`）。atc-rs の拡張機能から lldb-dap を直接起動する場合は、どちらも不要な可能性がある。

### Windows

- 現在の環境（MSYS2 UCRT64 の g++ 16.1.0、GDB 17.2、VS Code、cpptools 1.35.6）で DBG1 を進められる。
- LLDB 系の比較が必要なら、MSYS2 の LLDB パッケージや CodeLLDB を導入する（lldb-dap を含むか、MinGW のバイナリを扱えるかは未確認）。

## 3. MVP 完了後の候補

- Vim・Neovim の正式対応（nvim-dap の `dap.run` に atc-rs の起動仕様を渡す薄い Lua プラグイン。GDB DAP・lldb-dap・codelldb のアダプタ定義は nvim-dap の wiki にある [公式]）。
- 独自可視化（[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md)）。
- Python のデバッグ（debugpy）。

## 4. 未確認事項と次の判断に必要な情報

| 事項 | 必要な情報・作業 |
| --- | --- |
| macOS の実機結果 | DBG0-M の実施者と時期 |
| Windows の第一アダプタ | GDB DAP の課題（1 章）の結論と、cppdbg の統合ターミナルのタブを許容するか |
| 拡張機能の配布 | Marketplace の発行者を用意するか、Release に VSIX を添付するか |
| セッションの寿命 | Contest 切り替え・Refresh・Home・終了での扱い（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 6 章） |
| デバッグ用ビルドのフラグ | `-g -O0`、`-O2` の除去、`-DLOCAL`・`debug.hpp`、静的リンク |
| 設定項目 | GDB・lldb-dap の場所、出力の上限、エディタの指定。Config・Settings・Doctor・利用者向け文書の変更範囲 |
| INVARIANTS の追記 | デバッグの別枠、出力の世代、回収の保証範囲 |
| 名前付きパイプの安全性 | 既定のセキュリティ記述子、明示的な DACL の要否 |
| GDB の版の要件 | 公式の NEWS を取得できなかったので、DAP の各機能の最低版を確認する |
