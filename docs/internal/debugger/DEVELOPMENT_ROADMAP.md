# DBG0: MVP の開発ロードマップ（提案）

開発者向け。暫定のロードマップ（DBG0〜DBG6）を、DBG0 の結果に合わせて調整した提案です。2026-12-12 に DBG0-M（macOS 実機）と DBG0-W3（Windows の lldb-dap）の結果を反映しました。DBG0 の主要な技術調査は終了しました。アダプタと進め方の決定事項は「DBG0 の終了と DBG1 以降の決定事項」にあります。それ以外の仕様は確定していません。DBG1-M（macOS の最小縦切り）は、同日に実装とレビューを終えました。DBG1-W は、WA（実装契約）と WB（共通の状態管理。独立レビュー R1・R2 の指摘に対応済み。2026-12-13 に正式に完了。[DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md)）まで終えました。WC は 4 段階に分け、WC-1（アクセス制御・保存先・ロック・プロセスの同定）を 2026-12-13 に実装し、独立レビュー R1 の必須の指摘に対応しました（[DBG1_WC1_REVIEW_R1.md](DBG1_WC1_REVIEW_R1.md)）。WC-2（Job Object・プロセスの作成・名前付きパイプ）も同日に実装し、独立レビュー R1 の必須の指摘 M-1 と L-7 に対応しました。限定の再レビュー R2 で確認され、コミットが承認されました（[DBG1_WC2_REVIEW_R1.md](DBG1_WC2_REVIEW_R1.md)、[DBG1_WC2_REVIEW_R2.md](DBG1_WC2_REVIEW_R2.md)、実測は [DBG1_WC2_MEASUREMENTS.md](DBG1_WC2_MEASUREMENTS.md)）。所有者を読めない一員の見落としは解決しておらず、WC-3・WC-4 の必須の対応です。WC-3 は設計（WC-3A。承認済み）と実装（WC-3B-1〜3）に分け、WC-3B-1（権限の構成・台帳・証明）、WC-3B-2（Windows のホスト）、WC-3B-3（回収・終わり方の判定・削除・パイプの期限）はレビューで承認され、WC-3 は完了しました。WC-4（所有者の統合）は 2026-12-14 に実装し、独立レビュー R1 で承認され、WC は完了しました（[DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) 21 章、[DBG1_WC4_REVIEW_R1.md](DBG1_WC4_REVIEW_R1.md)）。WD（GDB・起動フック・デバッグ用ビルド・ツール用のパス）は同日に実装し、2026-12-15 の独立レビュー R1 で承認され、完了しました（[DBG1_WD_REVIEW_R1.md](DBG1_WD_REVIEW_R1.md)）。WE（VS Code 拡張機能の Windows 対応）は 2026-12-15 に実装し、同日の独立レビュー R1 で承認され、完了しました（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 17 章、[DBG1_WE_REVIEW_R1.md](DBG1_WE_REVIEW_R1.md)）。WF（通しの検証）は、Windows 実機の検証が 2026-12-16 の独立レビュー R1 で承認され（[DBG1_WF_WINDOWS_REVIEW_R1.md](DBG1_WF_WINDOWS_REVIEW_R1.md)）、同日の macOS 実機の最終回帰検証で回帰はなく、2026-12-17 に承認されました（[DBG1_WF_MACOS_RESULTS.md](DBG1_WF_MACOS_RESULTS.md)）。同日、利用者の判断で、開発ブランチの `adapter::select` が Windows の C++ に GDB を選ぶようにしました（下の「DBG1 の Windows の有効化と申し送り」、[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19 章）。この変更は同日の最終独立レビュー R1 で、製品の必須の修正なしに承認され、コミット・push しました（[記録](DBG1_WINDOWS_ENABLE_REVIEW_R1.md)）。その CI の全ジョブが成功し、**2026-12-17 に DBG1 の正式な完了を記録しました**（下の「DBG1 の正式な完了」、[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 20 章）。Windows のアダプタは GDB DAP に確定しました（下の「Windows のアダプタの確定」）。DBG2 は同日に設計の基本方針を承認し、DBG2-1（R3-1〜R3-3 と CI の失敗の修正）を実装しました。DBG2-1 は独立レビュー R1 で製品の必須の修正なしに承認され、コミットしました（下の「DBG2-1 の独立レビューと DBG2-2 への申し送り」、[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md)）。続けて DBG2-2（Service の境界と必須事項）を実装しました。同日の独立レビュー R1 で製品の必須の修正が 1 件（K-1: 準備中の 3 回目の Ctrl+C）見つかり、K-1 と任意の改善 J-2 を直しました。同日の限定の再レビュー R2 で新しい必須の修正なしに DBG2-2 全体が承認され、コミットしました（下の「DBG2-2 の実装」、[DBG2_DESIGN.md](DBG2_DESIGN.md) 17〜19 章、[DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md)、[DBG2_2_REVIEW_R2.md](DBG2_2_REVIEW_R2.md)）。その CI の全ジョブが成功し、**2026-12-17 に DBG2 の正式な完了を記録しました**（下の「DBG2 の正式な完了」）。同日、利用者の判断で、**master への統合と一般の利用者向けの正式な配布を延期しました**。DBG3〜DBG6 は `feat/interactive-debugger` の中で進めます（下の「今後の開発方針（2026-12-17 の変更）」）。M3〜M6、U1・U2 は保留のままです。

## 1. フェーズ

| フェーズ | 目的 | 主な成果物 | 完了の条件 |
| --- | --- | --- | --- |
| DBG0（済） | 技術調査 | この文書群、Windows の PoC | — |
| DBG0-W2（済） | Windows の追加調査と設計の整理 | [WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md)、追加の再現資料 | — |
| DBG0-M（済） | macOS 実機で DBG0 の残りを確認 | [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md)、`poc/` の `m_*` の資料 | Apple 版 lldb-dap＋起動フックで MVP の要件が成立（CodeLLDB・Homebrew LLVM は NOT RUN） |
| DBG0-W3（済） | Windows の lldb-dap（MSYS2 の LLDB）の比較 | [WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md)、`poc/` の `w3_*` の資料 | [MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 12.4 の 7 項目に結論が出た。Windows は GDB DAP を推奨 |
| MVP の仕様・アダプタ選定（提案） | 両 OS のアダプタ、Restart の方式、起動フック・ガードの製品形、ビルドのフラグを決める | 仕様のメモ（OVERVIEW の更新） | 下の「DBG1 で結論を出す課題」のうち、仕様で決める事項が決まっている |
| DBG1-M（済。実装・レビュー完了） | MVP の最小縦切りの macOS 部分 | 隠しサブコマンドでサンプル 1 件をスナップショットにし、デバッグ用ビルドを作り、開発用の拡張機能から VS Code で開始し、FIFO で出力を受ける。仕様は [DBG1_SPEC.md](DBG1_SPEC.md)、検証は [DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md)、レビューは [R1](DBG1_REVIEW_R1.md)・[R2](DBG1_REVIEW_R2.md)・[R3](DBG1_REVIEW_R3.md) | TUI なしで、サンプルの入力・停止・ステップ・出力・終了・回収が一通り動く。R3 の後に完了を承認 |
| DBG1-W（済。2026-12-17 に DBG1 の完了を記録。WA: 契約と WB: 共通部分は済。WC-1 は実装と R1 の対応が済み。WC-2 は実装と R1 の M-1 の対応が済み、R2 で確認。WC-3A（設計）は追加条件付きで承認。WC-3B-1（権限の構成・台帳・証明）は実装済みで、独立レビュー R1 で承認（[記録](DBG1_WC3B1_REVIEW_R1.md)）。WC-3B-2（ホスト）は実装済みで、独立レビュー R1 で承認（[記録](DBG1_WC3B2_REVIEW_R1.md)）。WC-3B-3（回収・終わり方の判定・削除・パイプの期限）は実装済みで、独立レビュー R1 で承認（[記録](DBG1_WC3B3_REVIEW_R1.md)）。WC-3 は完了。WC-4（所有者の統合）は実装済みで、独立レビュー R1 で承認（[記録](DBG1_WC4_REVIEW_R1.md)）。WC は完了。WD（GDB とビルド）は実装済みで、独立レビュー R1 で承認（[記録](DBG1_WD_REVIEW_R1.md)）。WD は完了。WE（拡張機能）は実装済みで、独立レビュー R1 で承認（[記録](DBG1_WE_REVIEW_R1.md)）。WE は完了。WF は Windows 実機の総合検証と F-1〜F-4 の対応が済み、Windows 側は 2026-12-16 の独立レビュー R1 で承認（[記録](DBG1_WF_WINDOWS_REVIEW_R1.md)）。macOS 実機の最終回帰検証も同日に済み、回帰なし。2026-12-17 に承認（[記録](DBG1_WF_MACOS_RESULTS.md)）。同日に Windows で GDB を選ぶようにした（[仕様](DBG1_WINDOWS_SPEC.md) 19 章。変更していない製品のバイナリでの Windows 実機の確認は NOT RUN で、遅くとも DBG6）。最終独立レビュー R1 で承認（[記録](DBG1_WINDOWS_ENABLE_REVIEW_R1.md)）。`7887cc8` の CI は全ジョブ成功し、2026-12-17 に DBG1 の正式な完了を記録（[仕様](DBG1_WINDOWS_SPEC.md) 20 章）） | 同じ縦切りの Windows 部分。WA（終了・Restart の実測と契約）、WB（共通の状態管理）、WC（Windows の資源管理）、WD（GDB とビルド）、WE（拡張機能）、WF（通しの検証とレビュー）に分ける | 同じ契約を満たす Windows の実装（名前付きパイプ、Job Object、GDB DAP）。契約・順序・各段階の完了条件は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md)。申し送りは [DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md) 8 章 | Windows で同じ範囲が一通り動く。下の課題 1〜3 の結論が出ている |
| DBG2（済。2026-12-17 に正式な完了を記録。設計は [DBG2_DESIGN.md](DBG2_DESIGN.md)。基本方針は 2026-12-17 に承認。DBG2-1 は同日の独立レビュー R1 で承認され、コミット済み。DBG2-2 は実装済みで、独立レビュー R1 の必須の修正 K-1 を直し、限定の再レビュー R2 で承認され、コミット済み。DBG2-3（記録と完了の処理）は `bfc0edc` の CI の成功を確かめて済み。[DBG2_DESIGN.md](DBG2_DESIGN.md) 20 章） | UI 非依存の Debugger Service | `debugger` モジュール（Command・Query・Event、状態遷移の純粋関数、準備・起動仕様・出力・回収）と単体テスト | 実際のアダプタなしで状態遷移・失効・回収をテストできる。アダプタありの統合テストは環境依存として分ける |
| DBG3（2026-12-17 に範囲を変更。下の「今後の開発方針」。設計（DBG3-A）は [DBG3_DESIGN.md](DBG3_DESIGN.md)。2026-12-18 に追加の条件付きで承認。DBG3-B（導入スクリプト・案内の文言・実機の検証の道具）は実装済み（同 12 章）。同日の独立レビュー R1 で必須の修正 X-1（導入スクリプトの途中の失敗からの復旧）・X-2（S-G の回収未確認の場所）が見つかり、2026-12-19 に対応した。利用者の指示で Y-3（`atc-dev` がないときの `--uninstall`）と検証の道具の Ctrl+C も直した。同日の限定の再レビュー R2 で新しい必須の修正はなく、DBG3-B は承認され、コミットした（同 13〜16 章、[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md)、[DBG3_B_REVIEW_R2.md](DBG3_B_REVIEW_R2.md)）。DBG3 全体の完了と個人利用の開始は承認されていない。F-1（所有者の終了の後の作成で `posix_spawn` が止まる）は DBG1-M からある製品の問題で、**個人利用の開始の前の必須の対応**として別に扱う。DBG3-C（実機の検証）は未着手。2026-12-21 に、DBG3-C の Windows 実機検証の前の道具の改善（`SessionObserver` の削除の共有、`classify_stop` の判定、Windows の S-R）を行い、同日の独立レビュー R1 で承認され、コミットした（[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md)、[レビュー](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md)）。続けて推奨 R-1〜R-3 に対応し、Windows の正式な S-R の合格条件が承認された（同 11 章）。限定の再レビュー R2 の必須の修正 R2-M1（回収を確かめる前の中断で場所が消える）と任意の N-2〜N-4 にも対応した（同 12 章、[R2](DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md)）。2026-12-23 の最終の限定再レビュー R3 で、必須の修正なしに改善の全体が承認され、コミットした（[R3](DBG3_C_WINDOWS_TOOLS_REVIEW_R3.md)）。同日に Windows の正式な実機検証を行い、既定のチェック 23/23 と正式な S-R に合格した（[記録](DBG3_C_WINDOWS_RESULTS.md)）。独立結果確認の途中の変異テストで[事故](DBG3_C_PROCESS_INCIDENT.md)が起き、検証の道具にプロセスの安全対策を入れた（[設計と結果](DBG3_C_PROCESS_SAFETY_DESIGN.md)。Windows は独立レビューと実機検証が済み、macOS は M-1 が必須で実機検証は禁止）。その後に[独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md)を終え、利用者がその結果を受け入れて、**Windows の正式な実機検証は完了した**。Windows の個人利用は、普段の環境への導入と簡単な動作確認を残した条件付きの承認（DBG3_DESIGN.md 18 章）。DBG3-C 全体と DBG3 全体は承認されていない。後続課題: 隔離した VS Code が普段の `argv.json` を変える問題（両 OS。次に `vscode.py` を動かす前）、macOS で残った `atc-dev` を見つけない問題。macOS の正式な実機検証は未実施） | VS Code 連携と、利用者自身の Windows・macOS で簡単に導入・更新できる状態 | 拡張機能（要求の受付、`startDebugging`、状態の通知、終了依頼）、ファイルプロトコル、利用者自身の環境への導入・更新の方法（具体的な方法は DBG3 の設計で決める。一般の利用者向けの配布・Marketplace への公開・自動のインストールは延期） | 複数ウィンドウ、受け手なし、エディタの終了、Restart の各場合が仕様どおり。**R3-1 の修正と検証が、正式配布の前に終わっている（必須）**。正式配布の延期の後も、**R3-1 の実際の認証ダイアログでの検証と、実際の VS Code での Stop の直後の `go` の検証が、DBG3 での個人利用の開始の前に終わっている（必須）** |
| DBG4（**今は違う**: 右の範囲に加えて、保存・`r`・Contest の切り替え・Refresh・Home・終了との共存も DBG4 で作った。動きは [INVARIANTS.md](../INVARIANTS.md#5-watch--tui-consistency) 5 章） | TUI 統合 | Start Debugger の操作、状態と出力の表示、終了操作 | Sample を選んで開始し、デバッグ後に通常の Watch に戻る |
| DBG5（**今は違う**: Watch との共存は DBG4 で作った。残るのは User Input と Stress 反例のデバッグ） | User Input・Stress 反例・Watch との共存 | 入力の種類の追加、6 章（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md)）の各ケースの実装とテスト | 保存・削除・Contest 切り替え・Refresh・Home・終了の各ケース |
| DBG6 | Windows・macOS の総合検証 | 両 OS の検証記録、利用者向け文書、INVARIANTS・ARCHITECTURE の更新 | 両 OS の回帰と手動の画面確認。macOS は、ゾンビを残す 6 件と、Developer mode が無効な実機の確認を含む。Windows は、DBG1 の有効化の後の変更していない製品のバイナリでの実機の確認を含む（それより前に Windows 実機を使えるなら、そのときに済ませる。[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19.5） |

### DBG1 で結論を出す課題

1. **Windows の非 ASCII パス**: W2 で、成果物と cwd を ASCII に置き、ソースが非 ASCII なら開始時だけ拒否する案を推奨とした（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.4）。成果物の置き場所（ユーザー名を含む `%LOCALAPPDATA%`）の決め方が残る。
2. **GDB DAP の Locals の失敗**: W2 で原因（GCC 16.1 の libstdc++ の map・set の不具合と未構築の値）を特定し、保護スクリプトで解消した。採否の判断が残る。
3. **GDB DAP の文字列の `args`**: 文書化されていない挙動への依存を受け入れるか。受け入れない場合は cppdbg・LLDB 系、または GDB の版の固定と起動時の検査で守る。
4. **lldb-dap（Windows）の比較**: DBG0-W3 で実施した（下の「DBG0-W3 の結果と DBG1 への引き継ぎ」）。実施前の計画: DBG0-M で macOS の lldb-dap が成立したので、DBG0-W3 として優先して比較する。MSYS2 の LLDB 23.1.7 で libstdc++ の表示、`stdio`、Restart での `launchCommands` の再実行、LLDB の Python の有無を確かめ（導入は利用者の了承後）、両 OS で成立すれば LLDB 系への統一を検討する。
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

### DBG0-W3 の結果と DBG1 への引き継ぎ

2026-12-12 の DBG0-W3 の結果と提案です。レビュー後の決定は次の節にあり、食い違う場合は次の節を優先します。

1. **Windows のアダプタ**: GDB DAP を推奨する。MSYS2 が現在配布している LLDB 23.1.7-1 は Python なしで、libstdc++ のコンテナを `size=0` と誤表示する。Python ありの 22.1.8 は MVP の条件を満たしたが、通常の導入手順では入手できない。
2. **切り替えの確認は 1 回だけ**（2026-12-12 に実施済み。Python を戻した版は未公開で、GDB DAP に確定した）: DBG1 で Windows の部分に着手する直前に、Python を戻した版（23.1.7-2 以降）が配布されていれば、`w3_locals.py states`・`w3_restart.py`・`w3_vscode.py` を実行する。22.1.8 と同じ結果なら切り替えを判断し、そうでなければ GDB DAP で進める。新しいアダプタの比較は行わない。
3. **DBG1 は macOS の縦切りから始める**: 導入なしで成立していて、Windows のアダプタの判断を待たずに、共通部分（Service の境界、世代の確定、ファイルプロトコル）を作れる。
4. **上の「課題」1〜5 の状態**: 1（非 ASCII）は W2 の方針のまま。2（Locals）は保護スクリプトに `unordered_map` の補正を加える。3（文字列の `args`）は GDB 18.1 のソースでも通ることを確認し、リダイレクトの失敗も `main` の先頭で検出できた（グローバル変数の初期化やコンストラクタよりは後）。5 の「所有者の消失の検知」「リダイレクト失敗の判定」は PoC で解決し、残りは製品実装時に決める。
5. **機会があれば確かめること**: Windows は GDB 18.1 と GCC 16.2.0 の組み合わせ（現在の環境の更新は必須としない）、macOS は Python を使わない `script` 方式（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 7.2）。

### DBG0 の終了と DBG1 以降の決定事項

2026-12-12 の DBG0-W3 のレビューで、DBG0 の主要な技術調査を終了し、次を決定しました。

1. macOS は Apple 版 lldb-dap を採用する。
2. Windows は GDB DAP を**暫定採用**する（2026-12-12 に確定。下の「Windows のアダプタの確定」）。
3. DBG1 は macOS から始める。
4. Windows の実装の直前に、Python を戻した MSYS2 の LLDB を **1 回だけ**確認する（実施済み）。未配布の場合、または既存の検証条件（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md) 1 章の切り替えの条件）を満たさない場合は、GDB DAP で進める。
5. Windows で GDB と LLDB の両方を正式に対応する必要はない。
6. 追加の主要な技術調査は行わない。

設計と実装で守る注意事項も、あわせて決定しました。

1. **GDB の `main` の先頭での確認の限界**: `stopAtBeginningOfMainSubprogram` で止まる時点では、グローバル変数の初期化やコンストラクタがすでに実行されている。この確認を「利用者のコードが一切動く前」の保証とは扱わない。コンストラクタが行った入出力は、リダイレクトに失敗していても止められない。確認の後に自動で Continue する場合は、**利用者自身のブレークポイントを飛ばさない**。`main` の先頭の行に利用者のブレークポイントがある場合は止まったままにする。コンストラクタの中のブレークポイントで先に止まる場合もあるので、最初の停止を `main` の先頭と決めつけない。
2. **回収の結果は 3 つに分ける**: アダプタホスト自身が異常終了すると、プロセスの回収を確かめないままロックが解放される。ロックが取れることだけでは回収の完了とみなさない。**正常回収**（ホストが、プロセスがないことを確かめたと記録して終わった）、**異常終了**（記録がないままロックが解放された）、**回収未確認**（確認の期限切れなど、プロセスがないことを示せない）を区別し、後の 2 つでは資源を削除しない。W3 の PoC のホストはこの記録を残さず、10 秒で確認を打ち切った場合もロックを放す。
3. **世代の失効と回収を区別する**: 新しい実行世代の要求で旧世代が失効するのは**論理的**な扱いで、旧世代の出力・通知を受け付けなくなることを指す。旧世代のプロセスと子孫が実際に終了したことは、別に確かめる。アダプタの中で Restart を処理する lldb-dap では、旧世代の子孫がアダプタの終了まで残る可能性がある（macOS はグループガードで世代ごとに回収できることを確認済み。Windows の LLDB では未確認）。
4. **Python を使わない LLDB の起動方式の注意**: シェルの引用符と環境変数の展開は OS で違う（Windows の `platform shell` は空白を `\` でエスケープし、展開は `%VAR%`。macOS は `$VAR`）。`launch.lldb`・`checked.lldb` は固定の名前なので、要求側のコマンド自体が起動できないと、**前の世代の成功ファイルが再利用され得る**。使い終えた時点と世代の失効時に所有者側でも消し、内容を世代と照合する。macOS では、検証済みの Python の起動フックも候補として残す。
5. **開発環境の更新は必須としない**: GDB 18.1・GCC 16.2.0 の確認のために、現在の MSYS2 を更新することは求めない。必要になった場合は、隔離した環境か、利用者の承認を得た環境で行う。
6. **Restart で使うもの**: 同じセッションの Restart では、同じ入力スナップショットと**同じバイナリ**を使う。再ビルドは別のセッションの開始として扱う。
7. **PID・PPID だけで終了対象を決めない**: PID は再利用される（W3 の調査中に、無関係な常駐プロセスが PoC のプロセス木に混ざった）。保存した PID・PPID だけを根拠に終了させず、Job Object・プロセスグループ、開いたままのハンドル、生成時刻の照合を使う。

### Windows のアダプタの確定

2026-12-12 の DBG1-W の着手準備で、上の決定事項 4 の確認を行いました。Python を戻した MSYS2 の LLDB（23.1.7-2）は公式リポジトリに未公開だったので、**Windows は GDB DAP で確定**です。今後の公開は待たず、比較もやり直しません。GDB 18.1・GCC 16.2 の検証は着手の条件にしません。

### DBG1-M の完了と持ち越し

2026-12-12 の独立レビュー R3（[DBG1_REVIEW_R3.md](DBG1_REVIEW_R3.md)）の後、DBG1-M の完了を承認しました。R3 の指摘 4 件は直さずに持ち越し、期限を次のように決めました。

| 事項 | 期限 |
| --- | --- |
| **R3-1**: 起動の途中で終了を求めると、何も動いていなくても OS の再起動までデバッガを使えなくなることがある | **DBG3 の正式配布の前までの必須修正**（検証を含む）。DBG2-1 で案 W を実装（macOS。ホストが起動の期限まで起動フックの記録を待つ。期限までに作成が終わらない場合は今までどおり回収未確認。[DBG2_DESIGN.md](DBG2_DESIGN.md) 8.1）。独立レビュー R1 で承認（[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md)）。模擬の検証だけで、**実際の認証ダイアログでの検証は DBG3 の正式配布の前に行う**（Developer mode の変更は別途承認） |
| R3-2: 実行中にディレクトリが消されると、`lost.json` ができるまで次が始まることがある | DBG2。DBG2-1 で実装（macOS。[DBG2_DESIGN.md](DBG2_DESIGN.md) 8.2） |
| R3-3: `files.lock` の保持期間を確かめる回帰テスト | DBG2。DBG2-1 で実装（macOS。[DBG2_DESIGN.md](DBG2_DESIGN.md) 8.3）。Windows のテスト（T3-4）は未実施の回帰テストで、次に Windows 実機を使えるときに確かめる |
| R3-4: 既存の runner のコンパイルの取消の競合 | デバッガとは独立した既知の問題（4 章） |
| 共通部分のエラーメッセージにある macOS 固有の表現の分離 | DBG1-W |
| ゾンビを残す 6 件の最終のコードでの確認、Developer mode が無効な実機の確認 | DBG6 |

### DBG1-WB の完了と持ち越し

DBG1-WB（共通の状態管理）は、独立レビュー（[R1](DBG1_WB_REVIEW_R1.md)・[R2](DBG1_WB_REVIEW_R2.md)）、指摘の修正、両 OS の CI、macOS 実機の回帰検証（[DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md)。対象は `a1416b9`）を終え、2026-12-13 に正式な完了を承認しました。製品の新しい不具合は見つかっていません。持ち越す事項は次のとおりで、詳しくは [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 14.3 にあります。

| 事項 | 段階 |
| --- | --- |
| L-3: 終了判定の契約（`judge_end` と `EndEvidence`） | WC-3B-3（実装済み。[設計](DBG1_WC3_DESIGN.md) 20 章。所有者からの使用は WC-4） |
| L-4: アダプタの登録の欠番 | WC-4（実装済み。[設計](DBG1_WC3_DESIGN.md) 21 章） |
| `NoticeReader` が、一時的に読めない通知も消す | WC-4（実装済み。両 OS） |
| 所有者の 1 回の確認の間に Restart が 4 回以上重なると、予告が失われる（`NewAdapter` だけ） | WC-4（実装済み） |
| Windows 固有の資源管理 | WC-1（済。R1 に対応済み）、WC-2（済。R1 の M-1 に対応し、R2 で確認）、WC-3A（設計。承認済み）、WC-3B-1（実装済み。R1 で承認。組み込みの必須の条件は [R1](DBG1_WC3B1_REVIEW_R1.md) 9 章）、WC-3B-2（実装済み。R1 で承認。組み込みの必須の条件は [R1](DBG1_WC3B2_REVIEW_R1.md) 9 章）、WC-3B-3（実装済み。R1 で承認。組み込みの必須の条件は [設計](DBG1_WC3_DESIGN.md) 20.9 と [R1](DBG1_WC3B3_REVIEW_R1.md) 8 章）、WC-4（実装済み。R1 で承認。[設計](DBG1_WC3_DESIGN.md) 21 章、[R1](DBG1_WC4_REVIEW_R1.md)）。WC は完了。内訳は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 15 章と [DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) |
| L-2: `describe` の例外の後に登録が残る | WE（実装済み。仕様 17.7） |
| 異常終了の後の `disconnecting` の抑制、Windows の拡張機能の問題 | WE（実装済み。仕様 17 章） |

R3-1〜R3-4 と DBG6 の確認の期限は、上の表のまま変えていません。

### DBG1-WC-2 からの申し送り

詳細は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 15.8.6・15.8.8 にあります。

| 事項 | 段階 |
| --- | --- |
| **所有者とホストが同時に消えた後の判定を改める。** Job の名前の消失と、記録したプロセスの終了だけでは、停止済みと判定できない（記録していない子孫が動いていた実測がある）。O-1・O-3 と一緒に決める。第三のプロセスに Job のハンドルを持たせる方法は採らない（WC-3A） | 契約は WC-3A、判定は WC-3B-3（実装済み。`reclaim::examine`）、`sweep` への組み込みは WC-4 |
| 次の atc が Job を名前で開くと、そのハンドルで Job が生き続ける。開いた後の扱いを決める（WC-3A: 開かない。名前を開けないことと、ないことを区別する） | WC-3B-3（実装済み。同じ起動の中では開かない。違う起動では `Job::exists` で有無だけを調べてすぐ閉じる） |
| 世代の交代は「古い出力を閉じる → 古い Job の停止を確認する → 新しいパイプを作る」の順番で行う | WC-4 |
| **R2-1（必須）: 所有者を読めない一員の見落とし**（R1 の M-1 の残り。[R2](DBG1_WC2_REVIEW_R2.md) 3 章）。atc より高い権限の一員（**エディタだけが管理者として動く場合**を含む。通常の操作なので範囲外にしない）、`OWNER RIGHTS`、所有者の変更、別のアカウントの 4 種類で、所有者は終了を命じられた一員を見落とし得る。支援する権限の構成を決め、ホストの権限を記録し、所有者と違えば確認したとしないか、開始の前に拒否するなどを決める。ホストが得た終了の確認の結果を所有者がどう扱うかも決める。WC-3A で権限の構成の確認と台帳による証明に決め、WC-3B-1 で部品を実装した | WC-3B-1（部品）、WC-3B-2・WC-4（組み込み） |
| **R2-1（必須）**: `owner.rs` を Windows で有効にする前に、支援する権限の構成で誤った回収成功が起きない契約を確立する。確認できなければ新しい実行を許可しない。`Job::end` の `Confirmed` を、仕様 3.2 の保証の範囲の外で終了の証明に使わない | WC-4 |
| ホストは複数のスレッドからプロセスを起動しない。`Launch` をログに出さない | WC-3B-2（対応済み。`Launch` の `Debug` は変数の名前だけを表示する） |
| パイプの取消の失敗時の待ちを、終了の期限とそろえる。読み手を切り離したら、出力の回収が終わっていないことを記録し、後続の世代を許可しない条件を決める。取消に失敗しても `OVERLAPPED` とバッファを早く解放しない | WC-3B-3（実装済み。`Sinks::finish_within` と `Finished::Detached`、`reclaim::replace`） |
| 世代の交代の前の確認の上限（5 s）と `END_LIMIT`（10 s）をそろえる。`client` の生成時刻と接続時刻の照合、`go` の条件、`connected()` の観測の遅れ | WC-3B-3（期限: `Deadline` を 1 つ作り、5 s と 10 s は別の用途のまま残りを渡す）・WC-4（ほか） |
| GDB がリダイレクトに失敗し、接続の直後に閉じる場合を実機で確かめる | WD |
| `runner.rs` の Job への割り当てを、作成と同時（`PROC_THREAD_ATTRIBUTE_JOB_LIST`）にする。今は、作成と割り当ての間に atc が落ちると、停止したままのプロセスが Job の外に残り得る（動きはしない）。デバッガとは別の作業で、時期は未定（R1 の L-8） | 未定 |

### DBG1-WC-1 のレビューからの申し送り

独立レビュー R1（[DBG1_WC1_REVIEW_R1.md](DBG1_WC1_REVIEW_R1.md)）の任意の改善 4 件は、WC-1 では実装せず、次の段階で扱います。契約は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 15.3・15.4・15.6 にあります。

| 事項 | 段階 |
| --- | --- |
| **O-1（必須）**: Windows では `BootId` の不一致だけで回収確認済みにしない。ロック・Job・記録したプロセスと照合し、矛盾・確認不能は回収未確認とする。記録していない子孫の終了を証明できない制限は維持する | 契約は WC-3A。判定は WC-3B-3（実装済み。`reclaim::judge`。自動の削除は無効のまま）、適用は WC-4（共通の `classify` をそのまま使わない）。実際の再起動・休止状態での確認が済むまで、Windows で自動の削除を有効にしない |
| O-2: ホストがロックを取れなかったときに、空いたロックファイルが残る。欠番を確定した後に、遅れたホストが `started` を書けない仕組みを設ける（後の番号や経過時間だけで先のホストの消失を確定しない） | WC-3B-2（ホスト側、取り直し、番号のロックの下の `skipped` を実装）・WC-4（所有者からの使用。L-4） |
| O-3: 記録した番号が、開けないプロセスに再利用されると、確認不能が続く。確認不能を終了済みには変えない | WC-3A で調査。記録したプロセスを照会しない判定にしたので、`NtQuerySystemInformation` は使わない（候補として残す） |
| O-4: ほかのプログラムがロックファイルを排他で開いていると、`store.lock` の期限付きの待機がすぐに失敗する | WC-4 |

### DBG1-WC-3B-1 のレビューからの申し送り

独立レビュー R1（[DBG1_WC3B1_REVIEW_R1.md](DBG1_WC3B1_REVIEW_R1.md)）で承認されました。`Proof` を作る関数が呼び出し側から受け取り、型では縛らない条件を、組み込みの必須の条件にしています（詳細は同 9 章。任意の改善 O-1〜O-7 は同 10 章）。

| 事項 | 段階 |
| --- | --- |
| **S-1（必須）**: `IsTokenRestricted` の失敗を「制限なし」と区別する。`Account` を記録・照合に使う前に直す | WC-3B-2（対応済み。`TokenRestrictedSids` を読む） |
| **S-2（必須）**: `settle` に渡す `SameAccount` は、セッションと、そのアダプタのホストの `started` の `account` との照合に限る。できれば型で縛る | WC-3B-2（型で縛った。`SameAccount` はセッションと番号を持ち、台帳は作るときに受け取る。ホスト側は対応済み）・WC-4（所有者が `started` の `account` と照合する） |
| **S-3（必須）**: ホストは `Job::open(job_name(session, adapter))` の直後、何も起動する前に `Tally::begin` を呼ぶ | WC-3B-2（対応済み。`Tally::open` が名前を決めて開き、すぐ始める） |
| **S-4（必須）**: `Proof` は値で受け取り、アダプタを確かめる。`reclaimed.json`・`result` の同一性は、`Watched`・`Tally` に結び付いた文脈から取る | WC-3B-2（ホストの `result`。対応済み）・WC-3B-3（`Reclaimed::new`・`replace`・`end_generation`。対応済み）・WC-4（所有者からの使用） |
| **S-5（必須）**: 所有者の `nobody_starts` は、ホストのロックと所有者自身の実際の確認にする | WC-4 |
| **S-6（必須）**: `settle` は期限を少し過ぎて戻り得る。Restart の 5 s などの全体の期限は呼び出し側が守る | WC-3B-2（`settle` は 1 つの期限を受け取り、証明は期限に間に合ったかを持つ。ホストは対応済み）・WC-3B-3（`Deadline` と `replace`。期限を過ぎた証明・許可を拒否する。対応済み）・WC-4（所有者からの使用） |
| **S-7（必須）**: 結果を決めた後に `Watched` を手放す。同時に監視する Job の資源を見積もるか上限を設ける | WC-4 |
| **S-8（必須）**: 実際の GDB で、回収未確認の頻度、子を作ってすぐハンドルを閉じるプログラム、通知が多いときの読み手と `Ledger` の破棄を測る。通常の実行で頻繁に回収未確認になるなら、公開の前に改善する | WD・WF |
| **S-9（必須）**: `Proof::is_verified` が偽（管理者どうし）の証明の扱いを決める。実環境で確かめるまで検証済みとしない | WC-4 |

### DBG1-WC-3B-2 のレビューからの申し送り

独立レビュー R1（[DBG1_WC3B2_REVIEW_R1.md](DBG1_WC3B2_REVIEW_R1.md)）で、必須の修正なしに承認されました。上の S-5・S-7・S-8・S-9 はそのまま残ります。詳細はレビューの 7・9・10 章にあります。

| 事項 | 段階 |
| --- | --- |
| **N-1（必須）**: 共通の所有者のコード（`owner.rs` の `adapter_standing`）は、ホストの `result` の `left.reclaimed` を回収の根拠にする。Windows では所有者が生きている間は使わず、所有者の台帳の証明だけを根拠にする。所有者が消えた後の受け入れには、`HostResult` の `account` が通常の権限の構成であることを加える | WC-3B-3（接続の契約: macOS だけの `platform::host_proved_end` を通し、Windows には置かない。受け入れは `reclaim::examine`。対応済み）・WC-4（所有者の組み込み） |
| **N-2（必須）**: `HostResult` には、証明が期限に間に合ったかが記録されない。期限のある許可にホストの `result` を使わない | WC-3B-3（`replace` は所有者の証明だけを受け取る。`HostResult` に `proof.inTime` を記録した。対応済み）・WC-4 |
| **N-3（必須）**: `host::skip` はロックファイルのある番号にだけ使い、`Held`・`Registered`・エラーを欠番にしない。所有者は終わるとき、自分のロックを放してからアダプタのロックを見る | WC-4 |
| macOS のテスト `a_program_that_ends_with_its_host_shows_no_exit_code` は、所有者がセッションを消した後に通知を書いて失敗することがある（テスト固有の競合。製品の判定には影響しない）。修正案を macOS で確かめてから入れる | 2026-12-16 の macOS 実機の最終回帰検証で、修正案のとおり直し、macOS で確かめた（[DBG1_WF_MACOS_RESULTS.md](DBG1_WF_MACOS_RESULTS.md) 8 章。`39f9daa`） |
| 任意の改善 O-1〜O-4（標準入出力の共有の回帰テストの取り込み、panic のときのロックの解放の順番、`HostResult` への証明の構成と期限の記録、`result` の理由の文言） | WC-3B-3（すべて対応済み） |

### DBG1-WC-3B-3 からの申し送り

実装の記録は [DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) 20 章です。独立レビュー R1（[DBG1_WC3B3_REVIEW_R1.md](DBG1_WC3B3_REVIEW_R1.md)）で、製品の必須の修正なしに承認されました。これで WC-3 は完了です。WC-4 への必須の申し送りは設計の 20.9（C-1〜C-9）と、レビューの 8 章の一覧にあります。上の S-5・S-7・S-8・S-9、N-3 と、次の表が残ります。

| 事項 | 段階 |
| --- | --- |
| 所有者を Windows で有効にするとき、`adapter_standing`・`classify`・`finish` を `reclaim` の関数（`end_generation`・`replace`・`Reclaimed`・`examine`・`remove_owned`・`remove_earlier`）に置き換える。`host_proved_end` を Windows に作らない | WC-4 |
| 起動の識別子の違いによる削除（`REMOVES_AFTER_RESTART`）を、実際の再起動と休止状態からの復帰で確かめてから有効にする。それまでは再起動も案内しない | WC-4 以降（OS の再起動は別に承認を得て行う） |
| `ERROR_DIR_NOT_EMPTY`（145）が削除の途中で実際に起きるか | WF |
| 管理者どうしの構成の証明（`is_verified` が偽）は、`replace`・`Reclaimed`・ホストの `result` のどれでも受け入れていない。実環境で確かめた後に扱いを決める（S-9） | WC-4・WF |
| **C-9（必須。R1 で追加）**: Restart ごとに新しいアダプタ番号になるが、`replace` は古い世代の証明を使い切る。Restart のあったセッションの `reclaimed.json` に要る古い世代の証明の扱い（`Replaced` が証明を持つように API を小さく変えるか、古い `Watched` を保持して確かめ直すか）を、所有者を組み込む前に決める | WC-4 |
| `replace` には `end_generation` と同じ期限と古い `Sinks` を渡す（C-2 の補足）。型で保証する案（R1 の O-1・O-2）、`Stop` とセッションの照合（O-3）、`NUMBERS` を超える番号を矛盾にする（O-4。自動の削除を有効にする前に） | WC-4 |
| **N-5**（WC-3B-2 の R1）: 実際のエディタが標準入出力に同じハンドル（双方向のパイプなど）を渡す場合の、作成・解放・終わりの伝わり方を実環境で確かめる | WD・WF |
| **WE の通知の修正**: 拡張機能は `onError`・`onExit` の後の `terminate`・`disconnect` を `disconnecting` として送らない。これがないと異常終了が Stop に見える。Windows のデバッガの公開の条件（仕様 2.5、設計 9.3） | WE（実装済み。仕様 17.7） |
| 実際の GDB での回収未確認の頻度（S-8）。昇格した CI の runner でだけ動く管理者の構成の確認と、前回の CI の失敗の原因（`SeDebugPrivilege` の受け継ぎ）の runner での確認 | WD・WF |

### DBG1-WC-4 からの申し送り

実装の記録は [DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) 21 章です。独立レビュー R1（[DBG1_WC4_REVIEW_R1.md](DBG1_WC4_REVIEW_R1.md)）で、製品の必須の修正なしに承認され、WC は完了しました（M20 は回帰テストで検出するようにした）。C-1〜C-9、O-1〜O-4、上の表で WC-4 とした事項（L-4・N-3・S-5・S-7・S-9、`NoticeReader`、4 回以上の Restart、`store.lock` の共有違反、世代の交代の順番、`go` の条件、R2-1）は実装しました。Windows ではまだデバッグを開始できません（`adapter::select` が拒否する）。残る事項:

| 事項 | 段階 |
| --- | --- |
| GDB を起動するアダプタ、`AdapterKind::Gdb` の名前・環境の確認、フックが `launched` を書いて `go` を待つこと、`build.lock` と `main.exe` の保持の実機での確認、S-8・N-5 | WD |
| 拡張機能の Windows 対応、`onError`・`onExit` の後の `disconnecting` の修正（公開の条件）、エディタの登録（C-6 の判定に要る） | WE（実装済み。仕様 17 章） |
| 実際の統合ターミナルを閉じた場合、回収未確認の頻度、再起動・休止状態からの復帰と自動の削除（C-8。OS の再起動は別に承認を得る）、`ERROR_DIR_NOT_EMPTY`、古い Windows 10 の扱い | WF |
| パイプのクライアントの照合は同一性の証明ではない（R1 の 5.3）。GDB が両方のパイプを自分で開き、ほかのプロセスが先に開いたらプログラムを作らずに失敗することの実機での確認。Q-1（`check_program` の結果を `launched` の記録に結び付ける） | WD |
| Q-3（通常のファイルでない通知で読み取りが止まる。両 OS。通知の書き方と一緒に決める） | WE（実装済み。仕様 17.8） |
| Q-2（取り下げられた要求の世代の交代の期限を使い続ける。安全側。S-8 の実測と一緒に頻度を見る） | WF |
| `NoticeReader`（Unix のテストの `chmod 000` を含む）・`Session`・共通の所有者の変更を含めた macOS のテストの実行 | 次の macOS の確認 |
| WC-4 の変更での最初の CI（昇格した runner）。`Fixture` を使う所有者のテストが runner で通ることは未確認 | 次の CI |

### DBG1-WD の実装と申し送り（2026-12-14 に実装、2026-12-15 に独立レビュー R1 で承認。WD は完了）

実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 16 章です。GDB の発見と確認、ツール用のパスと開始の前の拒否、デバッグ用ビルド（`main.exe`・`.debug_info`）、起動フック（`launched`・`go`・失敗の記録とプログラムの終了・設置の失敗で GDB を 9 で終わらせる包み）、ホストが GDB を起動する部分、Q-1 を実装し、実際の GDB 17.2・GCC 16.1 と製品の `atc.exe` で 2 章・5 章の経路を確かめました。上の表で WD とした事項（GDB のアダプタ、`build.lock` と `main.exe` の保持の実機での確認、GDB の実際のリダイレクトの失敗、Q-1、S-8、N-5）はすべて扱いました。`adapter::select` は Windows で GDB をまだ選ばず、一般の利用者は開始できません。

| 事項 | 結果・段階 |
| --- | --- |
| S-8 | 実測済み: 5 条件 × 10 回で回収未確認 0。終わりは通常 65〜75 ms 前後、全プロセッサの負荷で最大 2 s 程度（2 回、計 100 回）。公開の前の改善は不要（16.9）。実際のエディタでの再確認は WF |
| N-5 | 実測済み: 標準入出力に同じ同期のハンドルを渡すと GDB は DAP に答えないが、セッションは安全に終わる（16.10）。VS Code に固有の確認は WF |
| ほかのプロセスが先にパイプを開いた場合 | 以前の想定と違い、GDB はプログラムを作る。所有者の拒否とフックで `main` の前に止まり、完全回収になる（16.6）。製品の判定は変えていない |
| 拡張機能の `gdb` の起動設定、`describe` の cwd、`onError`・`onExit` の後の `disconnecting`、Q-3 | WE（16.14。実装済み。仕様 17 章） |
| 実際の VS Code での全経路、統合ターミナル、Q-2、GDB 18.1・GCC 16.2（導入は別に承認）、再起動・休止状態（C-8） | WF |
| 独立レビュー R1（[記録](DBG1_WD_REVIEW_R1.md)）: 製品の必須の修正なし。S-8 は各条件 3 回の再実行でも回収未確認 0 | 完了 |
| R1 の R-1: GDB は `-x` のファイルを読めないと警告だけで続ける。製品の経路では起きないが、`-x` の後の `-ex` で設置の印を確かめる多重の防御を、公開の前に入れるか決める。`launch` に `env` を渡さない（GDB はプログラムの環境を空にしてから設定する） | WE（採用して実装済み。仕様 17.6・17.9） |
| R1 の R-2（`gdb.json` の中身の同一性）、Restart の交代を負荷の下で測る（`REPLACEMENT_LIMIT` との余裕） | WF |
| R1 の R-3（機能の確認の取消）・R-4（ホストの cwd の検査のパスの形） | WE（実装済み。仕様 17.9） |
| R1 の R-5（フックがプログラムを特定も終了もできない場合の続行。`failed` の公開に頼らない） | WE（GDB 自身を終わらせる形で実装済み。仕様 17.9） |
| WC-2 の `job` のテストの補助 `children` が、親のプロセス番号の受け継ぎで無関係なプロセスを子に数える（R1 の 6 章）。テストだけの修正 | WE で修正（仕様 17.11） |

### DBG1-WE の実装と申し送り（2026-12-15 に実装し、独立レビュー R1 で承認）

実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 17 章です。拡張機能を Windows で有効にし（状態ディレクトリは `atc debugger state` から受け取る、ファイルの読み取り、Workspace との対応、GDB の起動設定）、Restart・終了通知・登録の寿命（`onError`・`onExit` の後の抑制、L-2）、Q-3、WD レビューの R-1・R-3・R-4・R-5、WC-2 のテストの補助の修正を実装しました。Node.js のテストを両 OS の CI に加えました。`adapter::select` は Windows で GDB をまだ選ばず、`REMOVES_AFTER_RESTART = false` のままで、一般の利用者は開始できません。同日の独立レビュー R1（[記録](DBG1_WE_REVIEW_R1.md)）で、製品の必須の修正なしに承認され、WE は完了しました。レビューでは、古いアダプタから遅れて届く `onError`・`onExit` の回帰テストを 1 件加えました。

| 事項 | 段階 |
| --- | --- |
| 実際の VS Code での 2・4・5 章の全経路（拡張機能から GDB まで）、統合ターミナルを閉じた場合、通常の VS Code での Extension Host の異常終了 | WF |
| Restart の交代を負荷の下で測る（`REPLACEMENT_LIMIT` との余裕）、S-8 を実際のエディタで、N-5 の VS Code に固有の部分 | WF |
| R-2（`gdb.json` の中身の同一性）、Q-2、GDB 18.1・GCC 16.2（導入は別に承認）、再起動・休止状態（C-8。別に承認） | WF |
| macOS 実機の回帰（WE の共通の変更: `NoticeReader`、拡張機能の通知・読み取り・L-2・異常終了の後の抑制）。macOS の CI で `node --test` と Rust のテストが通ることの確認 | WF（CI は次の push） |
| `tools/debugger-check` の Windows 対応（`common.py` は `place` に `session` を渡していない）。実際の VS Code での Restart の終わりと次のアダプタの順番。以前から残っている macOS のテスト固有の競合（WC-3B-2 レビュー 7 章） | WF |
| R1 の任意の改善 E-1（開いている最中の `atc.executablePath` の変更が失われる）、E-2（状態ディレクトリの上位のジャンクション）、E-3（`Receiver.start()` の途中の失敗で窓が受け付けなくなる） | WF で実装（仕様 18.5） |
| `adapter::select` で GDB を選ぶこと、`REMOVES_AFTER_RESTART` | WF の後、利用者の判断 |

### DBG1-WF の総合検証と申し送り（2026-12-15。F-3・F-4 への対応は 2026-12-16）

検証の記録は [DBG1_WF_WINDOWS_RESULTS.md](DBG1_WF_WINDOWS_RESULTS.md)、実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 18 章です。前回の CI の失敗（`gdb_launch.py` の CR LF の取り出し）を直し、`tools/debugger-check` を Windows に対応させ、実際の VS Code・拡張機能・`atc.exe`・GDB で 2・4・5 章の経路を確かめました。見つかった F-1（フックの `go` の読み取りの共有違反）・F-2（行末の `\r` の表示）と、R-2（GDB の同一性）・E-1〜E-3 を実装しました。2026-12-16 に、Restart の F-3（所有者が、予告から 2 s たっても終わらないアダプタのプログラムだけを終わらせる）と F-4（拡張機能が、重なった Restart の `disconnect` を Restart として伝える）に対応しました（記録の 6.5、仕様 18.8・18.9）。`adapter::select` は Windows で GDB をまだ選ばず（検証は `select` だけを変えた検証用ビルド）、`REMOVES_AFTER_RESTART = false` のままです。DBG1 の完了はまだ記録しません。

| 事項 | 段階 |
| --- | --- |
| macOS 実機の回帰（WE・WF の共通の変更、`vscode.py`・`check.py` の変更）、macOS と Windows の CI | 実機の回帰は 2026-12-16 に済み、回帰なし。2026-12-17 に承認（[記録](DBG1_WF_MACOS_RESULTS.md)）。`4508c57` の CI は全ジョブ成功 |
| 独立レビュー | Windows 側は 2026-12-16 の R1 で、製品の必須の修正なしに承認（[記録](DBG1_WF_WINDOWS_REVIEW_R1.md)。任意の改善 O-1〜O-3 は、Windows 実機が要るので最終確認または後続の保守）。macOS 実機の回帰の結果は [DBG1_WF_MACOS_RESULTS.md](DBG1_WF_MACOS_RESULTS.md) で、2026-12-17 に承認 |
| `adapter::select` で GDB を選ぶこと | 上の 2 つの後、利用者の判断。2026-12-17 に有効にした（下の「DBG1 の Windows の有効化と申し送り」） |
| F-3・F-4 の後に残る VS Code の制限（Restart を続けて押すと VS Code 自身がデバッグセッションを終える。まったく答えない GDB の Restart の後にツールバーが残る（ウィンドウの再読み込みで戻る）。どちらも安全側） | 2026-12-17 に既知の制限として受け入れた（[仕様](DBG1_WINDOWS_SPEC.md) 19.6） |
| `REMOVES_AFTER_RESTART` と C-8、GDB 18.1・GCC 16.2、MSYS2 の更新、管理者としての実行、`subst` | 別に承認を得る |
| GDB の Step Into が libstdc++ に入る（`skip` で避けられる見込み） | 使い勝手の改善の候補 |
| O-M1: 世代の出力が単独の CR で終わると、その CR は終了コードの表示の後に、その世代の別の行として出る（F-2 の設計どおり。[DBG1_WF_MACOS_RESULTS.md](DBG1_WF_MACOS_RESULTS.md) 7.3） | DBG2 以降の表示の改善の候補 |
| DBG1 の正式な完了 | 利用者の確認と修正のコミットは 2026-12-17 に済んだ。Windows の有効化も同日に行い、最終独立レビュー R1 で承認された（[記録](DBG1_WINDOWS_ENABLE_REVIEW_R1.md)）。`7887cc8` の CI の全ジョブの成功を確かめ、2026-12-17 に記録した（下の「DBG1 の正式な完了」） |

### DBG1 の Windows の有効化と申し送り（2026-12-17）

WA〜WF の実装、各段階の独立レビュー、両 OS の実機検証が済んだので、利用者の判断で、開発ブランチの `adapter::select` が Windows の C++ に GDB を選ぶようにしました（macOS の C++ は `lldb-dap` のまま、その他の OS と Python は未対応）。作業は macOS の上だけで行い、既存の GDB・所有者・ホスト・拡張機能をそのまま使います。安全性の契約と `REMOVES_AFTER_RESTART = false` は変えていません。記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19 章です。

| 事項 | 段階 |
| --- | --- |
| DBG1 の正式な完了 | 独立確認は済み（最終独立レビュー R1、[記録](DBG1_WINDOWS_ENABLE_REVIEW_R1.md)）。`7887cc8` の CI の全ジョブの成功を確かめ、2026-12-17 に記録した（下の「DBG1 の正式な完了」） |
| 変更していない製品のバイナリでの Windows 実機の確認（WF の実機検証は `select` だけを変えた検証用ビルド） | NOT RUN。次に Windows 実機を使えるとき、遅くとも DBG6（仕様 19.5） |
| Windows 向けのクロスチェック | この Mac には Windows のターゲットがなく NOT RUN。`7887cc8` の CI の Windows のジョブ（Check・Clippy・Test）で成功した |
| 受け入れた制限: Restart の連続操作の後に VS Code 自身がセッションを終えることがある、完全に固まった GDB の Restart の後にツールバーが残ることがある（Reload Window で戻る）、Step Into が libstdc++ に入る、GDB 18.1・GCC 16.2 は未検証、Windows の非 ASCII・長いパスなどの制限 | 追加の開発はしない（仕様 19.6） |
| WF のレビュー R1 の任意の改善 O-1〜O-3（Windows 実機が要る） | 後続の保守（DBG2 以降） |
| O-M1（世代の出力が単独の CR で終わるときの表示） | DBG2 以降の表示の改善の候補 |
| R3-1〜R3-4 | 上の「DBG1-M の完了と持ち越し」のまま（R3-1〜R3-3 は DBG2-1 で実装。R3-1 の実際の認証ダイアログでの検証は DBG3 の正式配布の前。R3-3 の T3-4 は次に Windows 実機を使えるとき。R3-4 は範囲外のまま） |
| C-8（再起動・休止状態）と `REMOVES_AFTER_RESTART`、GDB 18.1・GCC 16.2、MSYS2 の更新、管理者としての実行、`subst` | 別に承認を得る |
| macOS のゾンビを残す 6 件、Developer mode が無効な実機、両 OS の総合検証 | DBG6 |

### DBG1 の正式な完了（2026-12-17）

`7887cc8` の CI（[run 49965502920](https://github.com/toppoun/atc-rs/actions/runs/49965502920)）で Windows・macOS・メタデータの全ジョブが成功したことを確かめ、利用者の指示により、DBG1-M・DBG1-W（WA〜WF）・Windows の有効化の完了を正式に記録しました（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 20 章）。製品のコードとテストは変えていません。

上の「DBG1 の Windows の有効化と申し送り」と「DBG1-M の完了と持ち越し」の表は、完了の後もそのまま残します。変更していない製品のバイナリでの Windows 実機の確認は NOT RUN のままで、遅くとも DBG6 までに行います。既知の制限と `REMOVES_AFTER_RESTART = false` も変えていません。DBG2 は、利用者の指示があってから始めます。

### DBG2-1 の独立レビューと DBG2-2 への申し送り（2026-12-17）

DBG2-1（R3-1 の案 W、R3-2 の `live/` の記録、R3-3 の回帰テスト、`Claimed` の競合の修正。すべて macOS の製品のコード、`Claimed` の修正だけ両 OS の共通の部分）は、独立レビュー R1 で製品の必須の修正なしに承認され、3 つのコミットに分けて push しました（[DBG2_1_REVIEW_R1.md](DBG2_1_REVIEW_R1.md)、[DBG2_DESIGN.md](DBG2_DESIGN.md) 15・16 章）。CI の完了は待っていません。

| 事項 | 段階 |
| --- | --- |
| DBG2-2 の必須事項: 非ブロッキングの `start`、Snapshot・Event と `revision` の整合性、`Output` の通知の統合、準備中の取消と `Completed` の統一、`go` の公開に失敗した世代の `Started` を送らない、正当な Stop の認識の後に新しい `go` を公開しない、起動の途中の終了で待ちが長くなるとき UI が理由を知れる、`Claimed` の競合の決定的な回帰テストを小規模に加えられるかの再検討 | DBG2-2（[DBG2_DESIGN.md](DBG2_DESIGN.md) 5.7）。DBG2-2 で実装し、コミットした（同 17〜19 章） |
| エディタの Stop の直後に作成が終わった世代へ `go` を出し得る問題 | DBG2-2 の必須事項。この対応に限り `session.rs` の変更を認める。DBG2-2 で修正し、テストと模擬で確かめた（同 17.3）。**実際の VS Code での検証は DBG3 の正式配布の前に済ませる** |
| R3-1 の実際の認証ダイアログでの検証 | DBG3 の正式配布の前（Developer mode の変更は別途承認） |
| R3-3 の T3-4（Windows） | 次に Windows 実機を使えるとき |
| Windows 向けのコンパイル・テスト | 次の CI（この Mac では NOT RUN） |
| 独立レビュー R1 の任意の改善 I-1〜I-4 | I-1〜I-3 は DBG2-2 で対応した（[DBG2_DESIGN.md](DBG2_DESIGN.md) 17.5）。I-4 は対応しない |
| ゾンビを残す 6 件、OS の再起動を伴う検証、R3-4・O-1〜O-3（WF）・C-8、`REMOVES_AFTER_RESTART = false` | 今までどおり（DBG6、別途承認、範囲外） |

### DBG2-2 の実装（2026-12-17）

`f7aff68` の上で、Service の境界と DBG2-2 の必須事項を実装しました。同日の独立レビュー R1 で、製品の必須の修正が 1 件（K-1）見つかりました。K-1 と J-2 を直し、**限定の再レビュー R2 で DBG2-2 全体が承認され、コミット・push しました**（[DBG2_2_REVIEW_R2.md](DBG2_2_REVIEW_R2.md)。CI は待っていない）（[DBG2_DESIGN.md](DBG2_DESIGN.md) 17・18 章、[DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md)）。`start` は待たずにハンドルを返し、セッションのスレッドが準備から回収までを受け持ちます。`snapshot()`・`request()` と 5 種類の Event（`Preparing`・`Note`・`Launching`・`Output`・`Reclaiming`）を加え、準備の失敗と取消を `Completed(NotPrepared)` に統一しました。エディタの Stop を所有者が読んだ後は、新しい `go` を出しません。I-1〜I-3 も直しました。CLI の既存の表示と終了コードは変えていません（準備中の 3 回目の Ctrl+C の動作が変わっていた点は K-1 として直した）。

| 事項 | 状態 |
| --- | --- |
| macOS の全体の検証、`check.py` 24 件・`vscode.py` 8 件の代表、限定の変異テスト | 成功（同 17.7） |
| Windows 向けのコンパイル・テスト | NOT RUN（この Mac では行わない。次の CI） |
| 実際の VS Code での Stop の直後の `go`、R3-1 の実際の認証ダイアログ | DBG3 の正式配布の前 |
| 独立レビュー R1 | 必須の修正 K-1: 準備中は 3 回目以降の Ctrl+C でも、今までどおり準備の取消を待つ（`commands/debugger.rs` の割り込みの監視だけ）。任意の改善 J-1〜J-3 |
| K-1・J-2 の対応 | 済（[DBG2_DESIGN.md](DBG2_DESIGN.md) 18.1。単体テストと `check.py` の 3 件を加え、旧動作に戻すと失敗することを確かめた）。J-1 は対応しない。J-3 は後続の改善候補 |
| 限定の再レビュー R2 | K-1・J-2 は適切。新しい必須の修正なし。DBG2-2 全体を承認し、コミット・push した。新しい任意の改善 J-4（公開の後に数が 4 以上に飛ぶ場合の単体テスト）。端末の書き込みが止まって `Published` を受け取れない間は 3 回目ですぐに終わらない制限は受け入れた |
| DBG2-3（記録と独立レビュー）、DBG3 以降 | 未着手。利用者の指示を待つ（その後、DBG2-3 は済。下の「DBG2 の正式な完了」） |

### DBG2 の正式な完了（2026-12-17）

DBG2-2 のコミット `bfc0edc` の CI（[Run 50072409729](https://github.com/toppoun/atc-rs/actions/runs/50072409729)）を 1 回だけ確かめました。メタデータ・Windows x86_64・macOS Apple Silicon の全ジョブが成功していました。利用者の指示により、DBG2-1・DBG2-2・DBG2-3 と DBG2 全体の正式な完了を記録しました（[DBG2_DESIGN.md](DBG2_DESIGN.md) 20 章）。製品のコードとテストは変えていません。

| 事項 | 状態 |
| --- | --- |
| Windows 向けのコンパイル・clippy・通常のテスト | Windows の CI で成功（DBG2-1・DBG2-2 で「次の CI」としていたもの）。`#[ignore]` の GDB のテストは CI で実行されない |
| DBG2 の完了条件（実際のアダプタなしで状態遷移・失効・回収をテストでき、アダプタありの確認は環境依存として分かれている） | 満たしている（[DBG2_DESIGN.md](DBG2_DESIGN.md) 20.2） |
| 任意の改善 | I-4・J-1 は対応しない。J-3・J-4 は後続の改善の候補 |
| Windows 実機、T3-4、ゾンビを残す 6 件 | NOT RUN のまま |

### 今後の開発方針（2026-12-17 の変更）

利用者の判断で、インタラクティブデバッガの master への統合と、一般の利用者向けの正式な配布を延期しました。理由は、利用者自身が競技プログラミングで使いたい機能を完成させることを今は優先すること、開発者自身によるコードの理解と日常の利用での検証がまだ十分ではないこと、正式な配布の後に問題が起きるリスクを避けたいこと、デバッガを含めた大規模なアーキテクチャの改修を予定していることです（[DBG2_DESIGN.md](DBG2_DESIGN.md) 20.4）。

- master は、現行の安定版として維持する。
- `feat/interactive-debugger` で機能の開発を続ける。DBG3〜DBG6 も、このブランチの中で進める。
- 完成の後は、利用者自身が日常的に使い、問題を確かめる。
- 大規模なアーキテクチャの改修で、コードの理解・責務の分離・Backend と Frontend の分離を進める（下の「将来のアーキテクチャ改善の方針」と同じく、承認された安全性の契約は保つ）。
- 正式な統合と配布は、アーキテクチャの改修の後に改めて判断する。

**DBG3 の範囲**: VS Code との連携と、利用者自身の Windows・macOS で簡単に導入・更新できる状態にすることを目的にします。一般の利用者向けの配布、Marketplace への公開、自動のインストールなどの正式な配布の対応は延期します。具体的な導入の方法は、DBG3 の設計のときに決めます。

**安全性と検証は緩めない**: 正式な配布の延期は、安全性の契約や検証を緩める理由にしません。次は引き続き必須です。

| 事項 | 期限 |
| --- | --- |
| R3-1 の、実際の認証ダイアログでの検証 | DBG3 での個人利用の開始の前（Developer mode の変更は別途承認） |
| 実際の VS Code での、Stop の直後の `go` の検証 | DBG3 での個人利用の開始の前 |
| 両 OS での、プロセスの回収とファイルの保護 | 各フェーズ（今までどおり） |
| DBG6 の総合検証 | DBG6 |

この文書と過去の記録で「DBG3 の正式配布の前」とした R3-1 と Stop の直後の `go` の検証は、文面を書き換えず、「DBG3 での個人利用の開始の前」の必須事項として読みます。Developer mode の変更と OS の再起動には、別に承認が要ります。そのほかの NOT RUN、既知の制限、範囲外の事項（R3-4・O-1〜O-3・O-M1・C-8）も変えません。`REMOVES_AFTER_RESTART = false` も変えません。DBG3 は、利用者の指示があってから始めます。

### 将来のアーキテクチャ改善の方針（2026-12-13、WC-3B-2 の指示による）

デバッガの完成を優先し、共通化と汎用化は後に回します。

- WC-1〜WC-3B で作った Windows の低レイヤーの基盤（アクセス制御、ロック、プロセスの同定、Job Object、Job の中でのプロセスの作成、名前付きパイプ、権限の構成、台帳、ホスト）は、そのまま維持する。
- `runner.rs` など既存の実行基盤との共通化は、今の段階では行わない（`runner.rs` の Job への割り当ての改善 L-8 も、デバッガとは別の作業のまま）。
- デバッガの完成の後に、既存の実装（`runner.rs`、Watch、Stress、デバッガ）を理解し直しながら、共通のプロセス管理の基盤に整理する。
- 整理するときも、承認された安全性の契約（ファイルの保全、所有者の確認、回収の証明、期限）は保つ。そのうえで、機能ごとに必要な保証の範囲（例: 通常の実行に回収の証明まで求めるか）を整理し直す。

### 順序の理由

- macOS は lldb-dap の `stdio` の対応状況で起動仕様の形が変わり得るので、Service（DBG2）の型を固める前に確認する（DBG0-M で確認済み。Apple 版は `stdio` なしで、起動フックを使う）。
- Windows の lldb-dap の結果によって、両 OS のアダプタ（GDB DAP と lldb-dap の併存か、LLDB 系への統一か）と、起動仕様の変換層の数が変わるので、DBG1 の前に比較する（DBG0-W3 で実施済み。併存を推奨）。
- Service を先に作ると、DBG1 で見つかるアダプタの制約で作り直しになる可能性があるため、縦切りを先にする（暫定案と同じ）。

## 2. 環境の準備（無断では導入しない）

### macOS（Apple Silicon）

- Xcode または Command Line Tools: `xcrun -f lldb-dap` で場所、`lldb-dap --version`（または `--help`）で版を確認する [公式の取得方法]。DBG0-M では Command Line Tools 26.1 の lldb-dap（lldb-1703.0.234.3、LLVM 17 相当）だけで足りた。Xcode.app は不要だった。
- `stdio` は lldb-dap 22.0 から [公式]。Apple 版は `stdio` を無視するので、起動フック（`launchCommands`）を使う。LLVM の配布物の lldb-dap（`brew install llvm`、keg-only）、CodeLLDB は比較の候補（NOT RUN）。
- VS Code 拡張: 「LLDB DAP」・CodeLLDB は不要だった（atc-rs の拡張機能が lldb-dap を直接起動する）。
- デバッグの権限: Developer mode（`sudo DevToolsSecurity -enable`、利用者が実行）か、初回の認証が必要。無効のままだと起動が認証ダイアログで止まる。

### Windows

- 現在の環境（MSYS2 UCRT64 の g++ 16.1.0、GDB 17.2、VS Code、cpptools 1.35.6）で DBG1 を進められる。
- MSYS2 には GDB 18.1 と、`lldb-dap.exe` を含む LLDB 23.1.7 のパッケージがある [公式]。DBG0-W3 では、利用者の承認を得て LLDB 22.1.8 を導入し、23.1.7-1 は MSYS2 に登録せずに比較した。CodeLLDB の wiki は Windows の GNU（DWARF）を推奨している。
- libstdc++ プリンタの不具合（W2 の `map`・`set`、W3 の `unordered_map`）は、上流の GCC 16.2.0 のタグで修正済み [公式]。MSYS2 の現在の GCC は 16.2.0-7（実機の確認は NOT RUN）。

## 3. MVP 完了後の候補

- Vim・Neovim の正式対応（nvim-dap の `dap.run` に atc-rs の起動仕様を渡す薄い Lua プラグイン。GDB DAP・lldb-dap・codelldb のアダプタ定義は nvim-dap の wiki にある [公式]）。
- 独自可視化（[VISUALIZATION_EXTENSION.md](VISUALIZATION_EXTENSION.md)）。変数の値を atc の画面に出す部分は、Windows だけ実装済み。型の読み方は、macOS の LLDB でも使えるように、GDB に触れない部分に分けてある（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 21 章）。LLDB の部分と、libc++ の読み方はまだない。
- Python のデバッグ（debugpy）。

## 4. 未確認事項と次の判断に必要な情報

| 事項 | 必要な情報・作業 |
| --- | --- |
| macOS の実機結果 | DBG0-M で実施（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md)）。未検証事項は同 16 章 |
| Windows の lldb-dap | DBG0-W3 で実施（[WINDOWS_LLDB_COMPARISON.md](WINDOWS_LLDB_COMPARISON.md)）。残りは Python を戻した版の確認 |
| Windows の第一アダプタ | GDB DAP に確定（2026-12-12。LLDB の 1 回だけの確認は済み）。実装契約は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) |
| 拡張機能の配布 | Marketplace の発行者を用意するか、Release に VSIX を添付するか。2026-12-17 の方針変更で、一般の利用者向けの配布は延期した。DBG3 では、利用者自身の環境への導入・更新の方法を設計のときに決める |
| セッションの寿命 | Contest 切り替え・Refresh・Home・終了での扱い（[ARCHITECTURE_OPTIONS.md](ARCHITECTURE_OPTIONS.md) 6 章） |
| デバッグ用ビルドのフラグ | `-g -O0`、`-O2` の除去、`-DLOCAL`・`debug.hpp`、静的リンク |
| 設定項目 | GDB・lldb-dap の場所、出力の上限、エディタの指定。Config・Settings・Doctor・利用者向け文書の変更範囲 |
| INVARIANTS の追記 | デバッグの別枠、出力の世代、回収の保証範囲 |
| 名前付きパイプの安全性 | 既定のセキュリティ記述子、明示的な DACL の要否 |
| GDB の版の要件 | DAP は 14.1 で導入、16.1 で `launch` を書き直し、18.1 が最新（公開告知）。18.1 の `launch` は文字列の `args` の扱いが 17.2 と同じ（ソースで確認。実機は NOT RUN）。14〜16 は未確認 |
| 既存の単体テストの不安定さ（Watch・TUI など） | デバッガとは別の既知の問題。この PC で単体テスト全体を繰り返すと、`b574807` でも 19 回中 13 回、どれかが失敗する（[DBG1_WC1_REVIEW_R1.md](DBG1_WC1_REVIEW_R1.md) 5 章）。原因は未調査。対応の時期は未定 |
| 既存の runner の `TEMP` の問題 | デバッガとは別の不具合として扱うか（[WINDOWS_FOLLOWUP.md](WINDOWS_FOLLOWUP.md) 8.2） |
| 既存の runner のコンパイルの取消の競合 | デバッガとは別の既知の問題。取消のとき、作られた直後の子プロセスを取り逃すことがある（並列で 288 回中 2 回、単独で 150 回中 0 回）。DBG1-M で入ったものではない（[R3-4](DBG1_REVIEW_R3.md)）。対応の時期は未定 |
| lldb-dap の Restart と世代 | macOS は 3 案とも VS Code で成立し、案A（起動フック）を推奨（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 8 章）。`launchCommands` の再実行は、Windows の 22.1.8・23.1.7-1 でも確認した |
