# DBG0: MVP の開発ロードマップ（提案）

開発者向け。暫定のロードマップ（DBG0〜DBG6）を、DBG0 の結果に合わせて調整した提案です。2026-12-12 に DBG0-M（macOS 実機）の結果を反映しました。確定していません。M3〜M6、U1・U2 は保留のままです。

## 1. フェーズ

| フェーズ | 目的 | 主な成果物 | 完了の条件 |
| --- | --- | --- | --- |
| DBG0（済） | 技術調査 | この文書群、Windows の PoC | — |
| DBG0-W2（済） | Windows の追加調査と設計の整理 | [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md)、追加の再現資料 | — |
| DBG0-M（済） | macOS 実機で DBG0 の残りを確認 | [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md)、`poc/` の `m_*` の資料 | Apple 版 lldb-dap＋起動フックで MVP の要件が成立（CodeLLDB・Homebrew LLVM は NOT RUN） |
| DBG0-W3（提案） | Windows の lldb-dap（MSYS2 の LLDB）の比較 | GDB DAP との比較の記録 | [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 12.4 の 7 項目に結論が出ている。導入は利用者の了承後 |
| MVP の仕様・アダプタ選定（提案） | 両 OS のアダプタ、Restart の方式、起動フック・ガードの製品形、ビルドのフラグを決める | 仕様のメモ（OVERVIEW の更新） | 下の「DBG1 で結論を出す課題」のうち、仕様で決める事項が決まっている |
| DBG1 | MVP の最小縦切り（両 OS。導入なしで成立した macOS から始める案もある） | CLI だけの試作（例: 隠しサブコマンド）でサンプル 1 件をスナップショットにし、デバッグ用ビルドを作り、開発用の拡張機能から VS Code で開始し、名前付きパイプ（Windows）・FIFO（macOS）で出力を受ける | TUI なしで、サンプルの入力・停止・ステップ・出力・終了・回収が一通り動く。下の 3 つの課題の結論が出ている |
| DBG2 | UI 非依存の Debugger Service | `debugger` モジュール（Command・Query・Event、状態遷移の純粋関数、準備・起動仕様・出力・回収）と単体テスト | 実際のアダプタなしで状態遷移・失効・回収をテストできる。アダプタありの統合テストは環境依存として分ける |
| DBG3 | VS Code 連携 | 拡張機能（要求の受付、`startDebugging`、状態の通知、終了依頼）、ファイルプロトコル、配布方法 | 複数ウィンドウ、受け手なし、エディタの終了、Restart の各場合が仕様どおり |
| DBG4 | TUI 統合 | Start Debugger の操作、状態と出力の表示、終了操作 | Sample を選んで開始し、デバッグ後に通常の Watch に戻る |
| DBG5 | User Input・Stress 反例・Watch との共存 | 入力の種類の追加、6 章（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md)）の各ケースの実装とテスト | 保存・削除・Contest 切り替え・Refresh・Home・終了の各ケース |
| DBG6 | Windows・macOS の総合検証 | 両 OS の検証記録、利用者向け文書、INVARIANTS・ARCHITECTURE の更新 | 両 OS の回帰と手動の画面確認 |

### DBG1 で結論を出す課題

1. **Windows の非 ASCII パス**: W2 で、成果物と cwd を ASCII に置き、ソースが非 ASCII なら開始時だけ拒否する案を推奨とした（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.4）。成果物の置き場所（ユーザー名を含む `%LOCALAPPDATA%`）の決め方が残る。
2. **GDB DAP の Locals の失敗**: W2 で原因（GCC 16.1 の libstdc++ の map・set の不具合と未構築の値）を特定し、保護スクリプトで解消した。採否の判断が残る。
3. **GDB DAP の文字列の `args`**: 文書化されていない挙動への依存を受け入れるか。受け入れない場合は cppdbg・LLDB 系、または GDB の版の固定と起動時の検査で守る。
4. **lldb-dap（Windows）の比較**: DBG0-M で macOS の lldb-dap が成立したので、DBG0-W3 として優先して比較する。MSYS2 の LLDB 23.1.7 で libstdc++ の表示、`stdio`、Restart での `launchCommands` の再実行、LLDB の Python の有無を確かめ（導入は利用者の了承後）、両 OS で成立すれば LLDB 系への統一を検討する。
5. **W2 のレビュー後の未確定事項**: 所有者の消失の検知、起動途中のアダプタとの競合、リダイレクト失敗の判定、成果物の保存先と cwd の区別、status ファイルの管理（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 15 章）。macOS では、所有者の消失はアダプタホストとグループガードで検知できた（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 9 章）。
6. **macOS の DBG0-M の残り**: 起動フックの製品形（LLDB の Python の同梱か、Python を避ける形か）、FIFO であることの起動前の確認、`restart` の後に世代の要求が来ない場合の打ち切り、未構築のコンテナで lldb-dap の応答が止まったときに Stop で抜けられるか、拡張機能からの所有者の生存確認（Node に `flock` がない）、Developer mode が無効なときの検出（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 14 章）。

### DBG0-M のレビュー後の申し送り

2026-12-12 の DBG0-M のレビューで、DBG1 以降に守る方針として次を確定しました。

1. **DAP に依存しない強制終了の経路**: 未構築のコンテナの展開などで lldb-dap が応答しなくなっても、DAP の `disconnect` や `terminate` に頼らずに、被デバッグプロセスとアダプタを終了・回収できる経路（グループガード・アダプタホストなど）を確保する（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 6 章・9 章）。
2. **起動フックの世代管理を正本とする**: Restart の際に `process`・`exited` イベントが発生しない場合も、起動フックによる世代の確定（要求・受け口の準備・応答・起動の通知）を正本として扱う。DAP のイベントの有無から世代を推測しない（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 8 章）。
3. **新しい世代を確認できないときは古い受け口で続けない**: 起動フックによる新しい世代の起動を確認できない場合は、古い世代の入力・stdout・stderr の受け口を使った実行を継続させない。
4. **アダプタの寿命と実行世代の寿命を区別する**: lldb-dap は 1 つのアダプタの中で Restart を処理するので、アダプタの終了と、被デバッグプロセスの実行世代の終了を別の状態として扱う。
5. **終了要求と終了・回収の確認を区別する**: プロセスグループへの終了要求（`killpg` など）を送ったことと、プロセスが実際に終了し回収されたことの確認を別の状態として扱う（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 9.6 節）。
6. **設計文書の統合**: [ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) の Windows 前提の旧設計（1〜10 章）と、macOS 調査後の設計（11 章）を、最終仕様の確定時に 1 つに統合する。

### 順序の理由

- macOS は lldb-dap の `stdio` の対応状況で起動仕様の形が変わり得るので、Service（DBG2）の型を固める前に確認する（DBG0-M で確認済み。Apple 版は `stdio` なしで、起動フックを使う）。
- Windows の lldb-dap の結果によって、両 OS のアダプタ（GDB DAP と lldb-dap の併存か、LLDB 系への統一か）と、起動仕様の変換層の数が変わるので、DBG1 の前に比較する。
- Service を先に作ると、DBG1 で見つかるアダプタの制約で作り直しになる可能性があるため、縦切りを先にする（暫定案と同じ）。

## 2. 環境の準備（無断では導入しない）

### macOS（Apple Silicon）

- Xcode または Command Line Tools: `xcrun -f lldb-dap` で場所、`lldb-dap --version`（または `--help`）で版を確認する [公式の取得方法]。DBG0-M では Command Line Tools 26.1 の lldb-dap（lldb-1703.0.234.3、LLVM 17 相当）だけで足りた。Xcode.app は不要だった。
- `stdio` は lldb-dap 22.0 から [公式]。Apple 版は `stdio` を無視するので、起動フック（`launchCommands`）を使う。LLVM の配布物の lldb-dap（`brew install llvm`、keg-only）、CodeLLDB は比較の候補（NOT RUN）。
- VS Code 拡張: 「LLDB DAP」・CodeLLDB は不要だった（atc-rs の拡張機能が lldb-dap を直接起動する）。
- デバッグの権限: Developer mode（`sudo DevToolsSecurity -enable`、利用者が実行）か、初回の認証が必要。無効のままだと起動が認証ダイアログで止まる。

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
| macOS の実機結果 | DBG0-M で実施（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md)）。未検証事項は同 16 章 |
| Windows の lldb-dap | DBG0-W3 の実施と、MSYS2 の LLDB の導入の了承 |
| Windows の第一アダプタ | GDB DAP の課題（1 章）の結論と、cppdbg の統合ターミナルのタブを許容するか |
| 拡張機能の配布 | Marketplace の発行者を用意するか、Release に VSIX を添付するか |
| セッションの寿命 | Contest 切り替え・Refresh・Home・終了での扱い（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 6 章） |
| デバッグ用ビルドのフラグ | `-g -O0`、`-O2` の除去、`-DLOCAL`・`debug.hpp`、静的リンク |
| 設定項目 | GDB・lldb-dap の場所、出力の上限、エディタの指定。Config・Settings・Doctor・利用者向け文書の変更範囲 |
| INVARIANTS の追記 | デバッグの別枠、出力の世代、回収の保証範囲 |
| 名前付きパイプの安全性 | 既定のセキュリティ記述子、明示的な DACL の要否 |
| GDB の版の要件 | DAP は 14.1 で導入、16.1 で `launch` を書き直し、18.1 が最新（公開告知）。14〜16・18.1 の `launch` の実装（文字列の `args` の扱い）は未確認 |
| 既存の runner の `TEMP` の問題 | デバッガとは別の不具合として扱うか（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.2） |
| lldb-dap の Restart と世代 | macOS は 3 案とも VS Code で成立し、案A（起動フック）を推奨（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 8 章）。`launchCommands` の再実行が版に依存するかは未確認 |
