# DBG3-C プロセス安全対策 独立レビュー R1

開発者向け。2026-12-23 の独立レビューの記録です。現行の仕様ではありません。

- 対象: `027f441`（`feat/interactive-debugger`）の上の未コミットの変更のうち、[安全対策](DBG3_C_PROCESS_SAFETY_DESIGN.md)の P-1・P-2・P-3・P-5・P-6。W-A（[正式検証](DBG3_C_WINDOWS_RESULTS.md)）の独立レビューは再開していない。相互作用だけを見た
- 方法: ソース・差分・文書の読み取りと、操作を代役に替えたテスト、合成データ。**実際のプロセスの終了・停止・再開・合図、変異テスト、事故の再現はしていない**
- レビュー担当が変えたのは、この記録だけ
- 環境: Windows 11（26300）、Python 3.14.4

**[コード]** はソースからの判断、**[実測]** は 8 章の検証で確かめたことです。

## 1. 判定

| 対象 | 判定 | 実機検証への移行 |
| --- | --- | --- |
| Windows | **承認。** 必須の修正なし | **可**（10 章の順で） |
| macOS | **条件付き。** 必須の修正 1 件（M-1） | **不可**。M-1 の修正と確認、9 章の判断の後 |
| P-5・P-6（`AGENTS.md`） | 承認 | — |

- 無関係なプロセスを終了・停止・再開できる経路は、Windows では見つからなかった。
- macOS には、別スレッドからの合図で「まだ回収していない子」という証明が崩れ得る経路が 1 つ残る。起こる見込みは極めて低いが、設計書 6.2 の「隙間なし」は無条件には成り立たない。
- 事故と同じ条件（全プロセスが対象に入り、Job がない）では、終了の操作は 0 件になる。

## 2. 指摘

### 2.1 必須の修正

**M-1（macOS だけ）: 「確認から操作までの隙間なし」が成り立たない経路がある** [コード]

`Popen.send_signal` は `poll()` の後に `os.kill(pid)` を呼びます。その間に別のスレッドが同じ子を回収すると、番号は解放されています。CPython 3.14.4 の `subprocess.py` も 2240 行の注記で、この競合が残ることを認めています。`_internal_poll` は、別のスレッドが `waitpid` の途中なら、確かめずに `None`（まだ動いている）を返します（2014〜2017 行）。

該当する経路:

1. `check.py:1223` の `end_from_atc` が、2 秒後に `window.adapter.send_signal(SIGTERM)` を送る別スレッド（`like_vs_code`）を作る。使うのは R-D・R-E・R-F・R-J。
2. その 2 秒の間に確認が失敗するか Ctrl+C で終わると、主スレッドが `Place.close` → `Window.close` に進み、同じ子を `adapter.wait(10)` で回収する。
3. 回収と合図が重なり、番号が直後に使い回されると、`SIGTERM` が無関係なプロセスに届き得る。

番号が使い回されるまでの時間はごく短く、実際に起こる見込みは極めて低いです。それでも必須とするのは次の理由です。

- 所有を証明できなければ拒否する、という今回の契約を満たさない。
- 「今は影響がない」ことを理由に任意としたのが、事故の一因の O-3 だった。
- R-D・R-E・R-F は、DBG3-C で必須の macOS 実機検証に含まれる。

成り立つための条件:

| 条件 | 今のコード |
| --- | --- |
| 同じ子への `poll`・`wait`・`communicate`・`send_signal` が、同時に 2 つのスレッドから呼ばれない | `end_from_atc` だけが満たさない。`Watcher`・`_read_messages`・`_obey` のスレッドは、保持している子を回収しない |
| `os.wait`・`os.waitpid` を直接呼ばない | 満たす（道具の中にない） |
| `SIGCHLD` が無視（`SIG_IGN`）になっていない。無視だと、子は回収を待たずに消え、番号がすぐ解放される。この設定は起動元から引き継がれ得る | **確かめていない** |

直し方の案（小さい順）:

- `end_from_atc` のスレッドを保持し、`Window.close` の前に終わりを待つか取り消す。または、保持している子の回収と合図を、1 つのロックで直列にする。
- `macproc.signal_all`・`continue_held` は、`SIGCHLD` が無視なら拒否する。
- 設計書 6.2 と `macproc.py` の説明に、上の条件を書く。

主スレッドだけで使う限り、隙間はありません。`waitpid` の直後に Ctrl+C が入っても、次の `poll` が `ECHILD` を受けて「終わっている」と判断します。

### 2.2 推奨の修正

| # | OS | 内容 | 案 |
| --- | --- | --- | --- |
| R-1 | 両方 | **後片付けで、S-R の記録が失われることがある** [実測]。(a) 自然終了を待つ 10 秒の間に Ctrl+C を押すと、`--report` も `S-R rounds.json` も書かれない（`vscode.py:1763` が例外で抜け、1769 行に着かない）。(b) 終了を拒否して場所が残るとき、`S-R rounds.json` がない（`keep_rounds` は、場所を残すと決まる前に動く）。README の「残る場所は `S-R rounds.json` を持つ」と合わない。どちらも場所は残り、終了の操作は 0 件 | レポートの書き込みを `place.close()` の `finally` に入れる。`end_processes` の後にも記録を書く |
| R-2 | 両方 | **`Sources` の照合は、説明より狭い** [実測]。`from os import kill` の後の `kill(...)`、`getattr`、`subprocess.run(["kill", ...])`、証明を作る・壊す `_assign`・`make_job`・`close_job`・`JOB` への代入、`launch` を通らない `Popen` を見つけない。README と設計書 6.4 は「すべての操作の場所」「新しいものは失敗する」と書いている | 名前の一覧に加え、残る限界を文書に書く |
| R-3 | macOS | `install_check.py` は、プロセスが残っても次の確認へ進む。設計書 6.2 の「残りの確認を始めない」と合わない。終了の操作はしない | `check.py`・`vscode.py` と同じように止める |
| R-4 | macOS | 自然終了待ちの上限 10 秒は、`ps` が戻ることが前提。F-1 の状態では `ps` が戻らず、後片付けも止まる（[Y-1](DBG3_B_REVIEW_R1.md)、以前から） | F-1 の対応と一緒に直す |

### 2.3 任意の改善

`AGENTS.md` の規則に従い、任意でよいとする前提を書きます。前提を変えるときは見直してください。

| # | 内容 | 任意でよい前提 |
| --- | --- | --- |
| O-1 | `winproc._member` は `JOB` を 2 回読む。間に `None` になると、`IsProcessInJob` に NULL が渡り、「どれかの Job の一員」で許す。一度だけ読めば防げる | `JOB` を変えるのは、起動直後の `join_job` と、テストの主スレッドだけ。ほかのスレッドは `open_exact` を呼ばない |
| O-2 | `kill_all` は、終わらせた後にもう一度一覧を見ない。確認と終了の間に生まれた孫は、報告されずに場所が消える（以前から） | Windows は Job が最後に片付ける。macOS では残り得る |
| O-3 | `Watcher.launching` は、次の起動が成功すると消える。前の起動の「記録できなかったかもしれない」が失われる | 起動の途中の例外の後に、同じ場所で次の起動をする確認がない |
| O-4 | Windows でも、終わった親の番号が使い回されると、`Watcher` が無関係なプロセスを取り込み得る。終わらせることはないが、確認が失敗して止まる。設計書 6.7 は macOS だけに書いている | 拒否の側に倒れる |
| O-5 | `observer_check.py` の `AtcProcesses` は、`--processes` なしでも代役を入れない | そのテストは操作に届かず、届いても P-1 が拒否する |
| O-6 | `keep_check.py` は macOS 用だが、Windows で直接動かすと `join_job` の代役で止まり、理由が分かりにくい | 何も操作しない |

## 3. Windows の確認 [コード]

| 項目 | 結果 |
| --- | --- |
| Job がない・無効・作成の失敗 | プロセスを開く前に拒否。作成・設定・参加のどの失敗でも `JOB` は `None` のまま |
| 専用 Job の確認 | `make_job` が作ったハンドルだけを認める（`_made`）。名前がなく、子に継承されないので、外から開けない |
| `IsProcessInJob` の戻り値と所属 | 区別する。呼び出しの失敗は「分からない」で拒否 |
| NULL の Job | 渡す前に止める（残る点は O-1） |
| ハンドルの寿命 | `JOB` は道具が終わるまで開いたまま。`close_job` の後は証明にならない |
| 番号の使い回し・開始時刻 | 新しい開始時刻は「終わっている」、古いものは拒否。どちらも操作しない |
| 道具自身・開始前のプロセス・不正な番号 | 開く前に拒否。`bool` や文字列も拒否 |
| アクセス拒否と終了済み | 区別する。エラー 87 だけが「ない」、ほかは拒否 |
| 確認したハンドルの使用 | `terminate`・`suspend`・`resume`・`standard_handles` のすべてが、確認したハンドルをそのまま使う |
| 例外のときの解放 | 閉じる。関数の戻りと記録の間の Ctrl+C で 1 つ漏れ得るが、継承されず、道具の終了で消える |
| kill-on-close の範囲 | 道具自身と、Job の中で生まれたものだけ。**隔離した VS Code から人が開いたブラウザなども入り、道具の終了で一緒に終わる** |
| 参加を省くテスト・直接の利用 | `JOB` が `None` なので拒否 |

GDB・ホスト・Extension Host が、VS Code や atc の内側の Job にいても道具の Job の一員と判定されることは、同じ照合を使った正式検証（23/23）の一時停止と強制終了の成功が裏付けます。

**実機で初めて分かること:** 以前は、Job の外の対象を黙って飛ばしていました。今は確認全体が失敗します。実機の後片付けで `NotOwned` が出ないことを確かめてください。

## 4. macOS の確認 [コード]

直接の子だけを対象にする方針は、正しく実装されています。

| 項目 | 結果 |
| --- | --- |
| `judge_child` | 保持していて、一覧に同じ番号と開始時刻があり、親がこの実行で、終わっていないものだけを許す |
| 子の情報の寿命 | `_held` が参照を持ち続ける。回収済みは対象から外れ、番号が使い回されても合図しない |
| 回収と合図の競合 | **M-1** |
| `signal_all` の確認から操作まで | 全員を確かめてから送る。間に終わった子には、直前の `poll` で送らない。M-1 の条件が前提 |
| 状態ファイルの番号 | 信用する経路はない。`recorded` は選ぶだけで、必ず `judge_child` を通る |
| `continue_held` | 保持している子だけに `SIGCONT`。M-1 の条件が前提 |
| 拒否する 15 件 | 過不足なし。ただし `failures_while_the_window_starts_the_program` の前半は、合図が要らない（9 章） |

確かめた CPython は 3.14.4 です。macOS で使う Python の版は確かめていません。

## 5. 後片付けと既存の契約

| 項目 | 結果 |
| --- | --- |
| 1 件でも証明できないと 0 件 | 成り立つ [実測] |
| 後から見つかった対象 | 0.2 秒ごとに全員を選び直し、証明し直す [コード] |
| 期限の延長 | しない。毎回新しい対象が現れても、設定 1 秒で 1.00 秒で終わった [実測]。`ps` が止まる場合は R-4 |
| 待つ間の Ctrl+C | 場所を残し、Ctrl+C のまま終わる。記録は R-1 |
| 本来の例外を隠さない | 隠さない。拒否は表示して `unended` に残すだけ [実測] |
| 場所の保持 | 拒否、終了の失敗、一覧の失敗、起動の途中の中断のどれでも残る [実測]。残る点は O-2・O-3 |
| 次の確認 | `check.py`・`vscode.py` は止める。`install_check.py` は R-3 |
| 回収未確認・violation | `keep`・`held` の扱いは変わらない。再起動までの保護が先に表示される [実測] |
| S-G・S-H・S-R | 弱まっていない。`keep_check.py` 17/17、S-R の流れのテストもすべて成功 [実測]。記録だけ R-1 |

事故の前に承認された保護で、失われたものは見つかりませんでした。

## 6. この事故を防げる根拠

事故の経路（[報告書](DBG3_C_PROCESS_INCIDENT.md) 4 章）を、今のコードでたどりました。

| 段階 | 事故のとき | 今 |
| --- | --- | --- |
| `StopRightAfterTheLaunch` の開始 | 本物の操作のまま | 先に操作と一覧を代役に替える。一覧は空になる |
| 全プロセスが `Watcher.seen` に入る | 全員が終了の対象 | 選ぶだけで、証明には使わない |
| `JOB` が `None` | 確認を飛ばす | 開く前に全員を拒否 |
| Job がある場合 | — | 利用者のプロセスは一員でないので拒否 |
| 道具より前からあるもの | 終了 | 開始時刻だけで拒否 |
| 1 つでも拒否 | — | 実行自身のものも含めて 0 件 |

選択の処理（`Watcher`）が完全に壊れても、後の 4 段は `Watcher` の結果を使いません。判定関数は、合成した事実の総当たりで、すべての条件がそろうときだけ許すことを確かめました（Windows 150,000 通り、macOS 5,760 通り）[実測]。

## 7. 前提と残る限界

- **関所そのものを書き換える変異は防げない。** Python のコードなので、`winproc._terminate` を直接呼ぶ変更も止められない。P-5 と `AGENTS.md` の規則が唯一の防止策になる。
- 判定・関所・代役は 1 つの Python プロセスの中だけで働く。別の道具や、別に起動したスクリプトは守らない。
- Windows の証明は、Job に入れるのが `join_job` とテストの `_assign` だけ、という前提による。`Sources` はこれを見張らない（R-2）。
- macOS の証明は、M-1 の条件による。
- macOS で残った孫以降は、人が番号を見て片付ける。

**代役（`no_processes.py`）の範囲** [コード]

| 観点 | 結果 |
| --- | --- |
| 入るタイミング | `safety_check.py` は `check`・`vscode` の読み込みの前。`keep_check.py` は `main` の最初。`observer_check.py` は `vscode.main` を通す 2 クラスだけ |
| 読み込み時 | 代役の前に読む `common`・`winproc` は、関数を宣言するだけ |
| 終了時・例外時 | `safety_check.py`・`keep_check.py` は最後まで戻さない。`observer_check.py` は、場所を片付けた後に戻す |
| 通らない操作 | `winproc.kernel32` から直接呼ぶ関数、新しく作る `ctypes.WinDLL`、代役の前に `from os import kill` した名前。今のテストは使っていない |
| 別プロセス | `Popen` と `CreateProcess` を替えるので、起動できない |
| `--processes` | 指定したときだけ、自分が起動した `cmd.exe` をテスト用の Job に入れて終わらせる。指定しなければ 3 件とも飛ばす |
| `keep_check.py` の `SIGKILL` | Windows の Python にない定数を使うのは macOS の分岐だけ。Windows で macOS の経路を通すには、定数を補う実行役が要る。道具の不具合ではない |

## 8. 実行した検証

どれも、読み込み・初期化・後片付けを読み、実際の操作に届かないことを確かめてから動かしました。一時ディレクトリは専用の場所に向け、リポジトリには書き込んでいません。

| 検証 | 結果 |
| --- | --- |
| Python 13 ファイルの構文（メモリの中だけ） | 問題なし |
| `safety_check.py` | 56/56 |
| `observer_check.py`（全体に代役を入れた一時的な実行役。`--processes` なし） | 59 件合格、3 件 skip |
| `keep_check.py`（同上。macOS の経路、`SIGKILL` を補う） | 17/17 |
| 追加の確認（判定の総当たり、期限、記録、`Sources` の限界、拒否の件数） | 7 件。R-1・R-2 はここで確かめた |
| 実際の操作に届いた呼び出し | **すべての実行で 0 件** |
| `git diff --check` | 問題なし |

`Sources` の限界は、構文を読むだけの合成ファイルを一覧に加えて確かめました。そのファイルは実行していません。

## 9. macOS で拒否した 15 件

「必須」は [DBG3_DESIGN.md](DBG3_DESIGN.md) 7.3 の「既定のチェック」に含まれるかどうかです。**15 件のうち 9 件が含まれます。** 既定のチェックは `check.py` が 51 件から 45 件、`vscode.py` が 13 件から 10 件に減り [実測]、計画どおりの合格はできません。9 件を外すか、復活を待つかは利用者の判断が必要です。

拒否が必要な理由は、どれも直接の子でないプロセスへの合図です。表の「対象」がそれを示します。

**`check.py`（11 件）**

| テスト | 確かめていた動作 | 対象 | 必須 | F-1 の修正後の回帰 | 代わりのテスト | 優先度 |
| --- | --- | --- | --- | --- | --- | --- |
| `an_adapter_that_does_not_answer` | 答えない lldb-dap を、Ctrl+C の後に atc が終わらせる | lldb-dap | 外（ゾンビ） | 低い | 所有者の部分だけ: `an_editor_that_ignores_the_request_to_stop_is_not_needed` | 低 |
| `stop_in_the_editor_without_an_answer` | 同じ状態でのエディタの Stop | lldb-dap | 外（ゾンビ） | 低い | `an_adapter_that_stays_after_the_editor_disconnected`（実行できる） | 低 |
| `a_debug_server_that_does_not_answer` | 答えない debugserver からの回収 | debugserver | 外（ゾンビ） | 低い | なし | 低 |
| `the_adapter_is_killed` | lldb-dap の異常終了の理由と、ゾンビの警告 | lldb-dap | 外（ゾンビ） | あり。F-1 の復旧は lldb-dap の強制終了 | 判定だけ: `the_reason_of_the_end_and_what_is_left_do_not_change_each_other` | 中 |
| `the_debug_server_is_killed` | debugserver の異常終了を失敗とする | debugserver | 外（ゾンビ） | 低い | 判定だけ: `a_program_that_the_debugger_lost_is_a_failure` | 低 |
| `one_half_of_the_guard_is_killed` | ガードの片方が消えると、もう片方がプログラムを終わらせる | ガード | 含む | あり得る | 記録の扱いだけ: `a_program_that_its_guard_ended_is_a_failure`。本物のガードの片方の動作はなし | 中 |
| `no_session_starts_while_descendants_of_an_earlier_one_run` | 子孫が残る間は、次のセッションを拒否 | ガード、残った子孫 | 含む | 低い | `a_session_is_refused_while_descendants_of_an_earlier_program_run`（本物のプロセス） | 低 |
| `a_descendant_that_leaves_the_group_is_a_known_limit` | `setsid` した子孫は回収されない、という既知の制限 | 残った子孫（片付けだけ） | 含む | なし | なし | 低 |
| `an_adapter_that_ends_before_it_starts_anything` | 起動の前の lldb-dap の終了で、何も動かない | lldb-dap | 含む | **あり** | 判定だけ: `unanswered_refused_and_failed_generations_left_nothing` | 中 |
| `an_adapter_that_disappears_during_a_slow_creation` | 作成の途中の lldb-dap の終了を待たず、回収未確認にする | lldb-dap | 含む | **直接関係する**（F-1 の復旧と同じ形） | ホストの部分: `an_adapter_that_ends_during_a_launch_is_not_waited_for` | **高** |
| `a_stream_that_is_replaced_by_a_file` | 出力の FIFO がファイルに替わったら、起動フックが拒否 | lldb-dap | 含む | **直接関係する**（FIFO とフックは F-1 の修正の候補） | なし | **高** |

**`vscode.py`（4 件）**

| テスト | 確かめていた動作 | 対象 | 必須 | F-1 の修正後の回帰 | 代わりのテスト | 優先度 |
| --- | --- | --- | --- | --- | --- | --- |
| `stop_in_the_window_without_an_answer` | 答えない lldb-dap でも、ウィンドウがセッションを抜ける | lldb-dap | 外（ゾンビ） | 低い | Windows の `gdb_stop_without_an_answer` | 低 |
| `the_extension_host_is_killed` | Extension Host の異常終了で、理由を示して回収 | Extension Host | 含む | 低い | `vscode_is_killed`・`the_window_is_closed`（実行できる）、Windows の同じ確認 | 低 |
| `failures_while_the_window_starts_the_program` | 前半: ガードの起動の失敗。後半: 開始直後の lldb-dap の終了 | 後半の lldb-dap だけ | 含む | **あり** | 前半は `a_guard_that_does_not_start`（VS Code なし、実行できる） | **高**（前半） |
| `a_source_that_is_saved_before_the_window_answers` | 受付の前に保存されたソースを拒否 | Extension Host | 含む | なし | `a_source_that_is_saved_after_the_build`（VS Code なし、実行できる）、Windows の同じ確認 | 低 |

- **`failures_while_the_window_starts_the_program` は 2 つに分けると、前半を今すぐ戻せる。** 前半はファイルの置き換えだけで、合図を使わない。
- F-1 の修正の前に、`an_adapter_that_disappears_during_a_slow_creation` と `a_stream_that_is_replaced_by_a_file` の代わりを決めることを勧める。後者は、起動フックの `check_file` を LLDB なしで試すテストで代えられる可能性がある（未確認）。

孫以降の所有を証明する方法の実装と実験は、していません。

## 10. 移行の可否

### 10.1 Windows: 可

利用者の承認の後、変異なしのコードで、PowerShell から次の順に進めることを勧めます。`NotOwned` か「kept for the processes that were not ended」が 1 件でも出たら、そこで止めて報告してください。

1. `observer_check.py --processes`（自分が起動した `cmd.exe` だけを終わらせる 3 件）
2. 設計書 4 章の 7 件

R-1 は安全性の問題ではないので、移行の条件にしません。ただし、S-R をもう一度正式に行うなら、その前に直してください。変異テストは、この判定に含みません。

### 10.2 macOS: 不可

次がそろうまで、`check.py`・`vscode.py`・`install_check.py` を実機で動かさないでください。

1. M-1 の修正と、その限定の再レビュー
2. 拒否した 9 件を必須の検証から外すかどうかの、利用者の判断（9 章）
3. F-1 と R-4 の扱い。R-J は、これまでどおり実行しない

代役だけで動く `safety_check.py` と `keep_check.py` は、先に macOS で動かして構いません。

## 11. NOT RUN

- 実際のプロセスでの関所の動作。`observer_check.py --processes`、`vscode.py`・`check.py`・`install_check.py` の実機検証
- macOS のすべて。macOS の経路は、Windows の上で代役を使って通しただけ
- M-1 の競合の再現、F-1 の再現、R-J
- 変異テスト、事故の再現、事故のときの `mut` とそのスクリプトの実行
- Rust・Node.js の検証（製品のコードに変更がない）
- W-A の独立レビューの残り

事故の残存物と正式検証の証跡には触れていません。内部文書の索引（`docs/internal/README.md`）へのこの記録の追加は、変更の許可の外なので、していません。
