# DBG1-WF: macOS 実機の最終回帰検証の記録

開発者向け。2026-12-16 に、DBG1-W（Windows 対応）のために変えた共通の処理が、完成済みの macOS のデバッガを壊していないことを macOS 実機で確かめた記録です（DBG1-WF の macOS 側。基準は `feat/interactive-debugger` の `4508c57daae0a339b1400e40f91d164f10a81a7c`）。DBG1 の完了に向けた最後の実機の回帰検証です。Windows 側の検証とレビューは [DBG1_WF_WINDOWS_RESULTS.md](DBG1_WF_WINDOWS_RESULTS.md) と [DBG1_WF_WINDOWS_REVIEW_R1.md](DBG1_WF_WINDOWS_REVIEW_R1.md)、macOS の現在の動作は [DBG1_SPEC.md](DBG1_SPEC.md) が正本です。

検証の間に変えたのは、以前から残っていた macOS のテスト固有の競合の修正（`src/debugger/owner_tests.rs` だけ。8 章）と文書だけです。製品のコード・拡張機能・`tools/debugger-check` は変えていません。2026-12-17 に利用者がこの記録とテストの修正を確認し、macOS 実機の回帰検証を承認しました（15 章）。テストの修正は `39f9daa` としてコミットしました。DBG1 の正式な完了は記録していません（12 章）。

根拠は **[実測]**（今回動かして確認）、**[契約テスト]**（既存のテストが確かめている）、**[コード]**（読解）、**[推定]** で区別します。

## 1. 結論

**macOS の回帰は見つかりませんでした。** 製品の不具合はありません。以前から残っていたテスト固有の競合（`a_program_that_ends_with_its_host_shows_no_exit_code`）は、期待値を弱めずに直しました。

| 対象 | 結果 |
| --- | --- |
| Rust 全体 | 成功 2716、失敗 0、無視 18。fmt・check・clippy・build・`git diff --check` も成功（3 章） |
| 拡張機能（`node --test`） | 50 件のうち成功 44、失敗 0。飛ばした 6 件は、Windows だけ・GDB だけの理由つきの既存の構成（4 章） |
| `check.py` | ゾンビを残さない 43 件すべて成功。残す 5 件は **NOT RUN**（5 章） |
| `vscode.py` | ゾンビを残さない 13 件すべて成功。残す 1 件は **NOT RUN**（6 章） |
| 共通処理の重点確認（実 CLI・実 VS Code） | 一時的なスクリプトで 6 件、一時的な Node.js のテストで 2 件、すべて成功（7 章）。F-2 の表示で、世代の最後の CR が終了コードの表示の後に別の行になることを確かめた。設計どおりで、回帰ではない（7.3） |
| 既知のテスト競合 | 遅延を入れて CI と同じ失敗（`owner_tests.rs:119:14` の `NotFound`）を再現し、修正後は成功。逆の場合（セッションが残っているのに `NotFound`）は失敗することも確かめた（8 章） |
| 残ったプロセス・資源 | デバッガのものはなし。ゾンビは検証の前後で同じ 1 個（デバッガと無関係。11 章） |
| DBG1 の完了 | macOS 側の条件は満たし、2026-12-17 に macOS 実機の回帰検証は承認された。残るのは Windows の有効化に向けた最終判断だけ（12 章・15 章） |

## 2. 対象と環境

`git fetch` の後、ローカルの HEAD と `origin/feat/interactive-debugger` はどちらも `4508c57daae0a339b1400e40f91d164f10a81a7c` で、作業ツリーに変更はありませんでした。すでに一致していたので、fast-forward は不要でした。

CI（[run 49808722209](https://github.com/toppoun/atc-rs/actions/runs/49808722209)、`4508c57` の push）は、指示どおり 1 回だけ確かめました（2026-12-16 22:37 JST）。メタデータの確認は成功、Windows と macOS のジョブは実行中でした。完了は待っていません。その後、利用者が全ジョブ（Windows・macOS・メタデータ）の成功を確かめました（15 章）。

| 項目 | 内容 |
| --- | --- |
| OS・CPU | macOS 26.6.2（25G83）、Apple M2（arm64、8 コア） |
| Command Line Tools | 26.1.0.0.1.1761104275。既定の `g++`・`clang++` は Apple clang 17.0.0（clang-1700.4.4.1） |
| `lldb-dap` | `/Library/Developer/CommandLineTools/usr/bin/lldb-dap`（lldb-1703.0.234.3） |
| VS Code | 1.142.0（arm64、commit `6d62b1d`） |
| Node.js・Python | 22.17.0・3.13.5 |
| Rust・Cargo | 1.97.1 |
| Developer mode | 有効 |
| 拡張機能 | 0.0.2（このコミットの `extensions/vscode`。開発用のパスで読み込む） |

WB の検証（[DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md)）と同じ版です。ツール・OS・設定は更新していません。この Mac は 2026-12-14 08:43 に再起動されていて、WB の時点で残っていた以前の調査のゾンビ（62 個）はなくなっていました。

隔離の方法:

- すべてのチェックは、チェックごとに新しく作った Contest・状態・設定・VS Code のプロファイルで行った（`tools/debugger-check` の `Place`・`Editor`）。利用者の VS Code（2026-12-14 から動いている 1 つ）・設定・Workspace・atc の状態は使わず、触れていない。
- 一時ディレクトリは、WB と同じ形の短い隔離先（`mktemp -d /private/tmp/claude-501/s/t.XXXX`）にした。macOS の長い一時ディレクトリのパスで失敗する既知のテスト（TUI の `open_source_modal_renders_fixed_languages_current_missing_destination_and_actions`。[DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md) 10 章）を避け、検証が残したものを数えるため。
- 検証の前に、利用者のデバッガの状態ディレクトリ（`~/.local/state/atc/debugger`）はなく、デバッガのプロセスもなかった。

## 3. Rust

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告は以前からの `settings_store.rs:223`（`FileSnapshot` の未使用のフィールド）だけ |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件は `watch_tui.rs`・`stress.rs`・`commands/stress.rs`・`tui/view.rs`・`workspace.rs`・`settings_store.rs` だけで、どれも WB の検証（`b574807`）から変わっていないファイル。デバッガのファイルにはない |
| `cargo test --locked --all-features --no-fail-fast` | 成功 2716、失敗 0、無視 18（41 s）。数には、テストが子として起動する補助の実行（3 件）を含めていない |
| `cargo build --locked --all-features` | 成功 |
| `git diff --check` | 成功 |

全体のテストは、8 章の修正を入れた作業ツリーで実行しました。デバッガ関連は次のとおりで、すべて成功しました。

| 対象 | 件数 | 備考 |
| --- | --- | --- |
| `debugger::` の単体テスト | 177 | `session` 56、`owner` 38、`requests` 13、`store` 11、`bridge` 8、`platform::macos` 24 ほか |
| `commands::debugger` | 4 | F-2 の `a_line_may_end_with_cr_lf_and_what_a_run_left_stays_with_it` を含む |
| `paths` | 1 | `debugger_state_is_apart_from_everything_else`（macOS の状態の場所は以前と同じ） |
| `tests/debugger_cli.rs` | 5 | |

## 4. 拡張機能のテスト

`extensions/vscode` で `node --test` を実行し、50 件のうち 44 件が成功、失敗は 0 でした。飛ばした 6 件は、どれも理由を表示する既存の構成です。

| 飛ばしたテスト | 理由 |
| --- | --- |
| `another letter case is the same folder on Windows` | macOS では大文字と小文字でパスが変わる |
| `a window that cannot find atc says how to set it, and starts once it is set` | 拡張機能が開始に atc を要するのは Windows だけ |
| `a setting of atc that changes while the window opens the state is used then`（E-1） | 状態を atc に尋ねるのは Windows だけ |
| `a state directory that atc refuses keeps the window from registering` | atc が状態の場所を示すのは Windows だけ |
| `a Restart that overlaps another one is a Restart of the adapter that VS Code closes for it`（F-4） | Restart でアダプタが替わるのは GDB だけ |
| `a bare disconnect of an adapter that a Restart started is a Stop unless the next adapter comes`（F-4） | 同上 |

WF の Windows レビュー 8 章の申し送りのとおり、F-4 の `only a bare disconnect of an adapter that a Restart started waits to be explained`（最初のアダプタの部分）と `only GDB has an adapter that a Restart replaces`、E-3 の `a window whose start failed midway leaves nothing of it and tries again` は macOS でも実行され、成功しました。共通のテストは 1 件も飛ばしていません。

## 5. `check.py`（実 CLI・ホスト・フック・ガード・`lldb-dap`。エディタは代役）

`--list` で 48 件（WB と同じ。macOS の新しいチェックはない）を確かめ、ゾンビを残す 5 件を除いた 43 件を、名前を明示して実行しました（4 分 10 秒）。**43 件すべて成功し、ゾンビは 0 個でした。** 実行したチェックは [DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md) 4.2 の 43 件と同じです。

WF で変わった `common.py`（代役のエディタがホストの場所を `adapters.js` の `hostDirectory` から取る。lldb-dap ではセッションのディレクトリで、以前と同じ）と、`check.py` の `fcntl` の読み込みは、この実行で通りました [実測]。`Watcher` の Windows の分岐は macOS では使われず、macOS の強制終了は以前と同じ処理です [コード]。

除外した 5 件（NOT RUN）: `an_adapter_that_does_not_answer`、`stop_in_the_editor_without_an_answer`、`a_debug_server_that_does_not_answer`、`the_adapter_is_killed`、`the_debug_server_is_killed`

## 6. `vscode.py`（実 VS Code と拡張機能 0.0.2）

`vscode.py` の macOS のチェックは 14 件（WB と同じ）で、ゾンビを残す 1 件を除いた 13 件を、名前を明示して実行しました（1 分 40 秒）。**13 件すべて成功しました。**

成功した 13 件: `debug_in_the_window`、`a_folder_opened_through_a_link`、`restart_in_the_window`、`stop_in_the_window`、`interrupt_ends_the_session_in_the_window`、`atc_is_killed`、`the_extension_host_is_killed`、`the_window_is_closed`、`vscode_is_killed`、`an_adapter_that_the_window_cannot_start`、`failures_while_the_window_starts_the_program`、`a_source_that_is_saved_before_the_window_answers`、`refusals_reach_the_terminal`

WF で変わった `Editor`（ウィンドウごとのプロファイルのディレクトリ、登録の見つけ方、`debugging` の `editor` 引数、`same_file` によるパスの比較）は、この実行で通りました [実測]。

除外した 1 件（NOT RUN）: `stop_in_the_window_without_an_answer`

## 7. 共通処理の重点確認

既存のチェックでは足りない点は、`tools/debugger-check` の部品を使う一時的なスクリプトと、拡張機能のテストの部品を使う一時的な Node.js のテストで確かめました。どちらも作業ツリーの外に置き、リポジトリには入れていません。大規模な反復や変異テストは行っていません。

| 一時的な確認 | 方法 |
| --- | --- |
| F-2 の行末（2 件） | 実 CLI・ホスト・フック・`lldb-dap`、代役のエディタ。行末の形を変えて出力する C++ のプログラム |
| 通知（1 件） | 同上。代役のエディタが、通知でないもの・別のアダプタの通知・一時的に読めない Restart の通知を書く |
| Restart の後の Stop、実行中の連続 Restart（2 件） | 実 VS Code と拡張機能。`driver` の記録で VS Code の要求とアダプタの作成を数える |
| 複数ウィンドウ（1 件） | 実 VS Code の 3 つのウィンドウ。`vscode.py` の `gdb_only_a_window_that_shows_the_contest_takes_it` の本体（OS によらない処理）を macOS で呼んだ |
| `dispose` の後の再試行（Node.js、2 件） | 拡張機能のテストの部品で、E-3 の再試行を待つ間にウィンドウを閉じる。対照として閉じない場合 |

### 7.1 `NoticeReader`・Session・所有者

| 確認 | 結果 |
| --- | --- |
| 一時的に読めない通知を失わない | [契約テスト] `bridge` の `a_notice_that_cannot_be_read_for_a_moment_is_read_later`。[実測] 権限のない Restart の通知（`restartRequested`）は 1.51 s の間消されずに残り、読めるようにしてから 0.055 s 後に読まれた。番号は進まず、後の通知も失われなかった |
| 不正な通知を Stop・Restart にしない | [契約テスト] `notices_are_read_once_in_order_and_removed`、`what_is_no_file_is_passed_over_without_following_it`。[実測] この版の通知でない内容（`"event": "stopEverything"`）と、別のアダプタ（`start: 7`）の `disconnecting` は、読まれて消され、セッションはそのまま続いた（終了の依頼も Restart もない） |
| 通知の番号・世代の対応 | [実測] 上の Restart の通知より先に世代 2 が動き（Restart の送信から 1.25 s 後）、後から読まれた通知でも世代 2 は期限切れにならず、終了コードは `run 2 exited with code 0` として表示された（`run 1 exited` は出ない）。`restart_gives_the_same_input_to_the_same_binary`、`restart_in_the_window` でも世代の番号は 1 ずつ進んだ |
| lldb-dap の `WithinAdapter` | [実測] 実 VS Code で、停止中の Restart 2 回の間も、実行中の Restart 3 回の間も、`adapter-host`（`--start 1`）と `lldb-dap` はそれぞれ同じ 1 つのプロセスのまま。VS Code はアダプタを新しく作らなかった（`driver` の記録に新しい tracker がない）。VS Code の要求は `restart` が 2 回、その後に `disconnect`（`restart` なし） |
| 古い世代の出力が混ざらない | [実測] `check.py` の `restart_while_running` と、実 VS Code での実行中の連続 Restart で、新しい世代の最初の行の後に古い世代の行は現れなかった（世代 1→2→3→4）。99 文字に満たない行は、各世代の保持の上限（8 MiB）を超えて読み捨てた境目で、各世代に `more bytes of stdout were read but not kept` が表示された（既存の契約）。どの行もほかの世代の内容を含まない |
| 終了理由と回収結果を分ける | [実測] `reasons_of_the_host_and_the_editor_are_shown`、`the_adapter_host_is_killed`、`a_host_that_hangs_is_reported_as_unconfirmed`、`atc_is_killed`（`check.py`・`vscode.py`）、`the_extension_host_is_killed`。[契約テスト] `owner_tests.rs`（8 章のテストを含む） |

### 7.2 Restart・Stop・異常終了

| 確認 | 結果 |
| --- | --- |
| 停止中・実行中の Restart、同じアダプタ内での世代の交代 | [実測] `check.py` の Restart の 3 件、`vscode.py` の `restart_in_the_window`、7.1 の実 VS Code の確認 |
| 入力とバイナリの維持 | [実測] `restart_gives_the_same_input_to_the_same_binary`: Sample とソースをディスクで書き換えても、Restart の後の入力は同じで、バイナリの inode・更新時刻も同じ |
| VS Code からの Stop | [実測] `stop_in_the_window`。Restart を 2 回した後の Stop でも、押してから 0.22 s で atc が終わり、終わり方は `the debug session ended in the editor`、終了コードは表示しない。実行中の Restart の後の Stop は 0.45〜0.59 s |
| atc からの中断 | [実測] `interrupt_while_stopped`、`a_second_interrupt_does_not_wait`、`an_interrupt_during_a_restart`、`interrupt_ends_the_session_in_the_window`（同じウィンドウで次のセッションも動く） |
| 異常終了の後の通知の抑制 | [契約テスト] 拡張機能の `what VS Code asks after … is no Stop and no Restart`（3 通り）、`a late failure of the replaced adapter changes nothing for the next one`。[実測] `the_extension_host_is_killed`、`vscode_is_killed`、`the_window_is_closed`、`atc_is_killed` |
| F-4 の GDB 専用の保留に lldb-dap が入らない | [契約テスト] `only GDB has an adapter that a Restart replaces`（`isReplacedByRestart("lldb-dap")` は偽）、`only a bare disconnect …` の最初のアダプタの部分。[コード] 保留は `byRestart`（Restart で作られたアダプタ）かつ `isReplacedByRestart` のときだけで、lldb-dap にはどちらもない。[実測] Restart の後の Stop が 0.22 s で `ended in the editor` として終わった。保留に入れば `disconnecting` は最大 1 s（`DISMISSAL_LIMIT`）遅れる |

### 7.3 F-2: 出力の行末

[実測] 実 CLI・ホスト・フック・`lldb-dap` で、次のプログラムの出力を確かめました（`fflush` で区切り、CR と LF の間は 0.3 s 空けた）。

| 出力（バイト） | 表示 |
| --- | --- |
| `lf\n` | `[1:out] lf` |
| `crlf\r\n` | `[1:out] crlf` |
| `split\r` と、0.3 s 後の `\n` | `[1:out] split` |
| `lone\rcr\n` | `[1:out] lone\rcr`（行の途中の CR は `\r` と表示） |
| stderr の `err\r\n`、`e-split\r` と 0.3 s 後の `\n` | stderr に `[1:err] err`、`[1:err] e-split`。stdout には何も出ない |
| `bare\r`、0.3 s 後の `unfinished\r`、終了コード 3 で終了 | `[1:out] bare\runfinished`。`atc: run 1 exited with code 3` の 0.11 s 後に `[1:out] \r` |
| 世代 1 が `pending\r` を書いて停止、Restart、世代 2 が `pending\r` を書いて停止、続けて `\ndone 3\n` | `[1:out] pending\r`、`[2:out] pending`、`[2:out] done 3`。停止中の世代 1 の表示は `[1:out] pending` のままで、CR は Restart で世代 1 が終わったときに世代 1 の行に表示された。世代 2 の CR は次の LF と合わせて行の終わりになった |

LF・CR LF・別々の読み取りで届く CR と LF・単独の CR・stdout と stderr の分離・世代の終わりの残り・世代をまたがないことは、どれも [DBG1_SPEC.md](DBG1_SPEC.md) 12 章の契約どおりでした。

**観察（O-M1、回帰ではない）。** 世代の出力が単独の CR で終わると、その CR は世代の終わり（セッションの終わりか、Restart による世代の終わり）まで待ってから表示されます。所有者は終了コードを、出力を読み終える前に知らせることがあり（`Exited` は最後のイベントではない）、`run N exited with code X` の表示が開いていた行を閉じるので、CR は `[N:out] \r` として別の行に出ます [実測・コード]。WF の前は、同じ出力が `[1:out] bare\runfinished\r` と 1 行で表示されました [コード]。内容は失われず、世代とストリームの表示も正しく、ほかのストリームが割り込んだ場合の単体テストの期待値（`[1:out] \r` が別の行）とも同じです。`Exited` の時点で CR を表示すると、その後に届く LF との CR LF を誤って `\r` と表示するので、今の順番は F-2 の目的に沿っています。行末を持たない最後の行（`cout << ans;` など、CR を含まないもの）は、以前と同じく 1 行で表示されます。直すなら、世代の出力が終わった（FIFO の EOF）ことを知った時点で表示する方法があり、表示を整える後続の作業（DBG2 以降）の候補とします。

### 7.4 拡張機能の変更（WE・WF）

| 確認 | 結果 |
| --- | --- |
| `lstat`・`fstat` による読み取り | [契約テスト] `links, directories, and oversized or broken files are not read, and never become files`、`a file that cannot be read now is not taken for an invalid one`、`a published file is complete and never replaced`。[実測] すべての `vscode.py` のチェックが、実際の拡張機能で要求・通知を読み書きした |
| L-2 の後片付け | [契約テスト] `no adapter is started once atc asked to stop, also between two of them`、`an adapter that is refused leaves nothing of the session behind` |
| E-3: `Receiver.start` の失敗の後の再試行 | [契約テスト] `a window whose start failed midway leaves nothing of it and tries again`（macOS で実行） |
| `dispose` の後に古い Receiver が復活しない | [実測] 一時的な Node.js のテスト: E-3 の再試行を待つ間にウィンドウを閉じると、0.6 s（再試行の間隔の 6 倍）待っても Receiver はできず、再試行もせず、登録も残らず、要求を受け付けない。閉じなければ Receiver ができる（対照）。[コード] 状態を開いた後と、再試行の予約の前に `disposed` を確かめている |
| macOS の状態ディレクトリと権限 | [契約テスト] `the state directory follows XDG_STATE_HOME only when it is absolute`、`the state directory is private, and open ones and links are refused`。[実測] 各チェックの隔離した `XDG_STATE_HOME` で、拡張機能が状態ディレクトリを使った。macOS の拡張機能は `atc debugger state` を使わない |
| 複数ウィンドウへの受付 | [契約テスト] `only a window that shows the contest reacts, and only one of them`。[実測] 実 VS Code で、別のフォルダのウィンドウだけのときは、atc がビルドの前に `no VS Code window with the atc debugger extension shows this contest` で拒否した。Contest を表示するウィンドウが 2 つ（外側のフォルダと Contest 自体）あるときは、1 つだけ（外側）が受け付け、ほかの 2 つのウィンドウにはセッションがなく、完全回収 |

E-1・E-2 は Windows だけの経路で、macOS では確かめていません。

## 8. 既知のテスト競合への対応

対象は `debugger::owner::tests::a_program_that_ends_with_its_host_shows_no_exit_code` です（[DBG1_WC3B2_REVIEW_R1.md](DBG1_WC3B2_REVIEW_R1.md) 7 章）。テストがホストのロックを放した（`drop(host)`）後に、エディタの通知（`Exited`・`Disconnecting`）を書きます。所有者はホストの消失を見てセッションを終え、ディレクトリを消すので、その後の通知の公開は `NotFound` で失敗し得ました。製品の判定には影響しません。

| 確認 | 結果 |
| --- | --- |
| 再現 [実測] | 元のテストの `drop(host)` の後に 0.5 s の待ちを一時的に入れると、毎回 CI と同じ `owner_tests.rs:119:14` の `NotFound` で失敗した |
| 修正 | [DBG1_WC3B2_REVIEW_R1.md](DBG1_WC3B2_REVIEW_R1.md) 7 章の修正案のとおり。`Fixture::late_notice` を加え、このテストの 2 つの通知に使った。公開が `NotFound` で失敗したときは、`sessions/` にそのセッションがもうないことを確かめてから「書けなかった」を返す。セッションが残っているのに失敗した場合と、`NotFound` 以外のエラーは、今までどおりテストの失敗にする |
| `NotFound` を許す根拠 [コード] | 所有者はセッションを、まず `sessions/` から `partial/` へ 1 回の rename で移し、その後で中身を消す（`Store::discard_with`）。通知のディレクトリが消えて `NotFound` になる時点では、名前はもう `sessions/` にない |
| 期待値 | `completion.reason == EndReason::HostLost` と `completion.reclaim == Reclaim::Reclaimed` はそのまま。毎回 `assert_everything_is_removed()`（`sessions/`・`partial/`・`requests/` が空）を加えて強めた。10 回のうち少なくとも 1 回は終了コードの通知が書けたことを確かめ、DBG1 R2 の競合（ホストの消失と終了コードが一緒に届く）を試す意味を保った |
| 修正の確認 [実測] | 一時的に奇数回だけ 0.5 s 待たせると、待った 5 回は「書けなかった」（セッションの削除を確認）、ほかの 5 回は書けて、10 回とも `HostLost`・`Reclaimed`・全削除で成功 |
| 逆の場合 [実測] | 一時的なテストで、セッションが残ったまま `status/` だけを消して `late_notice` を呼ぶと、`a notice could not be written, but the session is still there` で失敗した |
| 時間の分布 [実測] | 一時的に数を表示すると、待ちを入れない実行では 5 回とも 10 回中 10 回、CPU を使い続けるプロセス 24 個（8 コア）の負荷の下でも 3 回とも 10 回中 10 回、終了コードの通知が書けた。「少なくとも 1 回」は十分に余裕がある |

一時的な待ち・数の表示・逆の場合のテストは取り除き、修正後の作業ツリーで全体のテストを実行しました（3 章）。製品の回収の処理は変えていません。

## 9. 見つかった問題と修正

| 番号 | 重要度 | 内容 | 扱い |
| --- | --- | --- | --- |
| — | Low（テストだけ） | 8 章のテスト固有の競合（以前からの申し送り） | 今回修正（`owner_tests.rs` だけ。`39f9daa`） |
| O-M1 | 情報（回帰ではない） | 世代の出力が単独の CR で終わると、その CR は終了コードの表示の後に別の行に出る（7.3） | 設計どおりとして記録。直すなら DBG2 以降の表示の改善の候補 |

製品の新しい不具合はありません。ほかに不安定なテストは発生しませんでした。

## 10. 実施していないもの（NOT RUN）と残る制限

| 項目 | 理由・予定 |
| --- | --- |
| ゾンビを残す 6 件（`check.py` の 5 件と `vscode.py` の `stop_in_the_window_without_an_answer`） | DBG6（ロードマップどおり）。この Mac は再起動されてゾンビがほぼない状態だが、指示どおり実行していない |
| Developer mode が無効な実機の検証 | DBG6 |
| 実 VS Code でアダプタが替わる Restart（`NewAdapter`） | macOS の lldb-dap では起きない。Windows の WF で確認済み |
| E-1・E-2 | Windows だけの経路 |
| WF の Windows レビューの任意の改善 O-1〜O-3 | Windows 実機が要る。13 章に後続の保守事項として残す |
| OS の再起動・設定の変更、ツールの更新 | 行っていない |
| CI の完了の確認 | 1 回だけ確かめ、実行中だった（2 章）。`4508c57` の CI は、後に利用者が全ジョブの成功を確かめた。この記録の修正のコミットの CI は、指示どおり待っていない（15 章） |

期限・方針を変えた事項はありません（13 章）。

## 11. プロセス・ゾンビ・セッションディレクトリ

| 対象 | 検証の前 | 検証の後 |
| --- | --- | --- |
| デバッグ対象、`lldb-dap`、`debugserver`、`adapter-host`、グループガード、`atc debugger` | 0 | 0 |
| ゾンビ | 1 個（PID 25228、2026-12-15 09:10:46 開始。親は Adobe Acrobat の補助プロセスで、デバッガと無関係） | 同じ 1 個（PID と開始時刻が一致）。`check.py` のゾンビの数も 0 |
| 利用者のデバッガの状態ディレクトリ（`~/.local/state/atc/debugger`） | なし | なし |
| 各チェックの一時ディレクトリ（Contest、状態、セッション、ビルドの成果物、プロファイル） | なし | なし（各チェックが消し、残したものはない） |
| 検証用の VS Code のウィンドウ | なし | なし。利用者の VS Code は動いたままで、触れていない |
| CPU の負荷用のプロセス（8 章） | — | 起動した側のハンドルで終わらせ、残っていないことを確かめた |

隔離した一時ディレクトリには、次のものが残りました。どれも今回の実行で作られ、どのプロセスも開いていないことを `lsof` で確かめてから、隔離先ごと消しました。

- `cargo test` の `.tmp*.moved` が 2 個。中身は Stress のテストの Contest（`.atc/contest.toml`・`.atc/stress`）で、WB の検証と同じ以前からの形。
- `vscode-git-*.sock` が 19 個（`vscode.py` の 13 件と、一時的な確認の 6 つのウィンドウ）。隔離した VS Code の内蔵の Git 拡張機能が、受け継いだ `TMPDIR` に作るソケットで、atc とは関係がない。利用者の既定の一時ディレクトリにある以前の `vscode-git-*.sock`（30 個）には触れていない。

## 12. DBG1 の完了の可否と残る条件

**macOS 側の条件は満たしました。** Windows 対応で変えた共通の処理（`commands/debugger.rs` の F-2、`owner.rs`・`platform.rs` などの分岐の整理、`paths.rs`、拡張機能の WE・WF の変更、`tools/debugger-check`）で、macOS の動作に回帰はありません。DBG1-W の macOS 実機の回帰（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 11 章の WF の 4）は、これで終わりです。

指示どおり、DBG1 の正式な完了は記録していません。完了を記録する前に、次が残ります。

| 条件 | 内容 |
| --- | --- |
| 利用者の確認 | 2026-12-17 に済み。macOS 実機の回帰検証は承認された（15 章） |
| コミットと CI | 修正と文書は 2026-12-17 にコミットし、push した。`4508c57` の CI（run 49808722209）は全ジョブ成功。このコミットの CI は、指示どおり完了を待っていない |
| **残る判断**: Windows の有効化についての判断 | `adapter::select` で Windows に GDB を選ぶかどうかと、残る VS Code の制限（Restart を続けて押すと VS Code 自身がセッションを終える。完全に固まった GDB の Restart の後のツールバーは Reload Window で戻る）を受け入れるか。DBG1 の完了を有効化と一緒にするかも利用者の判断 |
| 別に承認を得るもの | `REMOVES_AFTER_RESTART` と C-8（OS の再起動・休止状態の検証まで自動の復旧は無効）、GDB 18.1・GCC 16.2。DBG1 の完了の条件にするかも含めて、方針は変えていない |

`adapter::select` は Windows で GDB を選ばないまま、`REMOVES_AFTER_RESTART = false` のままです。

## 13. 後続への申し送り

| 事項 | 段階 |
| --- | --- |
| WF の Windows レビューの任意の改善 O-1（F-3 の所有者の側の決定的な回帰テスト）、O-2（`Receiver.dispose` で F-4 の保留のタイマーを消す）、O-3（`winproc.open_exact` の Job の一員の確認） | 最終確認または後続の保守。Windows 実機が要る |
| O-M1（7.3。世代の最後の CR の表示の順番） | DBG2 以降の表示の改善の候補 |
| R3-1（起動の途中の終了） | DBG3 の正式配布の前までに必須。DBG2 での対応を推奨（変更なし） |
| R3-2〜R3-4 | ロードマップどおり |
| ゾンビを残す 6 件、Developer mode が無効な実機の検証 | DBG6 |
| C-8 | Windows の再起動・休止状態からの復帰の検証まで、自動の復旧は無効 |
| GDB 18.1・GCC 16.2 | 別に承認を得る |
| 連続 Restart についての VS Code の制限、完全に固まった GDB の後の Reload Window による復旧 | Windows の有効化の前に、受け入れるかを決める |

## 14. 文書

- この記録を作りました。
- [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md): 冒頭、11 章の WF の行、18.7 の表に macOS 実機の回帰の結果を書き、18.11 を加えました。
- [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md): 冒頭、フェーズの表の DBG1-W の行、WC-3B-2 の申し送りのテスト競合の行、WF の申し送りの表を更新しました。
- [内部文書の索引](../README.md): この記録を加え、関係する行を更新しました。
- 現在の動作・契約は変わらないので、`DBG1_SPEC.md`・`INVARIANTS.md`・`ARCHITECTURE.md`・利用者向けの文書は変えていません。
- 2026-12-17 の確認の後、15 章を加え、上の各文書の「未コミット」「後続」の記述を承認の結果に合わせました。

## 15. 利用者の確認と承認（2026-12-17）

利用者がこの記録とテストの修正を確認し、**macOS 実機の回帰検証を承認しました。** 製品の必須の修正はありません。

| 確認 | 結果 |
| --- | --- |
| `4508c57` の CI（run 49808722209） | 利用者が、Windows・macOS・メタデータの全ジョブの成功を確かめた |
| 8 章のテストの修正 | `NotFound` を許すのはセッションが `sessions/` からもう外れたときだけ（`Store::discard_with` は rename で外してから中身を消す）。ほかの公開の失敗はテストの失敗のまま。`HostLost`・`Reclaimed` の期待値、終了コードの非表示（`Event::Exited` で失敗）、全削除の確認を保ち、製品の回収の処理は変えていない。`39f9daa` としてコミットした |
| 確認のときの回帰テスト（macOS） | `debugger::` の 181 件（`commands::debugger` の 4 件を含む）、`tests/debugger_cli.rs` の 5 件、`paths` の 1 件が成功。対象のテストを 5 回続けて実行し、すべて成功。`cargo fmt --check`・`cargo clippy --all-targets`（警告は 3 章と同じ、デバッガ以外の以前からのもの）・`git diff --check` も成功。全体のテストと実機の検証は再実行していない |
| 3〜7 章・11 章の件数 | Rust の全体（成功 2716、失敗 0、無視 18）、デバッガ関連 187 件（177＋4＋1＋5）、`node --test` の 44 件（飛ばした 6 件は Windows だけ・GDB だけ）、`check.py` の 43 件、`vscode.py` の 13 件、重点確認 8 件（スクリプト 6 件と Node.js 2 件）、新しいゾンビ 0 個、残ったデバッガのプロセス 0 個。共通処理の回帰はない |

**Windows の有効化に向けた最終判断だけが残っています**（12 章）。`adapter::select` は Windows で GDB を選ばないまま、`REMOVES_AFTER_RESTART = false` のままです。DBG1 の正式な完了は記録していません。13 章の申し送り（Windows の連続の Restart についての VS Code の制限、完全に固まった GDB の後の Reload Window による復旧、C-8、GDB 18.1・GCC 16.2、O-1〜O-3・O-M1、R3-1〜R3-4、DBG6 の事項）は、方針を変えずに残します。
