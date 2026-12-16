# DBG1-WF: Windows 実機の総合検証の記録

開発者向け。2026-12-15 に、実際の VS Code・拡張機能・`atc.exe`・GDB・C++ のプログラムをつないで、Windows のデバッガを総合的に確かめた記録です（DBG1-WF。基準は `feat/interactive-debugger` の `88597768786ae3ba9f49dfe6b38bfefa76692d71`）。実装の変更と契約は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 18 章にあります。2026-12-16 の続きで、Restart の問題 F-3・F-4 に対応しました（6.5）。WF の Windows 側は、2026-12-16 の独立レビュー R1 で製品の必須の修正なしに承認されました（[DBG1_WF_WINDOWS_REVIEW_R1.md](DBG1_WF_WINDOWS_REVIEW_R1.md)）。macOS 実機の回帰は後続の作業で、DBG1 の完了はまだ記録しません。

根拠は **[実測]**（今回動かして確認）、**[コード]**（読解）、**[推定]** で区別します。

## 1. 結論

| 項目 | 結果 |
| --- | --- |
| 前回の CI の失敗 | 原因は runner の `core.autocrlf=true` による `gdb_launch.py` の CR LF の取り出し [実測]。`.gitattributes` で LF に固定し、テストは原因の分かる確認を加えた（期待値は弱めていない。2 章） |
| 実際の VS Code での基本機能 | 開始・受付・ソースでの停止・ブレークポイントの設定と解除・Continue・Step Over・Step Into・Step Out・ローカル変数と STL コンテナ・Sample の入力・stdout と stderr・終了コード 0 と 1・Restart・Stop・回収のすべてを確かめた（3 章） |
| Restart・通知・複数ウィンドウ | 停止中・実行中・複数回の Restart、Restart の隙間の Stop と atc の中断、古いアダプタの終わりと次のアダプタの順番、出力の分離、入力とバイナリを作り直さないこと、ウィンドウの選び方を確かめた（4 章）。Q-2 は観測されなかった（6 章） |
| 異常終了と回収 | 仕様 2 章の経路を実際の VS Code で通し、終了理由と回収を別々に判定することを確かめた。異常終了の後の `terminate`・`disconnect` は Stop にならない。所有者とホストの同時の強制終了は、契約どおり回収未確認として次のセッションを拒否する（5 章） |
| S-8・N-5・Restart の期限 | 測定したセッション（87 回）はすべて完全回収、回収未確認 0。世代の交代 83 回で拒否 0、5 s の期限の残りは最小 4914 ms。VS Code はホストに別々の 3 つのパイプを渡す（6 章） |
| 見つかった問題 | F-1（フックが `go` を読めない共有違反。Restart でも最初の世代でも起き、負荷がなくても数十回に 1 回）と F-2（Windows のプログラムの行末の `\r` の表示）を修正し、回帰テストを加えた。F-3（動いているプログラムの Restart で GDB が `terminate` に答えない）と F-4（Restart を 2 回続けて押すとセッションが失敗で終わる）は、どちらも安全側の失敗で、最初は製品を変えずに記録した（6.4）。2026-12-16 に、F-3 は原因を特定して所有者の小さな復旧で、F-4 は拡張機能の通知の規則で対応した。F-4 の後に VS Code 自身がデバッグセッションを終えることと、完全に答えない GDB の Restart の後に VS Code にツールバーが残ることは、VS Code の制限として残る（6.5） |
| R-2・E-1〜E-3 | R-2 は `gdb.exe` の同一性の記録と照合・拒否で実装。E-1〜E-3 は小さな修正で実装（仕様 18.4・18.5） |
| `tools/debugger-check` | Windows に対応した（7 章）。`common.py` は `place` に `session` を渡す |
| Windows の開始の有効化 | **まだ有効にしない**。判断の材料は 10 章 |

## 2. 前回の CI の失敗

CI [49481056102](https://github.com/toppoun/atc-rs/actions/runs/49481056102): メタデータと macOS は成功、Windows は Node.js の 44 件が成功し、Rust の `gdb_ends_after_the_hook_unless_the_hook_marked_its_installation`（`src/debugger/adapter/gdb.rs:609`）だけが失敗しました。ほかの 2782 件は成功です。

| 確かめたこと | 結果 |
| --- | --- |
| この PC の Git の設定 | `core.autocrlf=true`（`C:/Program Files/Git/etc/gitconfig`）。runner の Git for Windows も同じ既定 [推定: 既定の設定] |
| この PC の作業ツリー | `gdb_launch.py` は LF（ファイルを作った時点のまま。`git ls-files --eol` は `i/lf w/lf`） |
| `git -c core.autocrlf=true archive 8859776` で取り出した `gdb_launch.py` | 486 行すべて CR LF。テストが探す `\nMARK = "atc_launch_hook"\n` を含まず、`\r\n` の形は含む [実測] |
| 修正後に同じ方法で取り出したもの | LF（`--worktree-attributes`） |
| CR LF の本体での新しいテスト | `gdb_launch.py was checked out with CR LF; see .gitattributes` で失敗し、LF に戻すと成功（ファイルはバイト単位で元に戻したことをハッシュで確認） |

テストに固有の問題でした。GDB の Python は CR LF の本体も実行できるので、リリースの動作の問題ではありませんが、どの取り出しでも同じフックを埋め込むよう、改行の形を固定しました。R-1 の確認と期待値は変えていません。

## 3. 実際の VS Code での基本機能

環境: Windows 11 Home 10.0.26300、VS Code 1.150.0（利用者のインストール）、MSYS2 UCRT64 の GCC 16.1.0・GDB 17.2、Python 3.14、Node.js 24.12.0。MSYS2 は更新していません。

隔離: 各チェックは、新しい一時ディレクトリに Contest・atc の設定（`%APPDATA%`）・状態（`%LOCALAPPDATA%`）・VS Code のプロファイル（`--user-data-dir`・`--extensions-dir`）を作り、終わったら消しました。利用者の VS Code・設定・拡張機能・`%LOCALAPPDATA%\atc\debugger` には触れていません（`%LOCALAPPDATA%\atc\debugger` は検証の前も後もない）。スクリプトは何かを起動する前に自分の kill-on-close の Job に入り、Job の一員で、見たときと同じ開始時刻のプロセスだけを終わらせ・止め・調べました。検証の途中で利用者が自分の VS Code を起動しましたが、そのプロセスには触れていません。

`adapter::select` は GDB を選ばないので、`select` だけを変えた検証用ビルドをリポジトリの外で作って使いました（仕様 18.2）。拡張機能は、通常は開発用の経路（`--extensionDevelopmentPath`）で、Extension Host の異常終了のチェックだけは VSIX として一時プロファイルにインストールした通常のウィンドウで読み込みました。

| チェック（`vscode.py`） | 確かめたこと | 結果 |
| --- | --- | --- |
| `gdb_debug_in_the_window` | atc から開始し、Workspace を開いたウィンドウが受け付け、`A.cpp` の行のブレークポイントで停止（エディタの現在行、スタックのソースのパス）。ローカル変数 `n`、`vector`（3 要素）、入れ子の `vector`（4×3）、`map`（GDB の DAP は鍵と値を交互の子として見せる）、`set` を DAP と変数ビューの行で確認。Step Into・Step Out・Step Over。停止中にループのブレークポイントを外し、末尾に加えて Continue すると末尾で止まる。stdout・stderr は atc が世代の印付きで表示し、Debug Console に出ない。終了コード 0、ターミナルを開かない、`.vscode` を作らない、通知を出さない、完全回収 | 成功 |
| `gdb_samples_exit_codes_and_crashes` | Sample 2（CR LF の入力、末尾の改行なし）を最後まで読み、`sum=3 extra=0`、終了コード 1 を区別して表示。`abort()` は `signal` で停止し、Continue で `-1073740791`（0xC0000409）。NULL への書き込みは `signal` で停止し、Continue しても同じ場所で止まり、Stop で終了コードなしの終了 | 成功 |
| `gdb_restart_in_the_window` | 4 章 | 成功 |
| `gdb_stop_interrupt_and_the_programs_children` | 子と孫を作るプログラムで、ウィンドウの Stop（`ended in the editor`）と atc の Ctrl+Break（拡張機能が止める）。親が先に終わり子が残るもの、子が Job からの離脱（`CREATE_BREAKAWAY_FROM_JOB`）を求めるもの（Job が拒否し、Job の中で始まる）。どれも 3 つのプログラムを含めて完全回収 | 成功 |

Step Into は、`sum = add(sum, a[i]);` の行で、先に libstdc++ の `operator[]`（`stl_vector.h`）に入りました（GDB は標準ライブラリの関数を飛ばさない）。Step Out で戻って Step Into すると `add` に入ります。lldb-dap との違いで、安全性には関わりません（使い勝手の改善の候補。GDB の `skip` で避けられる [推定]）。ブレークポイントの一覧には、GDB の DAP が提供する例外のフィルタ（Ada・C++ の例外）が並びます。

`setBreakpoints` は `configurationDone` の前に `verified: false`（`reason: pending`）で返り、プログラムが読み込まれた後の `breakpoint` イベント（`changed`、`verified: true`、`A.cpp` の 26 行）で確認済みになりました。VS Code は一覧と停止を正しく扱い、支障はありません。フックの内部のブレークポイント（`main`、id `-1`）の `breakpoint` イベントも届きますが、VS Code の一覧には出ません [実測]。

## 4. Restart・通知・複数ウィンドウ

| チェック | 確かめたこと | 結果 |
| --- | --- | --- |
| `gdb_restart_in_the_window` | 停止中の Restart を 2 回（Step Over の後）。各世代が同じ入力（Contest の Sample を書き換えた後も `n=3`）と同じ `main.exe`（ファイル番号・更新時刻・大きさが同じ）でループの行に止まる。出力は `[1:out]`・`[2:out]`・`[3:out]` に分かれ、Restart で終わった世代の終了コードは表示しない。続けて、出力を止めずに書き続けるプログラムで、実行中の Restart を 2 回し、古い世代の出力が新しい世代の後に出ない | 成功 |
| `gdb_stop_in_the_gap_of_a_restart` | VS Code が古いアダプタのデバッグセッションを終えた直後（`onDidTerminateDebugSession`）の Stop: VS Code はそれを無視して次のアダプタを始め、run 2 が動いた（仕様 4.1 と同じ）。その後の Stop で正常に終わる。同じ隙間の atc の中断: 拡張機能は次のアダプタを起動せず（`stop.json`）、`the debug session was ended from atc`、run 2 は始まらず、完全回収 | 成功 |
| `gdb_only_a_window_that_shows_the_contest_takes_it` | 別のフォルダのウィンドウだけのとき、atc は 0.2 s で「この Contest を開いたウィンドウがない」と案内して終わる。Workspace のウィンドウと Contest そのもののウィンドウがあるとき、受け付けたのは 1 つ（今回は Workspace のウィンドウ）で、ほかのウィンドウにはデバッグセッションがない | 成功 |
| `gdb_a_folder_opened_through_a_junction` | ジャンクション経由で開いたウィンドウは、実体のパスを示して拒否し、何も残さない | 成功 |
| `gdb_refusals_reach_the_terminal` | VS Code が atc を見つけられない設定: ウィンドウは `atc.executablePath` を案内する警告を出し、atc は「拡張機能は入っているが、動いているウィンドウがない」と `atc.executablePath` を案内する（atc が既定のプロファイルで拡張機能を探すので、一時的なホームを使った）。未保存の変更の拒否、atc が求めていない設定の拒否 | 成功 |
| `gdb_a_source_that_is_saved_before_the_window_answers` | Extension Host を一時停止している間にソースを保存すると、受付の時点で `A.cpp was changed after it was built` で拒否し、プログラムは動かない | 成功 |
| `gdb_the_extension_host_is_killed`（通常のウィンドウ） | 1 回目の Extension Host を強制終了すると、VS Code が別のプロセスで起動し直し、拡張機能が登録し直して、同じウィンドウが次のセッションを受け付けた（4.2 も参照） | 成功 |

Restart の順番 [実測]（実際の VS Code、負荷なし、記録した 20 回余り）: VS Code は `terminate`（`restart: true`）を送り、約 15〜24 ms 後に `onError`（`Error: read error`）、38〜62 ms 後に古いアダプタのホストが終わり（`onExit`）、約 130〜150 ms 後に `onDidTerminateDebugSession`、約 300〜320 ms 後に次のアダプタを始めた（VS Code の `restartSession` の 300 ms の待ち）。**古いアダプタの終わりは、どの回も次のアダプタの開始より前でした。** 古いアダプタの `onError`・`onExit` は、拡張機能が `restartRequested` を送った後なので、次のアダプタの判定に影響しません（17.16 の回帰テストの状況が実際に起きる）。

通常の Stop でも、VS Code は `terminate`・`disconnect` の要求と応答の後に `onError`（`Error: read error`）、続いて `onExit`（0）を報告しました。予告（`disconnecting`）はそれより前に送られるので、終わり方は `ended in the editor` です。17.14 で「未観測」としていた「正常な動作の途中の `onError`」は、要求の後に限って起きると分かりました。

セッションが消えた場合の登録の解放: 所有者の強制終了の後、同じウィンドウの次のセッションが受け付けられること（5 章）、atc の中断・Extension Host の再起動の後も同じであることで確かめました。拡張機能の単体テスト（L-2）の範囲は変えていません。

### 4.1 Q-2

Q-2（取り下げられた世代の要求の期限を、古いアダプタが使い続ける）は、Restart を 2 回続けて押す測定（6 章）でも、記録の比較（検証用ビルドの記録で、保持している期限と現在の要求の期限が違う場合を書き出す）に一度も現れませんでした。安全側の動作で、修正は要りません。

### 4.2 Extension Host の異常終了

開発用のウィンドウ（`--extensionDevelopmentPath`）では、Extension Host を強制終了すると、90 s 待っても起動し直しませんでした（atc 側は `the editor was closed while the program was debugged`・完全回収で正しく終わった）。拡張機能を通常どおりインストールしたウィンドウでは、VS Code が起動し直し、同じウィンドウが次のセッションを受け付けました。利用者の通常の使い方はこちらです。

## 5. 異常終了と回収

| 経路（仕様 2 章） | チェック | atc の表示 | 終了コード | 回収 |
| --- | --- | --- | --- | --- |
| GDB の異常終了（0xC0000005 で強制終了） | `gdb_ends_that_nobody_asked_for` | `the debug adapter failed: it ended unexpectedly (exit code -1073741819)`。VS Code は `onError` の後に `disconnect` を送ったが、Stop にならない | 1 | 完全回収 |
| ホストの強制終了 | 同上 | `the debug adapter host disappeared`。`onExit` の後の `disconnect` は Stop にならない | 1 | 完全回収 |
| 所有者（atc）の強制終了 | `gdb_the_owner_is_killed` | （atc は表示できない）。ホストが GDB とプログラムを終わらせ、ウィンドウはセッションを終える。ファイルは残り、次の atc が消した | — | プロセスは残らない。次の atc が削除 |
| 所有者とホストの同時の強制終了 | `gdb_the_owner_and_the_host_are_killed_together` | 次の atc: `an earlier debug session is not confirmed to have ended, so its program may still run: adapter 1: its host left no result`、新しいセッションを始めない | 1 | プロセスは残らない（スクリプトの確認）が、atc は証明できないので回収未確認。**契約どおり**（仕様 3.4） |
| VS Code 本体の強制終了 | `gdb_vscode_is_killed` | `the editor was closed while the program was debugged` | 0 | 完全回収 |
| Extension Host の異常終了 | `gdb_the_extension_host_is_killed` | 同上 | 0 | 完全回収。4.2 |
| ウィンドウを閉じる | `gdb_the_window_is_closed` | `the debug session ended in the editor`（VS Code が先にデバッグセッションを終える） | 0 | 完全回収 |
| GDB の無応答（全スレッドを一時停止）で Stop | `gdb_stop_without_an_answer` | `ending the debugger without the editor` の後 `the debug session ended in the editor`（予告がある。仕様 2.5 の 3〜4）。押してから 11.0〜12.8 s（`disconnect` の期限 10 s）。ウィンドウもセッションを終える | 0 | 完全回収 |
| 統合ターミナルを閉じる | `gdb_the_terminal_of_atc_is_closed` | 閉じてから 0.92 s で atc が終わる。`ending the debugger without the editor`、`the debug session was ended from atc` | — | 完全回収（4 s の `CLOSE_LIMIT` の中） |
| atc を動かしている統合ターミナルのあるウィンドウを閉じる | `gdb_the_window_with_atc_in_its_terminal_is_closed` | `the debug session ended in the editor`（ウィンドウが閉じる前に VS Code がデバッグセッションを終えた） | — | 完全回収。次の atc は普通に始まった |
| 子プロセスを残すプログラム | `gdb_stop_interrupt_and_the_programs_children` | 3 章 | 0 | 子と孫も終わり、完全回収 |
| `abort()`・アクセス違反 | `gdb_samples_exit_codes_and_crashes` | 3 章 | 0 | 完全回収 |
| リダイレクトの失敗（別のプロセスが先に出力のパイプに接続） | `gdb_an_output_that_another_process_opened_first` | `the program could not be started: its output could not be connected`。プログラムは `main` に着かない（stdout は空） | 1 | 完全回収 |

どの経路でも、終了理由（表示の 1 行目）と回収の結果（2 行目）は別々に決まり、異常終了の後に VS Code が送る `terminate`・`disconnect` で正常な Stop にはなりませんでした。回収の判定は緩めていません。所有者とホストの同時の強制終了は、プロセスが残っていなくても回収未確認で、同じ起動の中では新しいセッションを始められません。`REMOVES_AFTER_RESTART = false` なので、OS の再起動の後も atc は消さず、利用者が消すまで残ります（C-8 の後の判断）。

所有者とホストが「ほぼ同時に消える」代表と考えていた、atc を統合ターミナルで動かしているウィンドウを閉じる操作では、VS Code が先にデバッグセッションを終えたので、同時の消失にはなりませんでした。統合ターミナルだけを閉じた場合も、atc がコンソールの終了の通知を受けて自分で終えました。

`ERROR_DIR_NOT_EMPTY`（145）は、今回の検証のどの削除でも観測しませんでした（削除の失敗の警告は一度も出ていない）。

## 6. S-8・N-5・負荷の下の Restart

測定は `vscode.py` の `gdb_measure_ends_and_restarts` で、実際の VS Code のウィンドウ 1 つに続けてセッションを始めました。「終わり」は、プログラムの終了（`exited with code` の表示）または Stop を押した時点から、atc の完了の表示（`every process of the session has ended …`）までです。所有者の証明・ホストの記録・世代の交代の期限の残りは、検証用ビルドの記録（`ATC_WF_TRACE`）から数えました。「負荷」は、論理プロセッサ 16 個に、何もしない Python のループを 16 個動かした状態です。大規模な繰り返しはしていません（各条件 2〜10 回）。

### 6.1 S-8（回収未確認の頻度と終わりまでの時間）

| 条件 | 回数 | 完全回収 | 回収未確認 | 終わりまで（最小・中央・最大） |
| --- | --- | --- | --- | --- |
| 通常（Sample の最後まで） | 5 | 5 | 0 | 57・57・61 ms |
| 子と孫を作り、親が先に終わる | 4 | 4 | 0 | 54・55・59 ms |
| 実行中の Stop（出力を書き続けるプログラム） | 5 | 5 | 0 | 190・231・255 ms |
| 通常、負荷あり | 4 | 4 | 0 | 149・172・195 ms |
| 子と孫、負荷あり | 4 | 4 | 0 | 127・172・201 ms |
| 実行中の Stop、負荷あり | 4 | 4 | 0 | 313・379・507 ms |

ほかに、Restart の測定（6.3・6.4）のセッションも、失敗で終わったものを含めてすべて完全回収でした（記録のあるセッションは合わせて 87 回）。**この章の測定と 3〜5 章のチェックを通して、回収未確認は、契約どおりの所有者とホストの同時の強制終了だけでした。** 終わった各アダプタについて、所有者が自分の台帳で Job の終了を証明し（証明できなかったものはない）、ホストの終了の記録（`result` の `left.reclaimed`）は、ホストが自分で終わった場合はすべてありました。ないのは、VS Code がホストを強制終了した場合（F-3 の後、ホストの強制終了）で、そのときも所有者の証明で完全回収になりました（仕様 2.3 のとおり、ホストの記録の有無は判定に使わない）。

負荷のない「子と孫」の 1 回は、F-1（フックの共有違反）で起動に失敗しました。直す前の検証用ビルドの結果で、上の表には含めていません。修正の後の測定では起きていません。

### 6.2 N-5（VS Code がホストに渡す標準入出力）

`sources/stdio_probe.cpp`（`atc.executablePath` に指定する代役。受け取ったハンドルを書いてから本物の atc を同じハンドルで起動する）で、実際の VS Code が `atc debugger adapter-host` に渡したものを記録しました [実測、2 回とも同じ]。

| ハンドル | 種類 | 名前 | 入出力 |
| --- | --- | --- | --- |
| 標準入力 | 名前付きパイプのクライアント側 | `\uv\<番号>-<VS Code のプロセス番号>` | 同期 |
| 標準出力 | 同上（別のパイプ） | `\uv\0-<番号>` | 同期 |
| 標準エラー | 同上（別のパイプ） | `\uv\1-<番号>` | 同期 |

3 つは別のオブジェクトで（`CompareObjectHandles`）、N-5 の「標準入力と標準出力が同じ同期のハンドル」にはなりません。ホストは GDB を起動した後、自分の標準入力・標準出力を NUL に置き換えて手放しています（標準エラーは残る）。GDB の DAP は、プロトコルを自分の別のハンドルで扱い、標準入力を NUL、標準出力と標準エラーを同じパイプにしています。

終わりの伝わり方（Stop、実測）: `terminate` の要求 → 2〜3 ms で応答 → `exited`・`terminated` → `disconnect` の要求と応答 → `onWillStopSession` → `onError`（`Error: read error`、GDB が出力を閉じた）→ `onExit`（0、約 100 ms）→ `onDidTerminateDebugSession`（約 200 ms）。ホストは自分の記録を書いてから終わり、VS Code の強制終了とは競合しませんでした。

### 6.3 Restart と 5 s の期限、Q-2

| 条件 | 回数 | 押してから次の世代の開始まで（最小・中央・最大） |
| --- | --- | --- |
| 出力を書き続けるプログラムの実行中の Restart（続けて 2 回ずつ） | 30 | 619・686・735 ms |
| 出力のないプログラムの実行中の Restart | 17 | 603・668・812 ms |
| 同、負荷あり | 2 | 989・1114 ms |

世代の交代（古いアダプタの Job の終了の証明）は 70 回あり、拒否は 0 回、5 s の期限の残りは最小 4914 ms（負荷あり）、負荷なしでは 4958〜4968 ms でした。**期限に対して十分な余裕があります。** Q-2 の条件（保持している期限と現在の要求の期限が違う）は一度も現れませんでした（6.4 の 2 回続けての Restart を含む）。

### 6.4 F-3・F-4（Restart の失敗。安全側）

| 番号 | 起きたこと | 頻度 | 結果 |
| --- | --- | --- | --- |
| F-3 | 動いているプログラムの Restart で、VS Code の `terminate`（`restart: true`）に GDB が答えない。応答は、atc の Restart の期限（20 s）が切れてセッションを終え、Job を終わらせた後に来た | 負荷なし: 動いているプログラムの約 66 回の Restart のうち 2 回（出力のあるもの・ないもの各 1 回）。負荷あり: 約 10 セッションのうち 4 回。止まっているプログラムの Restart（約 10 回）と Stop（約 40 回）では観測しなかった | `the restart of the program was not confirmed`、完全回収。VS Code には終わらないデバッグセッションが残り、Stop で消える |
| F-4 | Restart を続けて 2 回押すと、VS Code が 1 回目の次のアダプタを始めた約 55 ms 後に、2 回目の Restart がそのアダプタに `restart` のない `disconnect` を送り、さらに次のアダプタを始める。拡張機能はそれを Stop として伝える | 負荷がなくても、出力のあるプログラムで 10 回中 10 回、ないもので 10 回中 7 回 | `the program could not be started: the debug session ended before the program ran`、完全回収 |

VS Code の記録（F-4、`double.py` の 1 回）: `terminate`（restart）→ 古いアダプタの終わり（33 ms）→ 次のアダプタ（307 ms）→ その `disconnect`（restart: false、362 ms）→ もう 1 つ次のアダプタ（365 ms）。VS Code の `restartSession` は、`terminate` の後に 300 ms 待って `launchOrAttachToSession` し、その中の `initialize` が今のアダプタを `disconnect` で閉じます [コード: VS Code 1.150.0 の `workbench.desktop.main.js`]。2 回の Restart がそれぞれこれを行うためです。

どちらも安全性の契約（回収の証明、異常な終わりを Stop にしない、次の世代の前の古い世代の証明）は守られ、回収未確認や残ったプロセスはありません。F-3 の原因は特定していません。F-4 を直すには、同じデバッグセッションの次のアダプタが求められたことを、前のアダプタの Restart の予告とみなす規則が要り、通知の契約（仕様 4.5）を変えるので、WF の範囲では行いませんでした。

測定の途中で、F-3 の後に VS Code に残ったデバッグセッションのために、後の手順が VS Code に届かず失敗したことがあります（Restart・Stop のボタンが何もしない）。製品の問題ではなく、検証の手順の問題として、失敗の後に Stop を押してから次へ進むようにしました。

### 6.5 F-3・F-4 への対応（2026-12-16）

契約と原因の詳細は仕様 18.8・18.9 にあります。検証用ビルドは 18.2 と同じ方法で作り直しました（写しと作業ツリーの差分は `select` の 1 行、`ATC_WF_TRACE` の記録、`ATC_WF_DAPLOG` の GDB の DAP のログの 3 点だけ）。

**F-3 の原因** [実測・コード]: VS Code が `configurationDone` の直後に送る `threads` を、GDB 17.2 の DAP が、プログラムを動かす `run`（止まるか終わるまで戻らない）の後に回すことがあり、その間の要求（Stop・Restart の `terminate`）に答えません。atc なしの GDB で、`threads` を送ると 20 回中 2 回答えず、送らなければ 40 回すべて答えました。GDB の `kill` の `ContinueDebugEvent` の失敗（error 87）は毎回起きますが、原因ではありません。

**F-3 の対応** [契約]: 所有者は、Stop・Restart で予告されたアダプタが 2 s たっても終わらなければ、その世代のプログラムだけを、記録の番号と生成時刻と Job の一員であることを確かめて終わらせます。GDB は止まっていた要求に答えます。回収の証明・期限・終わり方の判定は変えていません。

**F-4 の対応** [契約]: 拡張機能は、Restart で始まった GDB のアダプタへの、`terminate` の前の `restart` のない `disconnect` を最大 1 s 保留し、同じデバッグセッションの次のアダプタが求められれば Restart、そうでなければ Stop として伝えます（仕様 4.5）。所有者と `session.rs` は変えていません。

| 頻度 | 対応の前 | 対応の後 |
| --- | --- | --- |
| F-3: 動いているプログラムの Restart が `the restart of the program was not confirmed` で終わる（実際の VS Code、S-8 の測定） | 負荷なし: 約 66 回の Restart のうち 2 回。負荷あり: 約 10 セッションのうち 4 回（6.4） | 負荷なし: 48 回の Restart で 0 回（GDB が答えなかった 1 回は 2.1 s で復旧）。負荷あり: 30 回で 0 回（2 回が 2.1〜2.2 s で復旧）。26 セッションすべて完全回収、回収未確認 0 |
| F-3: atc の経路の再現（実機テスト、負荷あり、20 回） | 8 回が 10 s 答えなかった（復旧を一時的に外した作業ツリー） | 0 回（7 回が約 2.1 s で復旧）。負荷なしでは 20 回すべてすぐに答えた |
| F-4: 2 回続けて押したとき、atc が拡張機能の Stop の通知でセッションを終える | 負荷なし: 出力のあるプログラムで 10 回中 10 回、出力のないプログラムで 10 回中 7 回（6.4） | 0 回。重なった `disconnect` は 26 回すべて Restart として伝わり、所有者は古い世代の Job の終わりを証明してから次のアダプタを許可した |
| F-4: その後、次の世代のプログラムが動いた | — | 負荷なし 16 回中 8 回、負荷あり 10 回中 10 回、実機の確認 4 回中 3 回 |
| F-4: VS Code 自身がデバッグセッションを終えた | — | 負荷なしで Stop より前に 16 回中 8 回。実機の確認では 4 回中 4 回（記録の 4.9〜5.6 s は、確認が次の世代か終わりを見た後に入れる 4 s の待ちと後始末を含む。VS Code が終えたのは、最初に押してから約 1.6 s 以内。独立レビュー R1 の 7.2）。すべて完全回収 |

VS Code がセッションを終えるのは、`restartSession` が重なりを想定しておらず、1 つ目の Restart の流れが閉じられたアダプタで失敗して、その後始末で今のアダプタも閉じるためです（仕様 18.9 の (a)・(b)）。`double2.py`（作業用のディレクトリ。S-8 と同じ操作を 4 回）の VS Code の記録で、(b) の形（閉じられたアダプタが先に `initialize` に答え、VS Code がそこへ `launch` を送ってすぐ失敗し、次のアダプタに `restart` のない `disconnect` を送る）を確かめました。拡張機能の API では止められません。

**GDB が完全に答えない場合**（実機の確認 `gdb_restart_without_an_answer`。GDB の全スレッドを止めて Restart を押す）: atc は 22.8〜22.9 s で `the restart of the program was not confirmed`（終了コード 1）として終え、完全回収です。VS Code は答えのない `terminate` を待ち続け、デバッグのツールバーが残ります。Stop ボタンでも `vscode.debug.stopDebugging()` でも消えませんでした（47.6 s まで確認）。対応の前の F-3 では、GDB が atc の終了の後に答えたので Stop で消えましたが、GDB がまったく答えない場合は消えません。F-3 の対応で GDB はプログラムの終わりの後に答えるので、これは GDB 自体が固まった場合に限られます。Stop の場合（`gdb_stop_without_an_answer`）は、従来どおり atc が `disconnect` の期限（10 s）で終え、ウィンドウもセッションを終えます。

**回帰の確認** [実測]: 次の実機の確認がすべて成功しました（Windows のチェック 22 件と測定。22 件のうち `gdb_the_terminal_of_atc_is_closed` は、検証の道具が名前を付けたばかりの答えのファイルを一度開けずに失敗し、道具を直して単独で再実行して成功。製品の経路ではない）。停止中・実行中の Restart（`gdb_restart_in_the_window`・測定）、出力のある・ないプログラム（`C`・`E`）、負荷の下の Restart（測定）、2 回・3 回続けての Restart（`gdb_restart_pressed_again_and_again`）、Restart の隙間の Stop と atc の中断（`gdb_stop_in_the_gap_of_a_restart`）、GDB の異常終了と無応答（`gdb_ends_that_nobody_asked_for`・`gdb_stop_without_an_answer`・`gdb_restart_without_an_answer`）、古い世代と新しい世代の出力の分離（`gdb_restart_in_the_window`）、古い Job の終わりの証明の後の次の世代（測定の記録。交代 89 回、拒否 0、5 s の期限の残りは最小 2349 ms）、最後の完全回収（全セッション）。期限の残りの最小は、F-3 の復旧（2 s）を待った交代で、期限の内です。通知の順番と状態の移り方は、拡張機能のテスト（4 件を追加）で決定的に確かめました。

## 7. `tools/debugger-check` の変更

| ファイル | 変更 |
| --- | --- |
| `common.py` | 問題 `E`（`spin.cpp`、出力のないプログラム）。Windows のプロセスの表（`winproc.py`）、開始時刻の比較で親の番号の使い回しを除く子孫の判定、Job の一員だけを終わらせること、`%LOCALAPPDATA%`・`%APPDATA%` の隔離、ASCII の Workspace の名前（`work space`）、`atc debugger state` による状態ディレクトリと登録、Ctrl+Break の送り方（別のプロセスグループ）、出力の届いた時刻。代役のエディタの `adapters.configuration` の `place` に `session` を渡し、ホストを `adapters.hostDirectory` の場所で起動する（`gdb` のパイプ名とホストの cwd に要る）。macOS の動作は変えていない |
| `winproc.py`（新規） | Toolhelp の表と `GetProcessTimes`・コマンドライン、自分の Job（kill-on-close）、番号と開始時刻と Job の一員であることを確かめてからの終了・一時停止・再開、標準ハンドルの調査 |
| `vscode.py` | Windows のチェック 23 件（`WINDOWS_CHECKS`。測定の 1 件を含む。2026-12-16 に `gdb_restart_pressed_again_and_again`・`gdb_restart_without_an_answer` を追加）、VS Code の場所、終わらせ方（`workbench.action.quit`）、通常のウィンドウ（VSIX のインストール）、ウィンドウごとのプロファイル、`--report`・`--rounds`・`--load`・`--scenarios`（`restarts_quiet` を追加）・`--daplog`（GDB の DAP のログ。それを書く検証用ビルドだけ）、失敗の後に VS Code に残ったデバッグセッションを Stop で終えてから次へ進むこと、負荷のプロセスを仮想環境のランチャーなしで起動すること、名前を付けたばかりの答えのファイルを開けないときに少し待って読み直すこと |
| `driver/extension.js` | デバッグアダプタとセッションの出来事の記録（`log`）、統合ターミナルの操作、Restart の隙間での操作、再起動した Extension Host で答えた手順をやり直さないこと、`vscode.debug.stopDebugging()`（`stopAll`） |
| `check.py` | Windows では `fcntl` がなくても読み込め、「macOS が要る」と表示して終わる（以前は読み込みで失敗した） |
| `sources/spawn_windows.cpp`・`crash.cpp`・`spin.cpp`・`stdio_probe.cpp`（新規） | Windows の子と孫を作るプログラム、`abort()` とアクセス違反、出力のない無限ループ、N-5 の調査用の atc の代役 |
| `README.md` | Windows の使い方 |

PID や親の PID だけで無関係なプロセスを終わらせることはありません。終わらせる前に、番号・開始時刻が見たときと同じで、スクリプトの Job の一員であることを確かめます。

## 8. テストと検証

すべて PowerShell から実行しました。`cargo test` と実機の `gdb_` テストは、kill-on-close の Job に先に入るスクリプトで、期限を付け、出力をファイルに書いて実行しました。

| 検証 | 結果 |
| --- | --- |
| `node --test`（`extensions/vscode`、Windows） | 46 件すべて成功、飛ばしたものなし（WE の 44 件に E-1・E-3 の 2 件を加え、E-2 は既存のテストに加えた） |
| 拡張機能の変異（写しで 4 件: E-1 の開き直し、E-3 の `dispose`、E-3 の再試行、E-2 の照合を外す） | それぞれ加えたテストだけが失敗（ほかの 1 件の失敗は、写しがリポジトリの外にあり Rust のソースを読めないため） |
| 関係する単体テスト（`commands::debugger`・`debugger::adapter`） | 成功（5 件・12 件）。CR LF の `gdb_launch.py` で `gdb_ends_after_the_hook…` が原因の分かる文言で失敗し、LF で成功 |
| 実機の `gdb_` テスト（GDB 17.2・GCC 16.1、ビルドした `atc.exe`、`ATC_TEST_GDB_ROUNDS=1`） | 20 件中 19 件が成功（175 s）。`gdb_a_run_stops_steps_shows_values_and_ends` が 1 回、テストの補助がセッションのディレクトリを開くとき（`SessionDir::open`）に共有違反（32）で失敗し、単独で 3 回続けて成功。製品の経路の失敗ではない。新しい `gdb_the_hook_reads_the_answer_while_its_move_still_holds_it` は成功し、フックの読み取りを以前の `open` に戻すと失敗（ファイルはハッシュで元に戻したことを確認） |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`） | 単体テストは成功 2784、失敗 1、無視 51。失敗は `cookie_symlink_is_rejected_without_exposing_or_opening_the_target`（以前から基準のコミットでも失敗が記録されている TUI のテスト。デバッガのコードを使わない）で、単独で 3 回続けて成功。結合テストはすべて成功 |
| `cargo fmt --all -- --check` | 成功（整形の後） |
| `cargo check --locked --all-features` | 成功（警告なし） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件は、すべて変更していないファイル（`commands/stress.rs`・`commands/watch_tui.rs`・`stress.rs`・`tui/view.rs`・`workspace.rs`）の既存のもの |
| `aarch64-apple-darwin` 向けの `cargo check`・`clippy`（`--all-targets --all-features`。C コンパイラの代わりを使う） | 成功。`check` の警告は macOS だけの既存の `settings_store.rs:223` だけ、`clippy` はそれと上の 12 件 |
| `git diff --check` | 成功 |
| 実際の VS Code での総合検証（`vscode.py` の Windows のチェック 20 件、最後の作業ツリーと同じ製品のコードの検証用ビルド） | 20 件すべて成功（1 件は画像のディレクトリを作り忘れた手順の誤りで、作ってから単独で再実行して成功） |
| 測定（`gdb_measure_ends_and_restarts`） | 6 章。F-3・F-4 の失敗は製品を変えずに記録した |

WC・WD・WE の変異テストと大規模な実測は、指示どおり再実行していません。

### 8.1 F-3・F-4 への対応の後（2026-12-16）

| 検証 | 結果 |
| --- | --- |
| `node --test`（`extensions/vscode`、Windows） | 50 件すべて成功（F-4 の 4 件を追加）。保留を外した写しで重なりと Stop のテストが失敗し、atc の終了の要求を無視した写しで Stop のテストが失敗 |
| 関係する単体テスト（`debugger::platform::windows::job`・`debugger::owner_windows`） | 23 件成功（`only_the_recorded_member_is_ended` を含む） |
| 実機の `gdb_` テスト（既定の 10 回） | 21 件中 20 件が成功（393 s）。新しい `gdb_a_terminate_soon_after_the_run_started_is_answered` は負荷なしで 10 回すべて答え、1 回は所有者の復旧（2.08 s）で答えた。失敗した `gdb_measure_how_often_the_end_of_a_session_is_proved` は、テスト自身が「Stop while running」の後に終わりの通知を 2 回書き（`stop_when_asked` が 1 回書く）、2 回目が、所有者がすでに消したセッションに書こうとした失敗（`notice` の `SessionDir::open` が error 2。WD でコミットされた重複。製品の経路ではない）。2 回目を書かないように直し、単独で成功（5 条件 × 10 回、すべて完全回収） |
| テストの補助の共有違反（8 章の `SessionDir::open` の 32） | 再現しなかった。テストの補助だけがセッションのディレクトリを見るたびにパスで開き直す（所有者は自分のハンドルを持ち続け、開き直さない）ので、テストに固有。補助は 32 のときだけ 2 s まで開き直す |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`） | 単体テストは成功 2783、失敗 3、無視 52。失敗は以前から基準のコミットでも失敗が記録されている TUI のテスト 3 件（`cookie_symlink_is_rejected_without_exposing_or_opening_the_target`・`global_home_production_loop_keeps_authentication_paste_out_of_path_input`・`workspace_home_production_loop_isolates_authentication_input_and_resize`。デバッガのコードを使わない）で、3 件とも単独で成功。結合テストはすべて成功 |
| `cargo fmt --all -- --check`・`cargo check --locked --all-features` | 成功（`check` は警告なし） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件は、すべて変更していないファイルの既存のもの |
| `aarch64-apple-darwin` 向けの `cargo check`・`clippy` | 成功。警告は既存の `settings_store.rs:223` と上の 12 件だけ |
| `git diff --check` | 成功 |
| 実際の VS Code（Windows のチェック 22 件と測定。6.5） | すべて成功（1 件は検証の道具の一時的な読み取りの失敗で、道具を直して単独で成功） |

WC・WD・WE の変異テストと大規模な実測は再実行していません。

## 9. macOS 実機に引き継ぐ事項

| 事項 | 理由 |
| --- | --- |
| `vscode.py` の macOS のチェック（`Editor` の変更: ウィンドウごとのプロファイルのディレクトリ、登録の見つけ方、`debugging` の `editor` 引数とパスの比較）と `check.py`（代役のエディタがホストの場所を `adapters.js` から取る。lldb-dap ではセッションのディレクトリで、以前と同じ） | macOS では実行していない |
| F-2 の出力の表示（共通のコード。行末の CR LF、世代の終わりでの表示） | macOS の lldb-dap でも同じ表示になることの確認 |
| E-1〜E-3 の拡張機能の変更（E-1・E-2 は Windows だけの経路。E-3 の `start` の途中の失敗の扱いと再試行は両 OS） | macOS の `node --test`（CI）と実機の確認 |
| WE の共通の変更（`NoticeReader`、拡張機能の通知・読み取り・L-2・異常終了の後の抑制） | 以前からの申し送り |
| F-4 の拡張機能の保留（`receiver.js` の `hold`・`explain`、`byRestart`） | lldb-dap は `replacedByRestart` でないので保留に入らず（テストで確認）、保留がなければ `describe`・`ended` の `explain` は何もしない。コードの上では macOS の経路は変わらないが、macOS の CI の `node --test` と、実機の Restart（`WithinAdapter`）と Stop の通知で確かめる |
| 以前から残る macOS のテスト固有の競合（`a_program_that_ends_with_its_host_shows_no_exit_code`） | 以前からの申し送り |

## 10. Windows の開始を有効化できる状態か

**まだ有効にしない（`adapter::select` と `REMOVES_AFTER_RESTART` は変えていない）。** 安全性の契約は実際の VS Code でも成り立ちましたが、次の判断が残ります。

| 材料 | 内容 |
| --- | --- |
| 満たしたもの | 基本機能・Restart・Stop・異常終了の全経路で、異常な終わりを Stop にせず、回収の証明を緩めずに、残るプロセスはなかった。回収未確認は契約どおりの同時の強制終了だけ。F-1・F-2 を直した |
| 有効にする前に決めること | F-3・F-4 は対応した（6.5）。残る VS Code の制限を受け入れるか: Restart を続けて押すと、次の世代は始まるが VS Code 自身がデバッグセッションを終える。GDB がまったく答えなくなった場合の Restart の後、VS Code にデバッグのツールバーが残る（atc は 20 s で終えて完全回収。独立レビュー R1 で、ウィンドウの再読み込み（Reload Window）でツールバーが消え、同じウィンドウで通常のセッション・Restart・Stop ができることを確かめた。VS Code 1.151.0）。どちらも安全側で、利用者は新しいセッションを始め直せる |
| 前提 | macOS 実機の回帰（9 章）。Windows 側の独立レビューは 2026-12-16 の R1 で承認（[DBG1_WF_WINDOWS_REVIEW_R1.md](DBG1_WF_WINDOWS_REVIEW_R1.md)） |
| 公開の後も残る制限 | 所有者とホストの同時の強制終了の後は、C-8 が済むまで、利用者がファイルを消すまで新しいセッションを始められない。GDB 18.1・GCC 16.2 は未確認。Step Into が libstdc++ に入る |

## 11. 承認が必要な検証と NOT RUN

| 項目 | 状態 | 公開の判断への影響 |
| --- | --- | --- |
| GDB 18.1・GCC 16.2（MSYS2 を今から入れる利用者の版） | NOT RUN（承認なし） | 17.2 以外の版は警告付きで使い、フックの確認は毎回働く。動作の差（停止・値の表示・終了コード）は確かめていない |
| 既存の MSYS2 の更新 | NOT RUN（承認なし） | R-2 の照合で、更新の後の Restart は拒否される（単体テストで確認。実際の更新では確かめていない） |
| OS の再起動・休止状態、C-8 | NOT RUN（承認なし） | `REMOVES_AFTER_RESTART = false` のまま。所有者とホストの同時消失の後は、利用者がファイルを消すまで新しいセッションを始められない |
| 管理者としての実行 | NOT RUN（承認なし） | 管理者どうしの構成は証明として受け入れない（従来どおり拒否の側） |
| `subst` のドライブなどの環境の変更 | NOT RUN（承認なし） | ジャンクションで同じ規則を確かめた |
| macOS 実機の回帰 | 後続（Windows 側の独立レビューは R1 で承認） | 有効化の前提 |
| CI（Windows・macOS） | レビューの後の push で実行（完了は待っていない） | 前回の失敗の修正の確認 |

## 12. 実際のデバッグ画面の確認方法

1. 検証用ビルドを作る（`select` だけを変えた写し。仕様 18.2）。製品のリポジトリの `atc.exe` は使えない（開始を拒否する）。
2. PowerShell から実行する（Git Bash は C++ の実行時ライブラリを取り違える）。

   ```powershell
   python -B tools\debugger-check\vscode.py --atc <検証用の atc.exe> --images <画像のディレクトリ> gdb_debug_in_the_window
   ```

3. VS Code のウィンドウが開き、`A.cpp` の 26 行で止まります。左の「実行とデバッグ」に、`n = 3`、`a`（`std::vector of length 3`）の `[0] = 10` などのローカル変数が並びます。`--images` のディレクトリの `gdb-stopped.png` に、その画面が保存されます。
4. 手で操作して見るには、同じ検証用ビルドを `atc.executablePath` にした一時プロファイルの VS Code（`code --user-data-dir <一時> --extensions-dir <一時> --extensionDevelopmentPath=<リポジトリ>\extensions\vscode <Contest>`、環境変数 `LOCALAPPDATA` と `APPDATA` も一時のディレクトリに向ける）で Contest を開き、ブレークポイントを置いて、同じ環境変数の PowerShell から `<検証用の atc.exe> debugger start A --sample 1` を実行します。利用者の普段のプロファイルと状態ディレクトリは使わないでください。

## 13. 後始末

- 検証で起動した VS Code・atc・GDB・プログラム・負荷のプロセスは残っていない（スクリプトの Job が終わらせ、後でプロセスの一覧でも確かめた）。利用者が途中で起動した自分の VS Code（`clangd` を含む）には触れていない。
- 各チェックの一時ディレクトリ（`%TEMP%\adc-*`）は残っていない（2026-12-16 の作業の後も確認）。途中で止めた測定の 1 つ（セッションのディレクトリが残ったもの）は、手で消した。
- 実際の `%LOCALAPPDATA%\atc\debugger` は、検証の前も後もない。
- フックの変異で失敗させた実機テストが残した `%TEMP%\atc hook LtmDnz` は消した。以前の作業の `atc hook *` 2 個（2026-12-15 14:41・14:42）と `atc-extension-*` 133 個は消していない。
- 全体のテストは、以前から `%TEMP%` に `.tmp*` のディレクトリを残す（今回の実行で約 100 個。以前の日付のものが数千個ある）。今回の変更によるものではなく、消していない。
- 検証用ビルドの写し・target・実行の記録は作業用のディレクトリ（リポジトリの外）にあり、リポジトリには入れていない。
