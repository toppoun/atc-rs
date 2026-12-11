# DBG0: MVP の開発ロードマップ（提案）

開発者向け。暫定のロードマップ（DBG0〜DBG6）を、DBG0 の結果に合わせて調整した提案です。確定していません。M3〜M6、U1・U2 は保留のままです。

## 1. フェーズ

| フェーズ | 目的 | 主な成果物 | 完了の条件 |
| --- | --- | --- | --- |
| DBG0（済） | 技術調査 | この文書群、Windows の PoC | — |
| DBG0-W2（済） | Windows の追加調査と設計の整理 | [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md)、追加の再現資料 | — |
| DBG0-M（追加の提案） | macOS 実機で DBG0 の残りを確認 | lldb-dap の版と `stdio`、FIFO、Restart、変数の部分取得、Xcode の有無の記録 | 同じ PoC（DAP クライアントは共通）が macOS で通る。通らない場合は代替（CodeLLDB）を評価 |
| DBG1 | MVP の最小縦切り（Windows を先、macOS を次） | CLI だけの試作（例: 隠しサブコマンド）でサンプル 1 件をスナップショットにし、デバッグ用ビルドを作り、開発用の拡張機能から VS Code で開始し、名前付きパイプで出力を受ける | TUI なしで、サンプルの入力・停止・ステップ・出力・終了・回収が一通り動く。下の 3 つの課題の結論が出ている |
| DBG2 | UI 非依存の Debugger Service | `debugger` モジュール（Command・Query・Event、状態遷移の純粋関数、準備・起動仕様・出力・回収）と単体テスト | 実際のアダプタなしで状態遷移・失効・回収をテストできる。アダプタありの統合テストは環境依存として分ける |
| DBG3 | VS Code 連携 | 拡張機能（要求の受付、`startDebugging`、状態の通知、終了依頼）、ファイルプロトコル、配布方法 | 複数ウィンドウ、受け手なし、エディタの終了、Restart の各場合が仕様どおり |
| DBG4 | TUI 統合 | Start Debugger の操作、状態と出力の表示、終了操作 | Sample を選んで開始し、デバッグ後に通常の Watch に戻る |
| DBG5 | User Input・Stress 反例・Watch との共存 | 入力の種類の追加、6 章（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md)）の各ケースの実装とテスト | 保存・削除・Contest 切り替え・Refresh・Home・終了の各ケース |
| DBG6 | Windows・macOS の総合検証 | 両 OS の検証記録、利用者向け文書、INVARIANTS・ARCHITECTURE の更新 | 両 OS の回帰と手動の画面確認 |

### DBG1 で結論を出す課題

1. **Windows の非 ASCII パス**: W2 で、成果物と cwd を ASCII に置き、ソースが非 ASCII なら開始時だけ拒否する案を推奨とした（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.4）。成果物の置き場所（ユーザー名を含む `%LOCALAPPDATA%`）の決め方が残る。
2. **GDB DAP の Locals の失敗**: W2 で原因（GCC 16.1 の libstdc++ の map・set の不具合と未構築の値）を特定し、保護スクリプトで解消した。採否の判断が残る。
3. **GDB DAP の文字列の `args`**: 文書化されていない挙動への依存を受け入れるか。受け入れない場合は cppdbg・LLDB 系、または GDB の版の固定と起動時の検査で守る。
4. **lldb-dap（Windows）の比較**: macOS の調査の後の優先比較候補とする。MSYS2 の LLDB 23.1.7 で libstdc++ の表示と `stdio` を確かめ（導入は利用者の了承後）、両 OS で成立すれば LLDB 系への統一を検討する。
5. **W2 のレビュー後の未確定事項**: 所有者の消失の検知、起動途中のアダプタとの競合、リダイレクト失敗の判定、成果物の保存先と cwd の区別、status ファイルの管理（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 15 章）。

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
- MSYS2 には GDB 18.1 と、`lldb-dap.exe` を含む LLDB 23.1.7 のパッケージがある [公式]。比較には導入が必要（利用者の了承後）。CodeLLDB の wiki は Windows の GNU（DWARF）を推奨している。
- MSYS2 の GCC の libstdc++ プリンタに W2 の不具合の修正が入った版があるかは未確認。

## 3. MVP 完了後の候補

- Vim・Neovim の正式対応（nvim-dap の `dap.run` に atc-rs の起動仕様を渡す薄い Lua プラグイン。GDB DAP・lldb-dap・codelldb のアダプタ定義は nvim-dap の wiki にある [公式]）。
- 独自可視化（[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md)）。
- Python のデバッグ（debugpy）。

## 4. 未確認事項と次の判断に必要な情報

| 事項 | 必要な情報・作業 |
| --- | --- |
| macOS の実機結果 | DBG0-M の実施者と時期。引き継ぎ事項は [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 13 章 |
| Windows の第一アダプタ | GDB DAP の課題（1 章）の結論と、cppdbg の統合ターミナルのタブを許容するか |
| 拡張機能の配布 | Marketplace の発行者を用意するか、Release に VSIX を添付するか |
| セッションの寿命 | Contest 切り替え・Refresh・Home・終了での扱い（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 6 章） |
| デバッグ用ビルドのフラグ | `-g -O0`、`-O2` の除去、`-DLOCAL`・`debug.hpp`、静的リンク |
| 設定項目 | GDB・lldb-dap の場所、出力の上限、エディタの指定。Config・Settings・Doctor・利用者向け文書の変更範囲 |
| INVARIANTS の追記 | デバッグの別枠、出力の世代、回収の保証範囲 |
| 名前付きパイプの安全性 | 既定のセキュリティ記述子、明示的な DACL の要否 |
| GDB の版の要件 | DAP は 14.1 で導入、16.1 で `launch` を書き直し、18.1 が最新（公開告知）。14〜16・18.1 の `launch` の実装（文字列の `args` の扱い）は未確認 |
| 既存の runner の `TEMP` の問題 | デバッガとは別の不具合として扱うか（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.2） |
| lldb-dap の Restart と世代 | [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 5.2 の (a)〜(c) |
