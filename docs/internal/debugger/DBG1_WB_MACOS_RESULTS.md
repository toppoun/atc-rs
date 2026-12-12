# DBG1-WB: macOS 実機の回帰検証の記録と完了承認

開発者向け。2026-12-12 に、DBG1-WB（共通の状態管理）で変えた共通部分が、完成済みの macOS のデバッガに回帰を起こしていないことを macOS 実機で確かめた記録です。検証の間は、製品コード・テスト・`tools/debugger-check` を変えていません。検証の後、2026-12-13 に、見つかったテストの後始末（W-1）を直し、完了の承認を記録しました（1.1、10 章）。現在の動作は [DBG1_SPEC.md](DBG1_SPEC.md)、WB の対応の経緯は [DBG1_WB_REVIEW_R2.md](DBG1_WB_REVIEW_R2.md) が正本です。

根拠は **[実測]**（今回動かして確認）、**[契約テスト]**（既存のテストが確かめている）、**[コード]**（読解）、**[推定]** で区別します。

## 1. 結論

**回帰は見つかりませんでした。** [DBG1_WB_REVIEW_R2.md](DBG1_WB_REVIEW_R2.md) 6 章で残していた検証は、すべて成功しました。製品コードの不具合はありません。この結果を受けて、**2026-12-13 に利用者が DBG1-WB の正式な完了を承認しました**（1.1）。

| 対象 | 結果 |
| --- | --- |
| Rust 全体 | 成功 2711、失敗 0、無視 18。CI の macOS と同じ件数 |
| 拡張機能（`node --test`） | 25 件すべて成功 |
| `check.py` | ゾンビを残さない 43 件すべて成功。残す 5 件は **NOT RUN** |
| `vscode.py` | ゾンビを残さない 13 件すべて成功。残す 1 件は **NOT RUN** |
| 重点検証（5〜8 章。実 VS Code・実 CLI） | 29 件すべて成功。うち 1 件は、検証スクリプトの誤りを直した後の結果（8 章） |
| 残ったプロセス・資源 | デバッガのものはなし。ゾンビは検証の前後で同じ 62 個 |

### 1.1 完了の記録

| 項目 | 内容 |
| --- | --- |
| 正式な完了 | 2026-12-13（利用者の承認） |
| **検証したコード** | `a1416b9aec17460b61f9d5914e712b8d2c39833c`。2〜9 章の実機検証と、両 OS の CI の対象 |
| 満たした条件 | 独立レビュー（[R1](DBG1_WB_REVIEW_R1.md)・[R2](DBG1_WB_REVIEW_R2.md)）、指摘の修正、両 OS の CI、macOS 実機の回帰検証 |
| 製品の新しい不具合 | なし |
| 新しく残ったゾンビ | なし（以前からの 62 個のまま） |
| 検証の後の変更 | W-1 の修正（`d20c6a5`。`owner_tests.rs` だけ）と、文書の更新。**製品コードは `a1416b9` から変わっていない** |
| W-1 の修正の後に確かめたもの | macOS 実機の Rust の検証（10 章）。拡張機能・`check.py`・`vscode.py`・重点検証は、対象のコードが変わらないのでやり直していない |
| 実施していないもの | 11 章 |
| WC・WE への申し送り | 12 章 |

## 2. 対象と環境

対象は `feat/interactive-debugger` の `a1416b9aec17460b61f9d5914e712b8d2c39833c` です。検証の前に `git fetch` を行い、ローカルの HEAD と `origin` が一致し、作業ツリーに変更がないことを確かめました。CI（[run 48969749332](https://github.com/toppoun/atc-rs/actions/runs/48969749332)）は、このコミットに対して両 OS とも成功しています。

| 項目 | 内容 |
| --- | --- |
| OS・CPU | macOS 26.6.2（25G83）、Apple M2（arm64、8 コア） |
| Rust・Cargo | 1.97.1 |
| Command Line Tools | 26.1.0.0.1.1761104275。既定の `g++` は Apple clang 17.0.0 |
| `lldb-dap` | `/Library/Developer/CommandLineTools/usr/bin/lldb-dap`（lldb-1703.0.234.3） |
| VS Code | 1.142.0（arm64） |
| Node.js・Python | 22.17.0・3.13.5 |
| Developer mode | 有効 |
| 拡張機能 | 0.0.2（このコミットの `extensions/vscode`） |

開発環境・OS の設定は変えていません。検証の前に、利用者のデバッガの状態ディレクトリ（`~/.local/state/atc/debugger`）はなく、版 1 のセッションも、デバッガのプロセスも残っていませんでした。以前の調査によるゾンビが 62 個ありました。

すべての検証は、検証ごとに新しく作った Contest・状態・設定・VS Code のプロファイルで行いました。利用者の VS Code・設定・拡張機能・atc の状態は使っていません。

## 3. Rust

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check`、`cargo check --locked --all-features`、`git diff --check` | 成功 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告は WB と関係のない既存のファイルだけで、デバッガのファイルにはない |
| `cargo test --locked --all-features --no-fail-fast` | 成功 2711、失敗 0、無視 18。無視は、手動の計測と、テストが子プロセスとして起動する補助 |

デバッガ関連は 171 件と `tests/debugger_cli.rs` の 5 件です。WB で確かめる必要があったものは次のとおりで、どれも成功しました。

| 対象 | 件数 | 備考 |
| --- | --- | --- |
| `owner_tests.rs` | 38 | WB で加えた `an_interrupted_creation_leaves_nothing_that_counts`、`a_session_is_locked_before_anyone_else_sees_it`、`of_starts_at_the_same_time_one_makes_a_session`、`a_request_waits_until_its_host_is_seen`、`replaced_adapters_get_the_runs_of_their_own_requests`、`a_late_request_of_a_replaced_adapter_does_not_stop_the_next_one`、`a_request_that_cannot_be_right_ends_the_session` を含む。1 件ずつの単独の実行でも、すべて成功 |
| `requests_tests.rs` | 13 | Windows だけの 1 件を除く全部 |
| `session.rs` | 54 | |
| `store.rs` | 11 | Unix だけの 4 件（`a_removal_that_fails_is_not_reported_as_done`、`a_removal_that_misses_an_entry_is_not_reported_as_done`、`writers_that_still_know_the_old_path_do_not_stop_a_removal`、`directories_and_files_are_private_and_open_ones_are_refused`）を含む |
| `tests/debugger_cli.rs` | 5 | |

## 4. 既存の検証の道具

### 4.1 拡張機能のテスト

`extensions/vscode` の 25 件すべてが成功しました（飛ばしたものはない）。WB で加え、これまで検証の本体が動いていなかった次の 3 件を含みます。CI は拡張機能のテストを実行しないので、確認したのは今回の実行だけです。

- `a restart that replaces the adapter keeps the session and tells adapters apart`
- `a restart whose next adapter does not come ends the session`
- `no adapter is started once atc asked to stop, also between two of them`

### 4.2 `check.py`（実 CLI・ホスト・フック・ガード・`lldb-dap`。エディタは代役）

成功した 43 件:

- 正常系と Restart: `primary_source`、`numbered_and_named_sources`、`linked_contest_directory`、`a_normal_test_can_run_meanwhile`、`restart_gives_the_same_input_to_the_same_binary`、`restart_while_running`、`restart_ends_the_descendants_of_the_old_run`
- 終了: `interrupt_while_stopped`、`stop_in_the_editor`、`a_program_that_ignores_signals_and_floods`、`a_blocked_terminal_does_not_block_the_program`、`an_adapter_that_stays_after_the_editor_disconnected`、`a_second_interrupt_does_not_wait`、`termination_of_atc_by_signal`、`one_half_of_the_guard_is_killed`、`the_adapter_host_is_killed`
- 以前のセッション: `no_session_starts_while_descendants_of_an_earlier_one_run`、`a_session_waits_until_the_former_owner_needs_its_files_no_more`、`files_that_disappear_prove_nothing`、`a_session_waits_for_the_end_of_the_one_before`、`atc_is_killed_while_it_builds`、`atc_is_killed`、`a_host_that_hangs_is_reported_as_unconfirmed`、`a_descendant_that_leaves_the_group_is_a_known_limit`、`a_second_session`
- 開始前の失敗: `wrong_targets`、`missing_tools`、`editors_that_cannot_take_a_session`（版 1 の拡張機能の拒否を含む）、`compile_errors`、`a_cancelled_build`、`a_busy_state_directory`、`a_build_without_debug_information`
- 起動中の失敗: `a_window_that_does_not_answer`、`a_window_that_claims_and_hangs`、`a_guard_that_does_not_start`、`an_adapter_that_ends_before_it_starts_anything`、`reasons_of_the_host_and_the_editor_are_shown`、`a_source_that_is_saved_after_the_build`、`a_forced_end_at_every_step_of_a_launch`、`a_stream_that_is_replaced_by_a_file`、`atc_hangs_while_the_program_starts`、`an_old_success_is_not_used`、`an_interrupt_during_a_restart`

除外した 5 件（NOT RUN）: `an_adapter_that_does_not_answer`、`stop_in_the_editor_without_an_answer`、`a_debug_server_that_does_not_answer`、`the_adapter_is_killed`、`the_debug_server_is_killed`

### 4.3 `vscode.py`（実 VS Code と拡張機能 0.0.2）

成功した 13 件: `debug_in_the_window`、`a_folder_opened_through_a_link`、`restart_in_the_window`、`stop_in_the_window`、`interrupt_ends_the_session_in_the_window`、`atc_is_killed`、`the_extension_host_is_killed`、`the_window_is_closed`、`vscode_is_killed`、`an_adapter_that_the_window_cannot_start`、`failures_while_the_window_starts_the_program`、`a_source_that_is_saved_before_the_window_answers`、`refusals_reach_the_terminal`

除外した 1 件（NOT RUN）: `stop_in_the_window_without_an_answer`

除外した 6 件は、1 件ごとにゾンビを 1 個残すものです。DBG6 で確かめる予定を変えていません（[DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md) 2.3）。

## 5. 書式の版 2 と連続 Restart（実 VS Code）

5〜8 章の検証は、`tools/debugger-check` の部品を使う一時的なスクリプトで行いました。スクリプトは作業ツリーの外に置き、リポジトリには入れていません。方法は各章に書きます。

拡張機能の動作の順番は、検証用の拡張機能から、同じ Extension Host に読み込まれた製品の `lib/receiver.js`・`lib/protocol.js` のメソッドを包み、呼び出しと時刻を記録して調べました。製品のファイルは変えていません。デバッグ対象は、出力のすべての行と終了コード（100 + PID を 50 で割った余り）に自分の PID を使うプログラムです。出力・終了コードがどの世代のものかを、表示された世代の PID と照合できます。

### 5.1 版 2 と `start` [実測]

| 確認 | 結果 |
| --- | --- |
| descriptor と tracker の順番 | `createDebugAdapterDescriptor` の後に `createDebugAdapterTracker`。間隔は 0.17 ms。`start` は descriptor で 0 から 1 になり、tracker の作成時は 1 |
| `adapter-host` の引数 | `--start 1`。実際のプロセスのコマンドラインでも確認 |
| 通知の `start` | 記録した通知はすべて 1（Restart、Stop、終了、負荷のある起動、7 章の不正な要求） |
| Stop の通知 | `disconnecting`（`start: 1`）を、所有者が 15〜24 ms 後に読んで消した（停止中と実行中の Stop）。理由は「the debug session ended in the editor」、終了コードは表示しない |
| 終了コードの表示 | 同じウィンドウで続けて 3 セッション。プログラムが返した値（147、133、117）と一致 |

### 5.2 連続 Restart [実測]

1 つのセッションで Restart を 12 回行いました。停止中（6 回。うち 3 回はステップの後）と、出力し続けている実行中（6 回）を交互に行っています。

| 確認 | 結果 |
| --- | --- |
| 実行世代 | 1 から 13 まで 1 ずつ進んだ。要求のファイルも 1〜13 で、どれも許可された |
| アダプタ | 1 つのまま。`adapter-host`・`lldb-dap` の PID は変わらず、`start` は 1 のまま。通知の `restarts` は 1〜12 |
| 入力とバイナリ | どの世代も同じファイル（inode・更新時刻・サイズ）。コンパイラの呼び出しは全体で 1 回 |
| 出力 | stdout・stderr のすべての行の PID が、表示された世代の PID と一致。古い世代の行は、新しい世代の行の後に現れない |
| 終了コード | 世代 13 だけに表示され、その PID から決まる値と一致 |
| `was refused` | 出ない |
| 古い世代の資源 | Restart のたびに、前のプログラムと、そのガード 2 つが終わった。動いているのは常に 1 世代分。FIFO の名前は残らない |
| 終了 | `exited`（`restarts: 12`）、`disconnecting`、`ended` の順。完全回収 |

Restart を 30 ms 間隔で 4 回続けて押した場合（前の Restart の完了を待たない）も、4 回分の世代が順に動き、拒否はありませんでした。

## 6. 起動直後の負荷と要求の保留

### 6.1 負荷のある状態での最初の起動 [実測]

CPU を使い続けるプロセスを 32 個（8 コア）起動した状態で確かめました（直後の load average は 1 分平均で 108）。負荷用のプロセスは、起動した側が持つハンドルでだけ終わらせ、残っていないことを確かめました。時刻は、各ファイルの更新時刻です。

| 条件 | 起動 | 登録 → 要求 | 要求 → 応答 | 受付 → 起動の許可 |
| --- | --- | --- | --- | --- |
| 負荷なし（代役のエディタ） | 5 回中 5 回成功 | 256〜375 ms | 1〜20 ms | 0.7〜0.9 s |
| 負荷あり（代役のエディタ） | 15 回中 15 回成功 | 2.2〜4.8 s | 7〜35 ms | 2.7〜5.2 s |
| 負荷あり（実 VS Code。1 回ごとに停止中・実行中の Restart を 1 回ずつ） | 5 回中 5 回成功 | 2.6〜3.6 s | 5〜22 ms | 3.0〜4.1 s |

- どの起動でも、ホストの登録・要求・応答・作成・許可の順番でした。要求は 1 つだけで、番号を 1 回だけ使いました。正当な要求の拒否はありません。
- 登録から要求までの時間は負荷で延びますが、3 s の期限には数えません。期限は、所有者が要求を読んだ時から数えるためです。負荷の下でも、最も遅い応答は約 35 ms 後でした。

### 6.2 観測の順番と期限 [実測]

自然な負荷では、所有者が登録より先に要求を見ることはありませんでした。そこで、atc を `SIGSTOP` で止める、登録のファイルを一時的に別の場所へ移す、という方法で作りました。

| 条件 | 結果 |
| --- | --- |
| 登録と要求の両方が書かれてから、所有者が初めて見る | 世代 1 が動く |
| 要求だけが見えて、登録が 2 s 後に見える | その間は応答しない。見えた後に世代 1 が動く |
| 登録が見えないまま | 3.0 s 後に `the debug adapter did not register in time` で拒否。プログラムは作られず、終了コード 1、完全回収 |

## 7. 不正な要求と読み取りエラー

プログラムが動いているセッションの、次の番号の `gen/<n>.request.json` に要求を置いて確かめました [実測]。プロセスの終了とディレクトリの移動は、カーネルの通知（kqueue）で順番を調べました。

### 7.1 違う nonce

実 VS Code（停止中・実行中）と、代役のエディタ（停止中・実行中・Restart の後）の 5 通りで、同じ結果でした（Restart の後は番号が 3 になる）。

| 確認 | 結果 |
| --- | --- |
| 表示 | `request 2 for a run of the program was refused: the request does not have the key of its debug adapter` |
| 応答 | `gen/2.ready.json` に拒否（要求のファイルの番号と、要求の nonce。代役のエディタで確認）。新しい世代は成立しない |
| 終わり方 | `ending the debug session` を表示し、エディタへの依頼で終わる。失敗として、atc の終了コードは 1。プログラムの終了コードは表示しない |
| 回収 | 完全回収。ディレクトリは、プログラム・`debugserver`・`lldb-dap` がすべて終わった後（15〜25 ms 後）に消えた |
| エディタが依頼に応じない場合 | 5.1 s 後に強制終了。理由と終了コードは同じで、完全回収 |
| その後 | 同じウィンドウで、次のセッションが正常に動く |

### 7.2 ほかの不一致・読み取りエラー

| 条件 | 結果 |
| --- | --- |
| ファイルの番号と違う世代、別のセッション、現在のものではないアダプタ | それぞれの理由を表示し、7.1 と同じ終わり方 |
| まだ順番でない番号（5）のファイル | 読まれない。セッションは続き、次の Restart は世代 2 として動く |
| 読めない状態（権限なし）が 2 s 続いてから戻る | 番号は進まない。戻った後に世代 2 が動き、次の Restart も世代 3 として動く |
| 読めない状態が続く | 3.0 s 後に `the files of the debug session cannot be used: Permission denied` を表示して失敗。終了コード 1 |
| 要求として読めない内容 | 理由（`the request cannot be read`）を表示して失敗。プロセスはすべて終わるが、**回収未確認**になり、次の開始も拒否する。仕様 9.3 に書かれた既知の制限で、WB の回帰ではない |

## 8. ビルドとセッションの公開

`check.py` の `atc_is_killed_while_it_builds`・`a_cancelled_build` と、3 章の `owner_tests.rs` に加えて、実 CLI で次を確かめました [実測]。「公開の直後」は、`sessions/` に名前が現れた瞬間に `SIGSTOP` を送る小さなプログラムで作り、止まった時点でロックが取られているかを調べて判定しました。

| 条件 | 結果 |
| --- | --- |
| 公開の直後（`owner.lock`・`files.lock` を取る前）で止まっている間に、別の開始 | 5 回。別の開始は `store.lock` を待つだけで、セッションに触れない。再開すると、先の開始は正常に続き、別の開始は「another debug session is running」で拒否される |
| 公開の直後に `SIGKILL` | 5 回。残ったセッションは完全な形だが、`atc debugger check` もホストも受け付けない。次の開始が、何も表示せずに片づけて始まる |
| `partial/` で作っている途中に `SIGKILL` | 12 回。`sessions/` には何も現れない。次の開始が `partial/` を片づける |
| 8 つの開始を同時に行う | 5 回（うち 3 回は `store.lock` で待たせて一斉に放した）。毎回 1 つだけが受け付けられ、7 つは拒否される。セッションは同時に 1 つを超えない |
| ビルド中に `SIGKILL`・`SIGTERM`・`SIGHUP` | `SIGKILL`: コンパイラが動いている間も、バイナリができた後も、`check` とホストは拒否する。次の開始で片づく。`SIGTERM`・`SIGHUP`: コンパイラも終わり、何も残らない |
| 開始から要求の公開までの、ばらばらな時点で `SIGKILL` | 50 回ずつ 3 組。残ったセッションはどれも完全な形で、受け付けられない。その後の通常のセッションは正常に動き、何も残らない |
| 版 1 のセッションが残っている | 版（`protocol 1; this atc uses 2`）と復旧の方法を表示して拒否し、消さない |

最後から 2 番目の検証は、最初の実行で失敗しました。原因は検証スクリプトです。`SIGKILL` した開始が残した要求のファイルを、次の開始の要求と取り違えていました。同じ条件を作って、取り違えたのが古い要求であること、`check` が `the atc process that made the request has ended`、ホストが `the owner of the session is gone` で拒否することを確かめました。製品の動作は正しく、スクリプトが新しい要求の公開を待つように直して、上の結果を得ました。

## 9. 残った資源

| 対象 | 検証の前 | 検証の後 |
| --- | --- | --- |
| デバッグ対象、`lldb-dap`、`debugserver`、`adapter-host`、グループガード | 0 | 0 |
| ゾンビ | 62 | 62（PID と開始時刻がすべて同じ） |
| 利用者のデバッガの状態ディレクトリ | なし | なし |
| 検証用のディレクトリ（Contest、セッション、ビルドの成果物、プロファイル） | なし | なし |
| 検証用の VS Code のウィンドウ | なし | なし。利用者の VS Code は動いたまま |

検証の終わりの時点でゾンビが 3 個増えて見えましたが、約 10 秒後には消えていました。

ほかに残った、または消したものは次のとおりです。

- `cargo test` が一時ディレクトリに残した 3 件は、内容がテストのフィクスチャであることを確かめて消しました。1 件は 10 章の W-1、2 件は既存の Stress のテストの形（`.moved`）です。
- 検証中の時刻に作られた空の一時ディレクトリが 2 つあります。同じ検証をやり直しても作られず、別のアプリのものと見て触っていません [推定]。
- macOS が `lldb-dap` のクラッシュの記録を 1 件作りました。`the_adapter_host_is_killed` でホストを強制終了し、パイプが閉じたときの `SIGABRT` です。仕様 8.2 に書かれた既知の動作で、以前の検証でも同じ記録ができています。

## 10. 見つかったこと

製品コードの新しい指摘はありません。テストの後始末が 1 件あり、直しました。

| 番号 | 重要度 | 内容 | 扱い |
| --- | --- | --- | --- |
| W-1 | Low（テストだけ） | `owner_tests.rs` の `only_a_live_session_with_a_request_can_be_claimed` が、実行のたびに一時ディレクトリを 1 つ残す [実測]。`Fixture` のフィールドは宣言の順に破棄され、先頭の `_temp`（ディレクトリの削除）が `handle`（所有者の終了を待つ）より先だったため。所有者は記録が消えたと判断し、設計どおりに `lost.json` を置くので、ディレクトリが作り直される [コード]。WB の前の `0accad9` にもある同じテスト・同じ構造で、回帰ではない | **`d20c6a5` で対応済み**（2026-12-13） |

W-1 の修正は、`Fixture` の `_temp` を最後のフィールドに移しただけです。テストの検証条件と、ほかのフィクスチャは変えていません。隔離した一時ディレクトリで確かめました [実測]。

| 確認 | 修正前 | 修正後 |
| --- | --- | --- |
| 対象のテストを単独で 20 回 | 20 回とも成功し、20 回ともディレクトリが残る | 20 回とも成功し、1 回も残らない |
| `owner_tests.rs` 全体を 5 回 | — | 毎回 38 件成功。何も残らない |
| `owner_tests.rs` の 38 件を 1 件ずつ | 残すのは対象のテストだけ | すべて成功。何も残らない |
| `cargo fmt --check`・`check`・`clippy`・`git diff --check` | — | 成功。デバッガのファイルに警告はない |
| `cargo test --locked --all-features --no-fail-fast` | — | 成功 2711、失敗 0、無視 18 |

全体のテストは、最初に長いパスの一時ディレクトリで実行したとき、TUI の `open_source_modal_renders_fixed_languages_current_missing_destination_and_actions` が失敗しました。表示するパスが長くて画面の幅に収まらないためで、既定の場所と短い隔離先では成功します。W-1 の修正とは関係がありません。

## 11. 実施していないもの（NOT RUN）

| 検証 | 理由・予定 |
| --- | --- |
| ゾンビを残す 6 件（4 章） | DBG6 で、OS を再起動できるときに行う |
| 実 VS Code でアダプタが替わる Restart（`NewAdapter`）、アダプタの間の Stop | macOS の `lldb-dap` は使わない。契約テストと拡張機能のテストだけ。Windows の WE・WF で確かめる |
| Developer mode が無効な実機、権限ダイアログの間の終了（R3-1 の条件） | DBG6。R3-1 の修正と検証は DBG3 まで |
| 実際の旧版（版 1）の atc が作ったセッション | 版 2 のセッションの記録の版だけを 1 に書き換えて確かめた |
| OS の再起動の後の掃除 | 契約テストだけ |

## 12. 持ち越し

今回の検証で、期限・担当の段階を変えたものはありません。

| 段階 | 事項 |
| --- | --- |
| WC | L-3（終了判定の契約）、L-4（アダプタの登録の欠番）、`NoticeReader` の一時的な読み取りエラー、所有者の 1 回の確認の間に Restart が 4 回以上重なる問題、Windows 固有の資源管理 |
| WE | L-2（`describe` の例外の後の登録の残存）、異常終了の後の `disconnecting` の抑制、Windows の拡張機能の問題 |
| 変更なし | R3-1〜R3-4（[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)） |

5.2 の 4 回連続の Restart は、`WithinAdapter` の結果です。WC に持ち越した「4 回以上重なる問題」は `NewAdapter` だけに起き、この結果では解消していません。
