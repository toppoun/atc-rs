# DBG3-C: Windows の正式な実機検証の記録

開発者向け。2026-12-23 に、導入スクリプトで隔離して導入した変更なしの製品のバイナリ（`atc-dev.exe`）と、実際の VS Code・GDB で行った、DBG3-C の Windows の正式な実機検証の記録です。現行の仕様ではありません。検証の道具は [DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md)（レビュー [R3](DBG3_C_WINDOWS_TOOLS_REVIEW_R3.md) で承認）、計画は [DBG3_DESIGN.md](DBG3_DESIGN.md) 7.5 です。

**2026-12-23 の[独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md)で承認されました。** その確認で見つかった誤りは本文で訂正し、15 章に一覧があります。ほかの記述は、確認の前の当時のままです。普段の VS Code への導入と DBG3 の完了の記録ではありません。利用者の判断は [DBG3_DESIGN.md](DBG3_DESIGN.md) 18 章です。

**[実測]** は今回の実行で確かめた値、**[コード]** はソースからの判断、**[推定]** は確定していない説明です。

## 1. 結論

| 項目 | 結果 |
| --- | --- |
| W-A: `atc-dev.exe` の識別 | 検証の道具に問題があり、道具だけを直した。直す前は、`atc-dev.exe` の残ったプロセスを見落とすところだった（3 章） |
| W-B: 隔離した導入 | 導入・更新・削除・再導入・拒否・失敗からの復旧・特殊なパスのすべてが期待どおり（4 章） |
| W-C: Windows の既定のチェック | **23/23 成功**（5 章） |
| W-D: 正式な S-R | **合格**。基本の 21 回で、Stop first 12、go first 9、violation 0、判定不能 0、そのほかの失敗 0。追加の試行は不要で、していない（6 章） |
| F-C1 | 再現した。d = 0 の 3 回だけ約 10.4 秒。ほかの 18 回は 0.10〜0.16 秒。安全性・終了理由・回収の問題はない（7 章） |
| 回収 | すべてのセッションが完全回収。例外は、回収未確認をわざと作る 1 件だけで、契約どおり |
| 利用者の環境 | 前後の比較（58,613 項目）で変化なし。ただし、`argv.json` については隔離の証明にならない。普段の VS Code の共通の保存領域（`~/.vscode-shared`）は比較の対象になく、そこには書き込んでいた（訂正。8.1、15 章） |
| 製品の必須の修正 | 見つかっていない（9 章） |
| Windows での個人利用 | 独立した確認の後に、条件付きで開始できると提案する（12 章） |

## 2. 対象と環境

### 2.1 対象

| 項目 | 値 |
| --- | --- |
| コミット | `027f441f1022138e2913ffb591f9d48c61dd76ea`（`feat/interactive-debugger`。開始時に HEAD と origin が一致し、作業ツリーは変更なし） |
| CI | [run 51238060879](https://github.com/toppoun/atc-rs/actions/runs/51238060879)（`027f441` の push）は完了・成功。3 つのジョブ（Validate release metadata、macOS Apple Silicon、Windows x86_64）がすべて成功 |
| 検証の時点の差分 | `tools/debugger-check/vscode.py`（27 行の追加、8 行の削除）と `tools/debugger-check/observer_check.py`（テストの追加）だけ（3 章）。製品（`src/`・`Cargo.toml`・`Cargo.lock`）と拡張機能（`extensions/`）の差分はない |
| 検証した実行ファイル | `install.py` が作った release 版の `atc-dev.exe`。`atc 0.1.0-rc.15`、プロトコル 2、SHA-256 `82cf055c376584d264b076b812c4a5326b62cd5e91c8a04f300504cfddea1f9c`。計測用のコードはない |
| 拡張機能 | `toppoun.atc-debugger` 0.0.2、プロトコル 2、`install.py` が最後に導入した VSIX の SHA-256 `ebbde5336a08801b0cf308d38bbf1d38627e628e18800a56d37eab1acd976691`（訂正。15 章）。VSIX は作るたびに時刻が入り、同じソースでもハッシュが変わる。`vscode.py --installed` は、同じソースから自分で VSIX を作って各ウィンドウのプロファイルに入れる（そのハッシュは記録していない） |

`installed.json` の `dirty` は `true` です。検証の道具の 2 ファイルの未コミットの変更によるもので、`changes` にもこの 2 つだけが載っています。

### 2.2 環境 [実測]

ツールと OS は更新していません。管理者権限は使っていません。

| 項目 | 値 |
| --- | --- |
| OS | Windows 11 Home 10.0.26300（64 ビット）、AMD Ryzen 7 9800X3D（8 コア 16 スレッド）、ANSI コードページ 932 |
| Rust | rustc・cargo 1.97.1（`x86_64-pc-windows-msvc`） |
| Python | 3.14.4（検証の道具を動かすもの） |
| MSYS2 UCRT64 | GCC 16.1.0（16.1.0-5）、GDB 17.2（17.2-1）、`C:\msys64\ucrt64\bin` |
| VS Code | 1.151.1（x64、利用者ごとのインストール） |
| そのほか | Node.js 24.12.0、Git 2.52.0、PowerShell 7.6.11 |

### 2.3 隔離

導入先、`%LOCALAPPDATA%`、`%APPDATA%`、VS Code のプロファイル、`%TEMP%` は、作業ツリーの外の検証専用のディレクトリに向けました。変えたのは子プロセスの環境変数だけです。`vscode.py` は、今までどおり、チェックごとの一時的な場所と kill-on-close の Job を使います。

## 3. W-A: `atc-dev.exe` の識別

### 3.1 見つかった問題 [実測・コード]

製品と拡張機能は、実行ファイルの名前に依存しません。依存していたのは、`vscode.py` の Windows の 3 つの正規表現（`DEBUGGING`・`HOST`・`OWNER`）だけで、`atc.exe` だけを見ていました。本物のプロセスを両方の名前で起動して調べた結果は次のとおりです。

| 実行ファイル | 強制終了の対象として見つかる | 残ったプロセスとして見つかる |
| --- | --- | --- |
| `atc.exe`（変更の前） | 8/8 | 8/8 |
| `atc-dev.exe`（変更の前） | **0/8** | **0/8** |
| `atc.exe`・`atc-dev.exe`（変更の後） | 16/16 | 16/16 |

8 通りは、所有者とホスト、VS Code（引用符なし）と `cmd.exe`（引用符あり）の起動の形、空白のあるパスとないパスの組み合わせです。

対象が見つからなければチェックは失敗するので気付けます。**重大なのは残存の確認のほうで、`atc-dev.exe` の所有者やホストが残っていても、何も言わずに「残っていない」と判定するところでした。** このまま `--installed` で `atc-dev.exe` を検証すると、回収の結果を信頼できません。

### 3.2 修正（検証の道具だけ）

- `DEBUGGING` の `atc` の部分を `atc.exe` と `atc-dev.exe` の両方にした。前に英数字・`.`・`-`・`_` が付く名前（`my-atc.exe` など）と、後に `debugger` が続かないものには一致しない
- 強制終了と調査の対象（`HOST`・`OWNER`）は、名前ではなく、**`--atc` で指定した実行ファイルの絶対パス**で始まるコマンド行だけにした（`host_of`・`owner_of`）。以前より狭い
- `--atc` の名前が `atc.exe`・`atc-dev.exe` のどちらでもなければ、何も起動する前に拒否する。残存の確認で見えない名前のまま動かさないため

PID と開始時刻の照合、Job の所属の照合、検証専用のプロセスの子孫だけを見ることは変えていません。macOS の分岐も変えていません。

### 3.3 確認 [実測]

| 確認 | 結果 |
| --- | --- |
| `observer_check.py` | 62/62 成功（以前からの 57 件と、追加の 5 件 `AtcProcesses`）。追加のテストは、本物のプロセスに atc のコマンド行を持たせる。変更の前の `vscode.py` では 5 件すべてが失敗する |
| `keep_check.py`（Windows で macOS の経路のまま動かしたもの） | 17/17 成功 |
| 変異 | 作業ツリーの外の写しで 14 種類（変更の前に戻すもの、名前の片方だけ、一致を広げるもの、Job の照合をなくすもの、開始時刻の照合をなくすものなど）。すべて検出 |
| 本物の VS Code・GDB・導入した `atc-dev.exe`（強制終了の前） | チェックから起動、統合ターミナルから起動、代役（`stdio_probe`）を通した起動の 3 場面。所有者とホストの実行ファイルはどちらも導入した `atc-dev.exe`、所有者は起動した本人、ホストの親は VS Code か代役、GDB はホストの子で `C:\msys64\ucrt64\bin\gdb.exe` |
| 同じコマンド行の別のプロセス（同上） | Job の外に、対象とまったく同じコマンド行のプロセスを 4 つ置いた。一度も対象にならず、終了の関数に渡しても `False` を返して終わらせなかった。3 場面の後もすべて動いていた |

本物の強制終了のチェック（5 章）は、この確認が済んだ後に始めました。

## 4. W-B: 隔離した導入

`install.py` を直列に動かしました。値は成功した回のものです。3 組のうちどれも、1 回目は検証のスクリプトの期待が誤っていたために失敗し、スクリプトだけを直して 2 回目で成功しました（4.3）。`install.py` は変えていません。

### 4.1 導入・更新・削除 [実測]

| 確認 | 結果 |
| --- | --- |
| release ビルド | 成功（68 秒）。`atc-dev.exe` として置かれる |
| 既定の導入先 | 隔離した `%LOCALAPPDATA%` の `atc-dev` |
| VS Code の場所 | `PATH` の `code.cmd`、`--code` に `code.cmd`、`--code` に `Code.exe`、`%LOCALAPPDATA%\Programs` の 4 通りすべてで見つかる。どこにもなければ拒否し、何も変えない |
| VSIX の作成と導入 | 成功。プロトコルの一致も確かめる |
| `--status` | 導入の前は未導入、後は完了 |
| `installed.json` | コミット、変更の一覧、版、プロトコルが実際と一致。記録の SHA-256 は `atc-dev.exe` の実際のハッシュと一致 |
| 同じ版の更新 | 成功。新しいファイルに置き換わり、拡張機能は 1 つのまま |
| `--uninstall` と再導入 | 成功。導入先はなくなり、状態ディレクトリは残る（設計どおり）。再導入したものを 5・6 章で使った |
| 空白・日本語・`'` のあるパス | 導入・`--status`・削除に成功。表示された起動の行と復旧のコマンドは、PowerShell 7 と Windows PowerShell 5.1 の両方で、そのまま貼って動いた |
| ASCII 以外の文字を含む `%LOCALAPPDATA%` | atc が理由を示して拒否し、`install.py` は終了コード 1（文書化済みの制限） |

### 4.2 拒否と失敗 [実測]

どの拒否でも、導入済みのファイルは変わりませんでした。

| 場面 | 結果 |
| --- | --- |
| `atc-dev` の実行中の更新と `--uninstall` | プロセス番号を示して拒否。プロセスを終わらせない |
| セッションがあるとき（別の名前の atc が動かしているもの） | `sessions`・`requests` を示して拒否 |
| 残ったセッションのディレクトリ（手で作ったもの） | 拒否し、残したまま |
| 実行ファイルが使用中（別のプロセスが開いている、別の名前で起動した同じファイル） | 置き換えが WinError 5 で失敗し、以前の導入が完全なまま残る |
| 別の `install.py` の実行中 | 拒否。`--status` もそう言う |
| 導入先がジャンクション | 拒否 |
| 拡張機能の導入だけの失敗 | 「NOT COMPLETE」になり、もう一度動かすと完了する |

### 4.3 観察

- VS Code 1.151.1 は、拡張機能の削除の後も、しばらくファイルを拡張機能のディレクトリに残す（一覧 `extensions.json` からは消える）。`install.py` は一覧で判定するので正しい。atc の案内はディレクトリの名前を見るので、削除の直後に「入っているが動いていない」と案内することがあり得る [コード]。表示だけの問題
- 1 回目の失敗の原因は、この観察を知らずにディレクトリの消失を期待したこと、ハードリンクで「使用中」を作ったこと（Windows では、実行中のファイルでも別の名前のリンクは置き換えられる）、atc のエラーの文言の思い違いの 3 つ
- `install_check.py` は macOS 専用（`fcntl`）なので動かしていない

## 5. W-C: Windows の既定のチェック

### 5.1 実行

4 章で導入した `atc-dev.exe` と、`--installed` で VSIX を入れた VS Code で、`vscode.py` の Windows の既定のチェックの全件を 1 回で実行しました。

```powershell
python -B tools\debugger-check\vscode.py --installed --atc <atc-dev.exe> --report <JSON>
```

件数はコードの `WINDOWS_CHECKS` で確かめました（23 件）。指定したときだけ動く `gdb_stop_right_after_the_launch` は 6 章です。`--rounds`（3 回）と `--load`（負荷なしとあり）は既定のままです。外側の実行環境の時間制限にかからないようにバックグラウンドで動かし、期限はチェックの中のものだけにしました。

**結果: 23/23 成功、終了コード 0、441 秒。** 終わった後に、残ったプロセス・セッションのファイル・チェックの一時的な場所はありません。

### 5.2 結果 [実測]

| チェック | 主に確かめたこと | 結果 |
| --- | --- | --- |
| `gdb_debug_in_the_window` | 通常の開始、ブレークポイント、Step、変数（`vector`・`map`・`set`）、Sample の入力、stdout・stderr、終了コード 0 | 成功 |
| `gdb_samples_exit_codes_and_crashes` | 終了コード 1、`abort()`（-1073740791）、アクセス違反 | 成功 |
| `gdb_restart_in_the_window` | 停止中・実行中の Restart を 2 回ずつ。世代ごとの出力の分離、同じ入力と実行ファイル | 成功 |
| `gdb_restart_pressed_again_and_again` | 停止中・実行中に 2 回・3 回続けての Restart | 成功。5.4 の既知の制限どおり、4 回とも VS Code がセッションを終えた |
| `gdb_restart_without_an_answer` | 答えない GDB の Restart | 成功。22.9 秒で `the restart of the program was not confirmed`、完全回収。VS Code にツールバーが残る（既知の制限） |
| `gdb_stop_in_the_gap_of_a_restart` | Restart の隙間の Stop と atc の中断 | 成功。隙間の最初の Stop は無視されて次の世代が始まり、道具がもう一度 Stop を押して終わった（既知の動作。訂正。15 章）。atc の中断では次の世代を始めない |
| `gdb_stop_interrupt_and_the_programs_children` | Stop、Ctrl+Break、子と孫の回収、Job からの離脱の要求 | 成功 |
| `gdb_stop_without_an_answer` | 答えない GDB の Stop | 成功。11.0 秒で終わり、完全回収 |
| `gdb_ends_that_nobody_asked_for` | GDB の異常終了、ホストの強制終了 | 成功。`the debug adapter failed: … (exit code -1073741819)`、`the debug adapter host disappeared`。どちらも終了コード 1、完全回収 |
| `gdb_the_owner_is_killed` | 所有者の強制終了 | 成功。プロセスは残らず、次の atc がファイルを消した |
| `gdb_the_owner_and_the_host_are_killed_together` | 所有者とホストの同時の強制終了 | 成功。プロセスは残らない。次の atc は契約どおり回収未確認として拒否（5.5） |
| `gdb_the_extension_host_is_killed` | Extension Host の異常終了 | 成功。VS Code が起動し直し、同じウィンドウが次のセッションを受け付けた |
| `gdb_vscode_is_killed` | VS Code の強制終了 | 成功。`the editor was closed while the program was debugged`、完全回収 |
| `gdb_the_window_is_closed` | ウィンドウを閉じる | 成功。完全回収 |
| `gdb_the_terminal_of_atc_is_closed` | atc を動かす統合ターミナルを閉じる | 成功。0.41 秒で atc が終わり、完全回収 |
| `gdb_the_window_with_atc_in_its_terminal_is_closed` | そのターミナルのあるウィンドウを閉じる | 成功。完全回収。次の atc も普通に動いた |
| `gdb_refusals_reach_the_terminal` | atc が見つからない設定、未保存の変更、求めていない設定の拒否 | 成功 |
| `gdb_a_folder_opened_through_a_junction` | ジャンクション経由のウィンドウ | 成功。実体のパスを示して拒否 |
| `gdb_only_a_window_that_shows_the_contest_takes_it` | 複数のウィンドウ | 成功。Contest を開いたウィンドウだけが受け付け、なければ 0.2 秒で案内 |
| `gdb_a_source_that_is_saved_before_the_window_answers` | 受付の前に保存されたソース | 成功。拒否し、プログラムは動かない |
| `gdb_an_output_that_another_process_opened_first` | 出力のパイプに別のプロセスが先に接続 | 成功。プログラムは `main` に着かない |
| `gdb_handles_of_the_host` | VS Code がホストに渡す標準入出力（N-5 の確認） | 成功。DBG1-WF と同じで、別々の 3 つの同期のパイプ |
| `gdb_measure_ends_and_restarts` | 終わりと Restart の時間、負荷なしとあり | 成功（5.3） |

### 5.3 終わりと Restart の時間 [実測]

30 セッションすべて完全回収、回収未確認 0、失敗 0 です。負荷は、論理プロセッサの数（16）だけの計算のプロセスです。

| 条件 | 回数 | 負荷なし（最小・中央・最大） | 負荷あり（最小・中央・最大） |
| --- | --- | --- | --- |
| 通常の終わり | 3・3 | 43・43・43 ms | 43・61・62 ms |
| 子と孫を作るプログラムの終わり | 3・3 | 12・14・41 ms | 73・78・101 ms |
| 実行中の Stop | 3・3 | 85・110・142 ms | 196・2208・2266 ms |
| 実行中の Restart（出力あり）から次の世代まで | 6・6 | 596・626・681 ms | 1102・1292・3538 ms |
| 実行中の Restart（出力なし）から次の世代まで | 6・6 | 604・628・671 ms | 1022・1114・1202 ms |
| 連続の Restart の後の Stop | 6・6 | 測れない（下） | 146・197・2267 ms |

- **約 2.2 秒の Stop と、3 秒を超える Restart**（負荷ありだけ。Stop 3 回、Restart 2 回）は、GDB が `terminate` に答えず、所有者が 2 秒でプログラムを終わらせる F-3 の復旧（仕様 18.8）と時間が一致する。Restart の 2 回は、VS Code の記録でも古いアダプタの終わりが要求の約 2.1 秒後だった。Stop の 3 回の原因は、時間からの推定
- **「連続の Restart の後の Stop」は、負荷なしの 6 回すべてで、Stop を押す約 1 秒前にセッションが終わっていた。** 生の記録では -1015〜-1049 ms の負の値になる。VS Code 自身がデバッグセッションを終える既知の制限（5.4）で、回収は 6 回とも完全。Stop の時間としては使わない。道具はこれを区別せずに記録する（9 章の T-1）
- 所有者の証明と世代の交代の回数（`ATC_WF_TRACE` から数えるもの）は、製品のビルドに記録がないので 0 のまま。設計上の制限で、失敗ではない

### 5.4 既知の制限の再現

| 制限（2026-12-17 に受け入れ済み。[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19.6） | 今回 |
| --- | --- |
| Restart を続けて押すと、VS Code 自身がデバッグセッションを終えることがある（18.9） | `gdb_restart_pressed_again_and_again` で 4 回中 4 回、測定の負荷なしで 6 回中 6 回、負荷ありで 6 回中 0 回。すべて終了コード 0・`the debug session ended in the editor`・完全回収 |
| 完全に固まった GDB の Restart の後、VS Code にツールバーが残る（18.8） | 再現 |

`gdb_restart_pressed_again_and_again` では、次の世代のプログラムが動いたのは 4 回中 1 回でした（DBG1-WF では 4 回中 3 回）。残りの 3 回は、次の世代の準備の途中で VS Code が終えたものです。DBG1-WF の記録ではこの場合の終了コードは 1 でしたが、DBG2-2 の I-3 の対応（[DBG2_DESIGN.md](DBG2_DESIGN.md) 17.3）の後は 0 が正しい結果です [コード: `session.rs` の `outcome`]。

**間を置かずに 2 回以上 Restart を押すと、負荷がなければほぼ確実にセッションが終わる**、という使い勝手の問題は残っています。

### 5.5 所有者とホストの同時の強制終了

このチェックは、回収未確認をわざと作ります。次の atc は `an earlier debug session is not confirmed to have ended` と表示して新しいセッションを始めず、ファイルを残しました（契約どおり）。チェックは、残ったプロセスがないことを自分で確かめてから進み、終わりに自分の一時的な場所ごとファイルを消します。以前からの動作で、利用者の状態ディレクトリとは無関係です。

## 6. W-D: 正式な S-R

### 6.1 実行と判定

5 章の後に、同じ `atc-dev.exe` で単独で実行しました（合格条件は [DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) 11.7）。

```powershell
python -B tools\debugger-check\vscode.py --installed --atc <atc-dev.exe> --report <JSON> `
  --delays 0,10,25,50,100,200,400 --rounds 3 gdb_stop_right_after_the_launch
```

実行は 1 回だけで、やり直しはありません。道具は「1 of 1 checks passed」・終了コード 0（79 秒）でした。正式な判定は、道具の判定とは別に、生の JSON から 11.7 の条件を 1 つずつ確かめるスクリプトで行いました。このスクリプトは、作った記録 21 種類（合格、判定不能の追加、追加の上限、violation、回収未確認など）で先に確かめてあります。

| 条件 | 結果 |
| --- | --- |
| 基本 7 × 3 = 21 回 | 21 回すべてを記録 |
| violation 0 | 0 |
| そのほかの失敗 0（終了コード 0、`ended in the editor`、完全回収、警告なし、セッションの一致） | 0 |
| 回収未確認・残ったプロセス 0 | 0 |
| 各遅延で、判定できた正常な結果 3 件以上 | どの遅延も 3 件 |
| Stop first と go first が全体で各 1 件以上 | Stop first 12（d = 0〜50）、go first 9（d = 100〜400） |
| 判定不能と追加の試行 | 判定不能 0。追加は 0 回（認められる場合がない） |

**正式な S-R は合格です。**

### 6.2 すべての試行 [実測]

すべて基本の試行です。時刻は、VS Code が `launch` を送った時点からの ms です。`go` と `disconnecting` は、道具の観測の区間（見えない最後の時点〜見えた最初の時点）で、VS Code の時計の値と数 ms ずれることがあります。判定には、道具の観測どうしの順序だけを使います。

| d (ms) | 回 | 判定 | `go` の出現 | `disconnecting` の出現 → 消滅 | Stop | `launch` の応答 | `terminate` の要求・応答 | `disconnect` の要求 | `terminated` | Stop から終わりまで |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0 | 1 | Stop first | 55〜57 | 2〜5 → 23〜26 | 1 | 8 | 1・2 | 10059 | なし | 10383 ms |
| 0 | 2 | Stop first | 44〜47 | 0〜3 → 11〜14 | 0 | 12 | 2・3 | 10078 | なし | 10393 ms |
| 0 | 3 | Stop first | 55〜58 | 3〜6 → 26〜29 | 1 | 12 | 2・3 | 10072 | なし | 10390 ms |
| 10 | 1 | Stop first | 40〜42 | 9〜12 → 40〜42 | 9 | 11 | 10・56 | 59 | 57 | 162 ms |
| 10 | 2 | Stop first | 45〜48 | 21〜23 → 45〜48 | 11 | 11 | 21・58 | 64 | 62 | 154 ms |
| 10 | 3 | Stop first | 60〜63 | 21〜24 → 27〜29 | 10 | 10 | 23・54 | 60 | 59 | 157 ms |
| 25 | 1 | Stop first | 69〜72 | 38〜43 → 69〜72 | 38 | 10 | 39・58 | 64 | 61 | 128 ms |
| 25 | 2 | Stop first | 69〜72 | 36〜39 → 66〜69 | 37 | 12 | 38・78 | 81 | 79 | 148 ms |
| 25 | 3 | Stop first | 70〜73 | 38〜45 → 70〜73 | 40 | 11 | 41・59 | 64 | 63 | 135 ms |
| 50 | 1 | Stop first | 72〜75 | 57〜60 → 72〜75 | 57 | 10 | 58・60 | 63 | 61 | 111 ms |
| 50 | 2 | Stop first | 72〜75 | 57〜59 → 72〜75 | 57 | 12 | 58・62 | 66 | 66 | 111 ms |
| 50 | 3 | Stop first | 68〜70 | 52〜54 → 65〜68 | 52 | 9 | 52・60 | 66 | 63 | 114 ms |
| 100 | 1 | go first | 90〜92 | 105〜108 → 118〜121 | 105 | 10 | 105・107 | 109 | 108 | 108 ms |
| 100 | 2 | go first | 85〜88 | 101〜104 → 115〜118 | 101 | 10 | 102・103 | 105 | 104 | 106 ms |
| 100 | 3 | go first | 90〜93 | 107〜110 → 121〜124 | 107 | 10 | 107・108 | 114 | 110 | 108 ms |
| 200 | 1 | go first | 92〜95 | 215〜218 → 244〜249 | 214 | 10 | 216・218 | 219 | 219 | 101 ms |
| 200 | 2 | go first | 92〜95 | 215〜218 → 241〜248 | 213 | 9 | 215・217 | 218 | 218 | 108 ms |
| 200 | 3 | go first | 66〜69 | 207〜210 → 221〜224 | 206 | 10 | 206・208 | 211 | 209 | 118 ms |
| 400 | 1 | go first | 93〜96 | 402〜405 → 431〜434 | 401 | 10 | 403・405 | 406 | 406 | 107 ms |
| 400 | 2 | go first | 68〜71 | 406〜409 → 435〜442 | 406 | 11 | 406・408 | 409 | 409 | 107 ms |
| 400 | 3 | go first | 91〜94 | 414〜416 → 429〜432 | 414 | 11 | 415・417 | 418 | 418 | 105 ms |

21 回すべてに共通の結果:

| 項目 | 結果 |
| --- | --- |
| 終了理由・終了コード | `the debug session ended in the editor`・0 |
| 回収 | atc が「every process of the session has ended and its files were removed」と表示。道具の確認でも、残ったプロセスとファイルなし |
| プログラム | どの回も作成された |
| 根拠（Stop first、12 回） | `go` が `proceed: false`（`the debug session is being stopped in the editor`）。atc の出力に「run 1 started」とプログラムの出力がない。**プログラムは動いていない** |
| 根拠（go first、9 回） | `go`（`proceed: true`）が、`disconnecting` より明確に前に現れた。プログラムは動き、「run 1 was ended together with the session」と表示された |
| 観測 | 見回りの失敗 0、見回りの最長 8.9 ms。d = 200・400 の 6 回で、セッションの削除の途中に消えたディレクトリの一覧と読み取りの失敗が 1 件ずつ（道具が想定する消え方で、判定に影響しない） |

`go` が出るのは `launch` の約 66〜95 ms 後で、Stop first と go first はその前後できれいに分かれました。

### 6.3 アダプタホスト側の証明がない 8 回（独立結果確認で追記）

21 回のうち 8 回（d = 10 の 3 回、d = 25 の 1・3 回目、d = 50 の 3 回）では、アダプタホストの結果が `reclaimed: false`（`the job counted 2 processes, but the ledger heard of only 1`）でした [実測]。GDB が作ったプログラムが、ホストの見回りの間に生まれて終わったためです。

それでも完全回収です。ホストは見回りで見えたものしか数えられず、見落とせば「証明できない」と記録します。所有者は、Job の通知で全員を受け取る台帳を持ち、所有者が生きている間は、所有者の証明だけで回収を判断します。上の表の atc の表示は、許可したすべての Job に所有者の証明があるときだけ出ます [コード]。所有者の記録（`reclaimed.json`）はすぐに消えるので、この 8 回では直接は観測していません。詳細は[独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md) 6.2 です。

## 7. F-C1 の評価

製品の修正は延期のままです（[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) 11.8）。

| 場合 | 回数 | Stop から終わりまで | DAP の `terminated` |
| --- | --- | --- | --- |
| Stop が `launch` の応答の前（d = 0） | 3 | 10383・10390・10393 ms | なし |
| Stop が `launch` の応答の前（d = 10 の 1 回目） | 1 | 162 ms | あり |
| Stop が `launch` の応答の後（または同時） | 17 | 101〜157 ms | あり |

- **約 10 秒になる条件は、「Stop が `launch` の応答より前」だけでは足りない。** d = 10 の 1 回目は、Stop が応答の 2 ms 前でも 162 ms で終わった。違いは GDB が `terminate` に答えた時点で、d = 0 の 3 回だけは、`launch` に答える前（要求の約 1 ms 後）に答えていた。プログラムがまだないので止めるものがなく、後で作られたプログラムの終わりも伝わらない、という以前の説明（同 7.4）と合う [推定]
- d = 0 では、VS Code が `terminated` を待ち続け、atc が Stop の約 10.06 秒後に `disconnect` の期限で終わらせる。表示は `ending the debugger without the editor` の後に `the debug session ended in the editor`
- **安全性、終了理由、回収は、約 10 秒の 3 回でも正しい。** プログラムは動かず、終了コード 0、完全回収
- 利用者への影響: 開始の直後（`launch` から数 ms 以内）に Stop を押したときだけ、終わるまで約 10 秒待つ。人の操作では起きにくい [推定]
- F-C1 と別の新しい必須の問題は見つかっていない

## 8. 利用者の環境と、残ったもの

### 8.1 前後の比較 [実測]

検証の前（2 回。差はない）と後に、同じ読み取り専用のスクリプトで記録し、比べました。

| 対象 | 結果 |
| --- | --- |
| 環境変数（利用者・システム）と `PATH` | 変化なし |
| 安定版の atc（`PATH` にあるもの、導入先） | 変化なし |
| 普段の VS Code の設定・状態・拡張機能・本体 | 変化なし |
| atc の設定と状態、`%LOCALAPPDATA%\atc\debugger`、`%LOCALAPPDATA%\atc-dev` | 変化なし（後の 2 つは、前も後もない） |
| シェルと Git の設定 | 変化なし |

58,613 項目で、違いは 0 です。大きなディレクトリ（VS Code の状態・本体・拡張機能の中のファイル）は大きさと更新時刻、ほかは内容のハッシュで比べました。

**この結果は、普段の VS Code から完全に隔離できていることの証明ではありません**（訂正。15 章）。`~/.vscode/argv.json` の `enable-crash-reporter` は、検証の前から `false` でした。同じ値が書かれても、差は出ません。同じ日の安全対策の実機検証では、隔離した VS Code がこの値を `true` から `false` に変えました（[DBG3_C_PROCESS_SAFETY_DESIGN.md](DBG3_C_PROCESS_SAFETY_DESIGN.md) 6.9）。

**普段の VS Code の共通の保存領域（`~/.vscode-shared`）には、書き込んでいました**（訂正。15 章）。2026-12-24 に、普段の側のデータベースに、この検証で作った場所の名前が残っているのを見つけました [実測]。上の比較は `~/.vscode-shared` を対象に入れていなかったので、違いが 0 になっています。残った名前は、利用者の判断があるまでそのままにします。どちらも、その後の `vscode.py` では分かれています（[DBG3_DESIGN.md](DBG3_DESIGN.md) 18.1）。

### 8.2 プロセスとファイル [実測]

- 5 章と 6 章のそれぞれの後に、検証に関わるプロセス（atc、GDB、VS Code、プログラム）は残っていない。利用者のプロセスは終わらせていない
- `vscode.py` の一時的な場所は、すべて消えている
- 検証専用のディレクトリに、4 章の 1 回目の失敗で残った場所が 1 つある。atc が VS Code を待っている間に検証のスクリプトが終わらせたもので、プログラムは始まっていない。プロセスも残っていない
- 導入したもの、生の記録、上の場所は、独立した確認のために残してある

## 9. 見つかった問題と重要度

| 番号 | 範囲 | 内容 | 重要度 | 対応 |
| --- | --- | --- | --- | --- |
| W-A | 検証の道具 | `vscode.py` が `atc-dev.exe` を見分けず、残ったプロセスを見落とす | 必須（検証の信頼性） | 修正済み（3 章）。独立結果確認 R1 で承認。macOS に同じ問題が残る（同 7.1 の M-2） |
| F-C1 | 製品 | `launch` に答える前の GDB への Stop で、終わるまで約 10 秒 | 任意 | 延期のまま（7 章） |
| F-3・F-4 の残り | GDB・VS Code | 負荷があるときの約 2 秒の復旧。連続の Restart の後に VS Code がセッションを終える。固まった GDB の Restart の後にツールバーが残る | 既知の制限（受け入れ済み） | なし（5.3・5.4） |
| T-1 | 検証の道具 | `gdb_measure_ends_and_restarts` の「Stop after Restarts」は、Stop より前に終わったセッションを区別せず、負の時間を記録する。成否の判定（完全回収）には影響しない | 任意 | していない。直すなら、時間を記録せず「Stop より前に終わった」と書く |
| C-1 | 案内の表示 | 拡張機能を削除した直後は、VS Code がファイルを残すので、atc が「入っているが動いていない」と案内し得る [コード] | 任意 | していない（4.3） |

**製品の必須の修正は見つかっていません。**

## 10. 残る制限

- F-C1 と、9 章の既知の制限
- `ATC_WF_TRACE` の回数（所有者の証明、世代の交代）は、製品のビルドでは数えられない。回収は、atc の表示と道具の残存の確認で確かめた
- S-R の観測は外からのもので、観測の間隔より近い順序は判定できない（今回、判定不能はなかった）
- 測定は 1 台の PC で、各条件 3〜6 回。まれな事象の頻度は分からない
- パスの制限（ASCII 以外、259 文字、UNC、ジャンクション）、GDB 17.2 以外は未検証、`REMOVES_AFTER_RESTART = false`（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19.6）

## 11. NOT RUN

| 項目 | 理由 |
| --- | --- |
| 普段の VS Code への導入、普段使っているほかの拡張機能との組み合わせ | 対象外。結果の確認の後 |
| 本当の回収未確認での `install.py` の拒否 | 指示どおり作っていない。手で作ったセッションのディレクトリで代えた |
| `install_check.py` | macOS 専用 |
| T3-4 | 任意 |
| [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 19.5 の残り（実際の端末での ASCII 以外の Contest の拒否、実際の GDB の Rust のテスト `gdb_…`） | 今回の計画（DBG3_DESIGN.md 7.5）に含まれない。19.5 のうち `vscode.py` の実行は 5 章で済んだ |
| `cargo` の `check`・`clippy`・`test` | Rust を変えていない。対象のコミットの CI は成功 |
| 管理者としての実行、OS の再起動・休止状態、ツールの更新 | 対象外 |
| macOS の正式な検証、F-1・Y-1 | 対象外 |

## 12. Windows での個人利用についての提案

**独立した結果確認で問題がなければ、Windows での個人利用を開始できると提案します。** [DBG3_DESIGN.md](DBG3_DESIGN.md) 7.5 の必須の 3 項目（導入スクリプト、導入した製品のバイナリでの既定のチェック、S-R）はすべて満たしました。これは提案で、承認ではありません。

> **追記（2026-12-23）**: [独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md) は、条件付きで開始してよいと判断しました。条件は、その記録の 8 章が最新です。

開始する場合の条件:

1. 3 章の道具の変更を独立して確かめ、コミットしてから、変更のない作業ツリーで `install.py` を実行する（今回の `installed.json` は `dirty: true`）
2. 普段の VS Code への導入は、利用者が別に承認する。導入の後、`--status` と、簡単な 1 回のデバッグ（停止、Stop、残ったプロセスの有無）を確かめる
3. 次の使い方を知っておく: Restart は続けて押さない。開始の直後に Stop を押すと約 10 秒待つことがある。固まった GDB の後にツールバーが残ったら Reload Window。回収未確認と表示されたら、案内に従い、ファイルを自分で消す前に確かめる
4. F-1（macOS）は Windows の開始の条件に含めない。macOS での個人利用は別に判断する

## 13. 変更したファイルと確認

製品のコード、拡張機能、通信プロトコル、CI の設定は変えていません。すべて未コミットです。

| ファイル | 変更 |
| --- | --- |
| `tools/debugger-check/vscode.py` | 3.2 |
| `tools/debugger-check/observer_check.py` | `AtcProcesses`（5 件） |
| `tools/debugger-check/README.md` | Windows での導入と検証の状況、`--atc` の名前、`observer_check.py` の説明 |
| 文書 | この記録、[内部文書の索引](../README.md)、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md) の DBG3 の行、[DBG3_DESIGN.md](DBG3_DESIGN.md) 7.5 の追記 |

5・6 章の実行の間とその後に、`vscode.py` と `observer_check.py` は変えていません（この記録の時点。その後、[プロセスの安全対策](DBG3_C_PROCESS_SAFETY_DESIGN.md)で両方を変えた）。

| 確認 | 結果 |
| --- | --- |
| `observer_check.py`（5・6 章の後） | 62/62 成功 |
| `keep_check.py`（同。Windows で macOS の経路のまま） | 17/17 成功 |
| `cargo fmt --all -- --check`、`git diff --check`、文書の相対リンク | 成功 |
| `cargo check`・`clippy`・`test` | していない（11 章） |

## 14. 生の記録

生の JSON は、独立した確認のために、作業ツリーの外の検証専用のディレクトリに残してあります。アカウントの識別子とパスを含むので、リポジトリには入れません。上書きや書き込みの失敗はありません。

| 記録 | 章 | SHA-256 |
| --- | --- | --- |
| `wa-detect-before.json` | 3 | `8552549de27711b921646a944cd94b585e6fbcfea77c9af867e9d07bcba2af7e` |
| `wa-detect-after.json` | 3 | `8e8d069bd0ca708e32825d129ade0360f0066c3b443e73132b7e9cf73ece2fb8` |
| `wa-targets.json` | 3 | `c0c0306053efcc416495341e22e1e57ca9c012e6660e915ebdd1b45c00d38c64` |
| `wb-basic.json` | 4 | `6f532789f38879a85cadce7643cb90316a2c0301ed2c29bf370924ef2805d393` |
| `wb-refusals.json` | 4 | `dbe9ac125be27babf2cbb1d305345caaf1b4cf307a1dafb30f2b6f032ff72b17` |
| `wb-paths.json` | 4 | `b90b433f3ba037ddb78a9b9f6dd79c2534a83e5f1059019406376717d5bd06fd` |
| `wc-default.json` | 5 | `92b65c651b1a66b8e39daee72e4b77dafbb5657351909712f9f2045e0bcd88f6` |
| `sr-formal-base.json` | 6 | `f771c333fe23854f1506551037bfab161658b6081044c0a7c1175d9c851fffc1` |
| `sr-formal-verdict.json` | 6 | `a86842d2d4153501198629deccd189acea4638a91c34bb436eecc225bbbe2a66` |

`sr-formal-verdict.json` は、`sr-formal-base.json` から作った正式な判定です。

## 15. 独立結果確認による訂正（2026-12-23）

[独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md) で、次を直しました。どれも合否は変わりません。

| 箇所 | 以前の記述 | 訂正 |
| --- | --- | --- |
| 2.1 | VSIX の SHA-256 `d8cfaa8d0da426597b92694c3f3ffeea4080a8b486dd6f2366e7b08795083eab` を「最後に作ったもの」とした | 失敗した 1 回目の導入のものだった。最後に導入したものに替えた |
| 5.2 | 隙間の「Stop は次の世代の後に効き」 | 最初の Stop は無視され、もう一度押した Stop で終わった |
| 6.3 | なし | ホスト側の証明がない 8 回と、完全回収と言える理由を加えた |
| 8.1 | 普段の VS Code に変化なし、だけ | 隔離の証明にならないことと、`argv.json` の問題を加えた |

2026-12-24 に、A-1 の調査で見つかった次の誤りを加えました。合否は変わりません。

| 箇所 | 以前の記述 | 訂正 |
| --- | --- | --- |
| 1、8.1 | 普段の VS Code の状態に変化なし | 比較の対象に `~/.vscode-shared` がなく、そこには書き込んでいた |
