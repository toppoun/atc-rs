# DBG1-WB: 独立レビュー R2 の記録と対応

開発者向け。2026-12-12 に、DBG1-WB の R1 の対応（[DBG1_WB_REVIEW_R1.md](DBG1_WB_REVIEW_R1.md)）を確かめた独立レビュー R2 の結果と、R2 で見つかった N-1 の対応の記録です。対象は `feat/interactive-debugger` の `0accad9` に WA・WB・R1 の対応を加えた未コミットの作業ツリーです。現在の動作は [DBG1_SPEC.md](DBG1_SPEC.md) と [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 14 章が正本です。

**実装・レビュー・指摘の修正と、macOS 実機・両 OS の CI の検証を終えました。** 2.4 の番号の管理は、独立レビューで必須の修正がないことを確かめました。対応は `6dd9b52`・`a1416b9` としてコミットし、検証の結果は 6 章と [DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md) にあります。**2026-12-13 に、利用者が WB の正式な完了を承認しました。** 2〜5 章は R2 の対応の時点（コミット前、Windows）の記録です。

根拠は **[実測]**（動かして確認）、**[コード]**（読解）、**[契約テスト]**（テストが確かめている）で区別します。

## 1. 結論

| 判断 | 結果 |
| --- | --- |
| M-1・L-1 の修正 | 妥当 |
| 新しい指摘 | N-1（Medium）。M-1 と L-1 の組み合わせで現れた |
| コミット前の確認 | N-1 の修正と要求ファイルの番号の不整合を見つけ、修正した（2.3）。**その修正では足りず**、独立レビュアーが残る経路 A〜E を見つけた。番号の管理を作り直した（2.4） |
| R1 の指摘番号 | 訂正した（5 章） |

R2 で妥当と判断され、今回も変えていない点は次のとおりです。

- 次のアダプタの登録前に届いた通知の保持と反映。保持は最大 2 件。
- 重ねて届いた通知で期限を延ばさないこと。
- Restart の予告の時点での古い世代の失効。保留中の要求への拒否、作成待ち・許可待ちへの不許可、その重複の防止。
- 論理的な失効と物理的な回収の区別。
- `WithinAdapter`（macOS の lldb-dap）の正常な動作。異常な要求に対する動作は、2.4 で変えた。

## 2. N-1: Restart を予告されたアダプタからの世代の要求

### 2.1 指摘

`NewAdapter` で、Restart を予告されたアダプタ（`is_replaced`）からの最初の世代の要求を、所有者が受け付けていました（`Session::requested` の受付の条件）。受け付けると Restart の期限（`restart_by`）を消すので、そのアダプタが終わって `Between` に入っても、次のアダプタが来なければセッションが終わりません [コード]。

R2 の調査用テストで、次の 3 つが再現されました。

| 条件 | 内容 |
| --- | --- |
| A | アダプタ 2 の登録前に、その Restart の予告が届いて保持される。登録の後に世代を要求すると、`Prepare`・`Proceed` まで進む。アダプタ 2 が終わった後、`Between` のまま終わらない |
| B | 登録の後、世代の要求の前に Restart の予告が届いた場合も同じ |
| C | 保持した Restart の期限が既に過ぎていても、同じ周回の世代の要求で期限が消え、次の確認で終わらない |

### 2.2 対応

`Session::requested` で、Restart を予告されたアダプタからの要求を拒否するようにしました [コード・契約テスト]。

- 理由は、予告の時点で古い世代を取り下げるときと同じ `the program is restarted` です。
- `Prepare`・`Proceed` を出しません。世代を成立させず、そのアダプタの最初の世代も決めません。要求の番号は使います（2.3）。
- Restart の期限を消さず、延ばしません。期限が過ぎていれば、従来どおり次の確認で終了処理（Restart の未確認）に進みます。
- 置き換えたアダプタの物理的な回収の確認と、次のアダプタの受付は変えていません。
- `WithinAdapter` は `is_replaced` にならないので、この拒否に入りません。

新しい状態や抽象化は加えていません。変更は受付の条件 1 つと、取り下げと共有する理由の定数だけです。

### 2.3 コミット前の確認で見つかった番号の不整合（最初の修正。2.4 で置き換えた）

この節は経緯の記録です。「番号を使わない」要求を残した規則は誤りで、**現在の契約は 2.4** です。

N-1 の修正をコミットする前の確認で、拒否した要求が番号を使わないことが、所有者の読み方と食い違うと分かりました [コード・実測]。

- 所有者は `gen/<n>.request.json` を番号の順に読み、要求する世代がファイルの番号と一致するものだけを状態遷移に渡します（`Owner::collect`）。要求する側は、使われていない最初の番号でファイルを作ります（`lldb_launch.py` の `request_generation`）。
- N-1 の修正では、拒否した要求の後も `Session` が同じ番号を待っていました。ファイル 2 は拒否した要求が使ったので、次のアダプタはファイル 3 で世代 3 を要求するしかなく、それが「does not belong」で拒否されて、Restart が 20 s 後に未確認として終わっていました。作業ツリー外の写しで、次のアダプタが世代 3 を要求すると拒否されることを確かめました [実測]。
- 回帰テスト B は、次の要求の番号を `next_generation()` から求めていたので、この食い違いを検出できませんでした。

対応 [コード・契約テスト]:

- `Session` は、要求が使った番号（`asked`）と、成立した世代（`generation`）を分けて持ちます。次に受け付ける番号は `asked` の次です。
- 現在のアダプタが、正しい nonce で、次の番号を要求すれば、番号を使います。Restart を予告されたアダプタの要求として拒否した場合と、`NewAdapter` で 1 つのアダプタが 2 つ目のプログラムを求めて拒否した場合も使います。どちらも、そのアダプタ自身がそのファイルを使っているためです。
- ほかのアダプタ・違う nonce・使用済みの番号・飛んだ番号の要求と、終了処理中の要求は番号を使いません。
- 番号を使っても、世代は成立させず、`Prepare`・`Proceed` を出さず、Restart の期限も消しません。
- `WithinAdapter`（lldb-dap）では、番号を使うのは受け付けた要求だけなので、以前と同じです。

### 2.4 番号の管理の作り直し

2.3 の修正の後、独立レビュアーが調査用テストで、番号の不整合が残る経路を 5 つ見つけました。A〜C は正当な操作で起こり得ます。

| 経路 | 内容 |
| --- | --- |
| A | 交代した旧アダプタの要求が、次のアダプタの登録の後に読まれる |
| B | 所有者が登録を確かめた後、要求を読む前に、ホストが登録と要求を書く |
| C | 次のアダプタの要求が、Restart の予告より先に読まれる |
| D | 番号は正しいが、nonce が違う |
| E | 要求ファイルの番号と内容、またはセッションが一致しない |

**根本原因** [コード]: 要求の番号を 2 か所が別々に数えていました。`Owner::requested` は「読んだ」ときに進み、`Session::asked` は「現在のアダプタの要求と認めた」ときだけ進みます。読み終えたのに認めなかった要求があるたびに、2 つがずれます。E では、所有者が `Session` に何も伝えずに進んでいました。2.3 は、ずれる条件の一部で `asked` も進めただけでした。すべての要求で `asked` を進めても、B・C の正当な要求が拒否されて失われることは変わりません。

**方針**（`WithinAdapter` の不正な要求を失敗として終えることと、`NewAdapter` で判断できない要求を保留することは、依頼者の承認済み）: 番号を数えるのを `Session` だけにし、「読み取った」と「処理が確定した」を分けました。契約の全文は [DBG1_SPEC.md](DBG1_SPEC.md) 4.1 です。

| | 修正前 | 修正後 |
| --- | --- | --- |
| 次に読む番号 | `Owner::requested` + 1 | `Session::next_request`。所有者は位置を持たない |
| 番号が進む時 | 所有者: 読んだ時。`Session`: 認めた時 | 処理が確定した時（受け付けても拒否しても）に 1 回だけ |
| 判断できない要求（B・C） | 拒否 | 1 件だけ、最大 3 s 待つ（`Limits::decide`） |
| 不正な要求（D・E） | 拒否または無視して続ける | `NewAdapter`: 拒否して続ける（欠番）。`WithinAdapter`: 理由を示して失敗として終える |
| 一時的な読み取りエラー | すぐにセッションを失敗にする | 番号を進めずに読み直す。3 s 続いたら失敗にする |
| 拒否の応答の番号 | 要求の内容の世代 | 要求のファイルの番号 |

- `Session` の要求の扱いは、読み取り（`request_read`）、判断（`verdict`。状態を変えない）、確定（`accept`・`refuse`）に分けました。判断は、分かっていることだけから決まり、分かった順番を見ません。待っている要求は、入力を 1 つ処理するたびに判断し直します。
- 要求の読み取り・応答・ホストの登録の読み取りを、`owner.rs`（macOS だけでコンパイルされる）から `requests.rs`（両 OS）に分けました。所有者もテストも同じ関数を使います。世代ごとの出力の一覧（`Outputs`）も、動作を変えずに `output.rs` へ移しました。

**経路 F**（今回の作業で見つけた） [実測]: 登録にも同じ形の不整合がありました。予告待ちのアダプタ 2 がいる間に、所有者がアダプタ 3 の登録を読むと、`Session` はそれを捨て、所有者は読み直しません。1 回の確認の途中で所有者が止まっている間に 2 回 Restart すると起こり、3 つ目のアダプタの要求が拒否されて、20 s 後に Restart の未確認で終わりました。`Session` が判断できるときだけ登録を読むようにしました（`Session::expects_adapter`）。

**修正前後** [実測]: 修正前は、レビュアーの調査用テストを、変更前のコードの写しで実行した結果です（F と、D・E の `NewAdapter` は、今回加えた調査用テスト）。修正後は、番号の名前だけを新しい API に合わせた同じテストと、3.1 の契約テストの結果です。

| 経路 | 修正前 | 修正後 |
| --- | --- | --- |
| A | 旧アダプタの要求（ファイル 1 または 2）は拒否され、`Session` は同じ番号を待つ。次のアダプタの要求（次のファイル）も拒否され、20 s 後に終了処理に入る | 旧アダプタの要求は `the program is restarted` で拒否され、番号を使う。次のアダプタの要求は受け付けられ、前のアダプタの停止を確かめた後に動く |
| B（最初のアダプタ） | 拒否され、**3600 s 待っても何も起きない** | 待つ。登録を見た時点で許可する |
| B（次のアダプタ） | 拒否され、20 s 後に終了処理に入る | 待つ。登録を見た時点で受け付け、前のアダプタの停止を確かめた後に動く |
| C | 拒否され、20 s 後に終了処理に入る | 待つ。予告を見た時点で受け付け、同上 |
| D（`WithinAdapter`、最初の要求の前） | 拒否され、正しい要求も拒否され、**3600 s 待っても何も起きない** | 理由を示して失敗として終える |
| D（`WithinAdapter`、Restart の前） | 拒否され、次の Restart の要求も拒否され、その 20 s 後に「Restart の未確認」で終わる。原因は分からない | 同上 |
| D（`NewAdapter`） | 拒否され、次の要求も拒否される（A と同じ） | 拒否して番号を使う。正しい要求は次の番号で受け付けられる |
| E（`WithinAdapter`） | 何も答えず、次の Restart の要求が拒否される（D と同じ終わり方） | 理由を示して失敗として終える |
| E（`NewAdapter`） | 同上 | 拒否して番号を使い、続ける。応答はファイルの番号で書く |
| F | 3 つ目のアダプタの要求が拒否され、20 s 後に Restart の未確認で終わる | 受け付けられ、世代 3 が動く |

**macOS（`WithinAdapter`）への影響**:

- 正常な操作（起動、Restart、Stop、終了コードの対応）は変わりません [契約テスト]。番号を使うのは受け付けた要求だけで、世代は 1、2、3 と続きます。
- 変わるのは異常な要求に対する動作です。現在のアダプタと一致しない要求・違う nonce・番号やセッションの不一致・読めない内容を確定すると、`request <n> for a run of the program was refused: <理由>` を表示して失敗として終えます。終了の手順（エディタへの依頼、5 s 後の強制終了、ホストの報告、回収の確認）は、ほかの失敗と同じです。
- 最初の登録をまだ見ていない要求は 3 s まで待ちます。一時的に読めない要求は 3 s まで読み直します（以前はすぐに失敗）。
- 2 つ目のアダプタの登録は、以前と同じく無視します。そのアダプタが世代を要求した場合は、「現在のアダプタと一致しない要求」として終えます。

**残る制限**:

- 要求として読めないファイルがあると、誰の要求か分からないため、終わった後の回収は未確認になります（[DBG1_SPEC.md](DBG1_SPEC.md) 9.3）。以前と同じで、今回は変えていません。
- 登録せずに終わったアダプタの番号があると、その次のアダプタの登録が読まれません（L-4。WC に持ち越し済み）。次のアダプタの要求は 3 s 待って拒否され、Restart の期限で終わります。以前も同じ期限で終わっていました。
- 所有者の 1 回の確認（20 ms おき）の間に Restart の予告が 4 回以上重なると、4 回目以降の予告は捨てられます。通知はまとめて読み、登録は 1 回に 1 件ずつ読むのに、予告は次のアダプタの分だけを保持するためです。予告を失ったアダプタの終了がセッションの終了になり、起動の失敗として終わります [実測: 作業ツリー外の調査用テスト。3 回までは正しく動く]。プログラムが誤って動くことはなく、`WithinAdapter` には影響しません。WC に持ち越します。

## 3. 回帰テスト

### 3.1 番号の管理（2.4）

実際のファイルを通すテストを `src/debugger/requests_tests.rs` に加えました。両 OS で動きます。要求・登録・通知のファイルを no-clobber で公開し、所有者と同じ関数（`NoticeReader`、`requests::registration`、`Requests::read`、`requests::answer`）で読み・答え、本物の `Session` に渡して、要求した側が見つける `ready` まで確かめます。作り物は、出力の受け口・プロセス・時計だけです。要求の番号はすべて固定値です。

所有者の読む順番は `owner.rs` にあり、Windows では動かせません。代わりに、**読む順番 6 通りと、読む途中のどの時点で書かれたか**を総当たりして、結果が順番によらないことを確かめました。所有者の順番はその 1 つです。

| テスト | 経路・確かめること |
| --- | --- |
| `a_late_request_of_a_replaced_adapter_takes_nothing_from_the_next_one` | A。すべての順番。旧アダプタのプログラムは動かず、次のアダプタは旧アダプタの停止を確かめた後に動く |
| `a_late_request_of_a_replaced_adapter_does_not_move_the_deadline_of_the_restart` | A。拒否しても Restart の期限（20 s）は消えず、延びない |
| `a_first_request_does_not_depend_on_when_the_owner_looks` | B。最初のアダプタ。両方の方式、すべての順番と時点 |
| `a_restart_does_not_depend_on_when_the_owner_looks` | B・C。予告・登録・要求のすべての時点の組み合わせ |
| `two_restarts_do_not_depend_on_when_the_owner_looks` | F。2 回の Restart が重なっても、世代 3 だけが動く |
| `a_request_that_cannot_be_right_stops_no_session_whose_adapters_are_replaced` | D・E。`NewAdapter`。拒否の応答、番号の消費、次の番号の受け付け |
| `a_request_that_cannot_be_right_ends_a_session_whose_adapter_restarts_itself` | D・E。`WithinAdapter`。理由、終了の手順、その後の要求への応答 |
| `an_adapter_that_restarts_itself_gets_run_after_run` | `WithinAdapter` の正常な Restart と、終了コードの帰属 |
| `a_run_that_does_not_exist_gets_nothing_that_belongs_to_another_one` | 欠番 2 がある場合の、世代 1・3 の終了コード・出力・停止の確認の帰属 |
| `a_request_that_nothing_explains_is_refused_after_a_while` | 待つ時間の上限。待つ間は後の番号を読まない |
| `an_end_answers_the_request_that_waits` | 待っている間の終了依頼。登録待ち・予告待ち・停止の確認待ちのそれぞれ |
| `a_request_that_is_read_twice_is_decided_once` | 重複した入力 |
| `a_request_that_cannot_be_read_for_a_moment_is_not_lost` | 一時的な読み取りエラーと、その上限 |
| `a_request_that_another_program_holds_is_read_later`（Windows だけ） | ほかのプロセスが共有なしで開いている場合 |

`session.rs` には、期限の境界と取消の 5 件を加え（`a_request_waits_for_its_host_to_be_seen`、`a_request_waits_for_the_restart_that_it_belongs_to`、`a_request_does_not_wait_forever`、`a_request_that_waits_is_refused_when_the_session_ends`、`a_session_decides_a_limited_number_of_requests`）、契約が変わった 2 件を置き換えました。

| 置き換えたテスト | 理由 |
| --- | --- |
| `requests_that_do_not_belong_take_no_number` → `every_request_uses_its_number_up_once` | 「番号を使わない」という廃止した規則を確かめていた |
| `requests_of_another_adapter_or_number_are_refused` → `a_request_that_cannot_be_right_ends_a_session_whose_runs_are_counted` | `WithinAdapter` の不正な要求は、拒否して続けるのではなく終える |

`an_adapter_without_an_announced_restart_does_not_become_the_current_one` は、予告を待つ間は拒否しないように期待値を直しました。ほかの既存のテストは、期待値を変えずに成功しました。

`owner_tests.rs`（macOS だけ）には、本物の `Owner` を通す 3 件（`a_request_waits_until_its_host_is_seen`、`replaced_adapters_get_the_runs_of_their_own_requests`、`a_late_request_of_a_replaced_adapter_does_not_stop_the_next_one`）を加え、`another_generation_number_or_adapter_is_refused_or_ignored` を `a_request_that_cannot_be_right_ends_the_session` に置き換えました。この対応の時点では型検査だけでしたが、その後、macOS 実機と CI で実行して成功しました（6 章）。

**テストの検出力** [実測]: 作業ツリー外の写しで、本番コードを 1 か所ずつ壊して実行しました。拒否で番号を使わない、登録・予告を待たない、待つ期限をなくす、拒否で Restart の期限を消す、nonce・番号・セッションを照合しない、古いアダプタの停止を待たない、読み取りエラーを不正とみなす、など 23 通りのすべてで、1 件以上のテストが失敗しました。うち 20 通りは `requests_tests.rs` が、残る 3 通り（期限の境界）は `session.rs` のテストが検出しました。

### 3.2 N-1 と最初の番号の修正（2.2・2.3）

`src/debugger/session.rs` に 3 件を加えました。

| テスト | 確かめること | 修正前 | 修正後 |
| --- | --- | --- | --- |
| `an_adapter_announced_for_a_restart_before_it_is_seen_starts_no_program`（A） | 登録前に予告されたアダプタの要求は拒否され、何も準備しない。前のアダプタの回収を確かめても準備しない。そのアダプタの終了後、予告の時刻から 20 s で Restart の未確認として終わる | 失敗 | 成功 |
| `an_adapter_announced_for_a_restart_after_it_is_seen_starts_no_program`（B） | 登録後・要求前に予告された場合も拒否される。その次のアダプタは受け付けられ、前の 2 つの回収を確かめてからプログラムが動く | 失敗 | 成功 |
| `a_request_does_not_take_away_a_restart_deadline_that_has_passed`（C） | 期限が過ぎた予告を反映した直後の要求も拒否され、同じ周回の確認で終了処理に進む | 失敗 | 成功 |

「修正前」は、修正を入れる前のコードにテストだけを加えて実行した結果です。3 件とも、要求が拒否されずに受け付けられて失敗しました [実測]。

正常な次のアダプタが登録され、前のアダプタの停止を確かめた場合に新しい世代を許可することは、既存のテスト（`restarts_can_follow_one_another_and_leave_no_deadline`、`a_restart_with_a_new_adapter_keeps_the_session`、`restarts_that_come_before_their_adapters_are_seen_follow_one_another` など）と、上の B で確かめています。どれも期待値を変えずに成功しました [実測]。

2.3 の対応で、テストが要求する番号を `next_generation()` から求めるのをやめ、ファイルの番号どおりの固定の番号にしました（補助関数 `restart`・`run_after`・`ask` は番号を引数で受け取る）。次の 2 件を加え、2 件の期待値を直しました。

| テスト | 確かめること | 2.3 の修正前 | 修正後 |
| --- | --- | --- | --- |
| `a_refused_request_takes_its_number_but_no_run`（追加） | 世代 1 が動く。ファイル 2 の要求は Restart の予告で拒否され、世代 2 は成立しない。次の番号は 3 になり、Restart の期限は残る（次のアダプタが来なければ 20 s で未確認として終わる）。次のアダプタがファイル 3 で要求すると、アダプタ 1・2 の停止を確かめてから世代 3 が動き、終了コードはその番号で表示される | 失敗 | 成功 |
| `requests_that_do_not_belong_take_no_number`（追加） | 違う nonce・古いアダプタ・使用済みの番号・飛んだ番号の要求は、拒否され、何も準備せず、番号を使わず、Restart の期限も消さない。`WithinAdapter` でも同じで、終了処理中の要求も番号を使わない | 失敗 | 成功 |
| `an_adapter_announced_for_a_restart_after_it_is_seen_starts_no_program`（B。期待値を変更） | 拒否された要求がファイル 2 を使ったので、次のアダプタはファイル 3 で要求し、世代 3 が動く（以前は世代 2 を要求していた） | 失敗 | 成功 |
| `one_adapter_runs_one_program_if_the_editor_replaces_it`（期待値を変更） | 1 つのアダプタからの 2 つ目のプログラムの要求（ファイル 2）は拒否されるが番号を使うので、Restart の次のアダプタはファイル 3 で要求する（以前は 2） | 失敗 | 成功 |

「2.3 の修正前」は、2.3 の修正を入れる前のコードに、修正後のテストを加えて作業ツリー外の写しで実行した結果です。4 件とも、次のアダプタの世代 3 の要求が拒否されるか、次の番号が 2 のままで失敗しました [実測]。ほかの `session.rs` のテスト 45 件は、修正前のコードでも成功しました。

この表の `requests_that_do_not_belong_take_no_number` は、2.4 で置き換えました（3.1）。

## 4. 検証

修正の後に Windows で実行しました（Rust は PowerShell から）[実測]。

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --check`、`cargo check`、`git diff --check` | 成功 |
| `cargo clippy`（Windows、macOS 向けの型検査） | 成功。デバッガのファイルに警告はない。警告は変更していないファイルの既存のものだけ |
| `cargo test --locked --all-features` | 成功 2665、失敗 0、無視 16（R2 の時点の 2662 に今回の 3 件）。デバッガ関連 79 件、状態遷移 44 → 47 件 |
| 2.3 の修正の後の `cargo fmt --check`・`cargo check`・`cargo clippy`・`cargo test --locked --all-features --no-fail-fast`・`git diff --check`（Windows） | すべて成功。テストは成功 2667、失敗 0、無視 16（2.3 の 2 件を追加）。デバッガ関連 81 件、状態遷移 49 件。clippy の警告は変更していないファイルの既存のものだけ |
| 拡張機能（Windows） | 25 件中 3 件成功、22 件失敗。今回は拡張機能を変えていない |
| 2.4 の番号の管理の後（Windows） | `cargo fmt --check`・`cargo check`・`cargo clippy`・`cargo test --locked --all-features --no-fail-fast`・`git diff --check` がすべて成功。テストは成功 2686、失敗 0、無視 16（上の行と同じ数え方で、子プロセスとして動くテストの結果 3 件を含む）。デバッガ関連 100 件（状態遷移 54 件、`requests_tests.rs` 14 件）。デバッガのファイルに clippy の警告はない |
| 2.4 の後の macOS 向けの型検査と clippy（`aarch64-apple-darwin`、すべてのターゲット） | 成功。デバッガのファイルに警告はない。`settings_store.rs:223` などの警告は以前からのもの |

無視の 16 件は、以前からある手動の計測と、テストが子プロセスとして起動する補助です。この表の macOS 向けは、Windows から `aarch64-apple-darwin` を指定した型検査だけです。macOS でのテストの実行は 6 章にあります。

## 5. R1 の指摘番号の訂正

R1 の記録では、`NoticeReader` の件を L-5 としていました。正しい番号は次のとおりで、[DBG1_WB_REVIEW_R1.md](DBG1_WB_REVIEW_R1.md) を訂正しました。

| 番号 | 指摘 | 扱い |
| --- | --- | --- |
| M-1 | 登録前の通知の消失 | R1 で修正 |
| L-1 | 置き換えを予告された世代と保留中の要求 | R1 で修正 |
| L-2 | `describe` の例外の後の登録の残存 | WE に持ち越し |
| L-3 | `EndEvidence` と終了判定の仕様の不一致 | WC に持ち越し |
| L-4 | アダプタ番号の欠番 | WC に持ち越し |
| L-5 | 文書の古い記述 | R1 の対応で文書を更新 |
| 番号なし | `NoticeReader` が一時的な読み取りエラーでも通知を消す | WC に持ち越し |

## 6. 残っていた検証の結果と申し送り

R2 の時点で未実施だった macOS 実機と CI の検証は、`a1416b9` に対して終えました。どれも成功し、回帰は見つかっていません。記録は [DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md) にあります（下の「記録」はその章）。この結果を受けて、2026-12-13 に WB の正式な完了が承認されました。

| R2 で残した検証 | 結果 | 記録 |
| --- | --- | --- |
| 両 OS の CI | 成功。Windows 2686 件、macOS 2711 件 | 2 章 |
| Rust 全体のテスト。WB で `owner_tests.rs` に加えた 3 件、Unix だけの `store.rs` の 4 件 | macOS 実機で成功 2711、失敗 0、無視 18 | 3 章 |
| `owner_tests.rs` の Restart のテストと 2.4 の 4 件、`requests_tests.rs` の 13 件 | すべて成功 | 3 章 |
| 拡張機能の 25 件 | すべて成功 | 4.1 |
| ゾンビを残さない `check.py`・`vscode.py` | 43 件・13 件すべて成功。ゾンビを残す 6 件は NOT RUN のまま（DBG6） | 4.2、4.3 |
| 書式の版 2 と拡張機能 0.0.2 の組み合わせ。実 VS Code で `start=1` の通知が届くこと | 成功 | 5.1 |
| Restart・Stop・終了コードの表示 | 成功 | 5 章 |
| 実 VS Code と `lldb-dap` で、Restart を続けて 10 回程度 | 12 回。世代は 1 ずつ進み、出力・終了コードは正しい世代に付き、`was refused` は出ない | 5.2 |
| 起動の直後に負荷が高い場合の最初の起動 | 負荷の下の 20 回すべて成功。登録と要求を同じ確認で見る場合、要求を先に見る場合も成功 | 6 章 |
| 次の番号に違う nonce の要求を置いた場合 | 理由を表示し、プログラムと `lldb-dap` が終わった後にディレクトリが消え、終了コードは 1 | 7 章 |
| ビルド中の所有者の消失と、セッションの公開 | 成功 | 8 章 |

拡張機能のテストは CI では動かしていないので、確認は macOS 実機の実行だけです。検証で見つかったテストの後始末（W-1）は `d20c6a5` で直しました。製品コードは `a1416b9` から変わっていません。

WC への申し送りに、次を加えました（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 14.3）。

- **起動の順番**: 1. ホストが `started` を公開する、2. ホストが世代を要求する、3. 所有者が `ready` で許可する、4. プログラムを作成する。`ready` の許可より前にプログラムを作らないことは、登録前の `exited` を保持しない設計の前提です。1 が 2 より先であることは、要求を待つ時間（3 s）の前提でもあります（2.4）。
- **L-4（アダプタの番号の欠番）**: 登録せずに終わったアダプタがあると、次のアダプタの要求も受け付けられません（2.4 の「残る制限」）。L-4 と一緒に直します。
- **ホストの待ち時間**: 所有者の答えは最も遅い場合で 8 s かかるので、ホストは `ready` を 10 s 待ちます（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 4.4）。

R1 からの持ち越し（L-2〜L-4、番号のない追加指摘、`onError`・`onExit` の後の `disconnecting`、Windows で失敗する拡張機能のテスト）と、R3-1〜R3-4 の期限は変えていません（[DBG1_WB_REVIEW_R1.md](DBG1_WB_REVIEW_R1.md) 7 章）。
