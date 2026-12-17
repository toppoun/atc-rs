# DBG2-1: 独立レビュー R1

開発者向け。2026-12-17 の DBG2-1（R3-1 の案 W、R3-2 の `live/` の記録、R3-3 の回帰テスト、`Claimed` の競合の修正）の独立レビューの記録です。基準は `feat/interactive-debugger` の `e89fcf463f5e7b0ff44e13377dc0b73072c31276` で、実装担当の変更（14 ファイルと未追跡の [DBG2_DESIGN.md](DBG2_DESIGN.md)）は未コミットの状態で受け取りました。実装の記録は [DBG2_DESIGN.md](DBG2_DESIGN.md) 15 章です。macOS 実機（Darwin 25.6.0）だけで行いました。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正なし。** DBG2-1 をレビュー済みとし、3 つのコミットに分けてコミット・push する（12 章） |
| R3-1（案 W） | 回収の証明は変わっていない。記録のない世代は今までどおり回収の妨げになり、期限までに記録が届かなければ回収未確認。期限はホスト・所有者とも 1 回だけ決まり、延び続けない。起動の期限の残りが 3 s 未満のとき、所有者がホストの最悪の場合より先に打ち切り得るが、結果は安全側の回収未確認（I-1。3 章） |
| エディタの Stop の直後の `go` | 案 W で悪化していない（3.5）。DBG2-2 の必須事項として記録した（4 章、9 章） |
| R3-2 | 公開・削除の順番、`store.lock`、失敗の扱い、記録の区別、リンクをたどらないこと、既存の判定。問題なし（5 章） |
| R3-3 | T3-1〜T3-3 は `files.lock` そのものを確かめる。変異 M1・M1b をレビューで再現し、検出を確かめた（6 章） |
| `Claimed` の競合 | 読む順番と入れる位置は正しい。既存の入力の優先順位、Windows の `hold_editor`・`judge` の順番、拒否・異常終了の判定は変わらない（7 章） |
| 任意の改善 | I-1〜I-4（8.2）。どれも安全側で、製品のコードは変えていない |
| レビューで直したもの | `reclaim::launch_time_left` のコメント 1 件と文書（8.3）。製品の動作とテストは変えていない |
| NOT RUN | 11 章 |

任意の改善の番号は、WF のレビューの O-1〜O-3 と区別するため I-1〜I-4 としました。

## 2. 範囲と方法

範囲は今回の変更と、その影響が及ぶところです。DBG1 の確認済みの基盤は、今回の変更から使われる部分だけを見ました。新しい低レイヤーの基盤は作っていません。

- 読んだもの: 差分の全体。照合のために、[owner.rs](../../../src/debugger/owner.rs) の `start_with`・`prepare_session`・`begin`・`create`・`lock_session`・`remove_session`・`remember_lost_records`・`discard`・`sweep`・`classify`・`standing`・`adapter_standing`・`Owner::run`・`collect`・`collect_adapters`・`collect_registration`・`perform`（`ReleaseOwnership`）・`check_records`・`late_host_limit`・`finish`、[session.rs](../../../src/debugger/session.rs) の `Limits`・`accept`（`read_at`）・`settled`・`end`・`force`・`finish`・`tick`・`expects_adapter`・`Claimed`・`adapter_started`、macOS の [host.rs](../../../src/debugger/platform/macos/host.rs) の `run`・`supervise`・`watch`・`wind_down`・`confirm`、[reclaim.rs](../../../src/debugger/platform/macos/reclaim.rs) の `Remaining`・`remaining`・`inspect`・`wait`、[lldb_launch.py](../../../src/debugger/adapter/lldb_launch.py) の `end_with_host`・`start`、[store.rs](../../../src/debugger/store.rs) の `PrivateDir`（`contains`・`names`・`publish`・`read`・`modified`）・`publish_session`・`discard`・`clear_partial`、[owner_windows.rs](../../../src/debugger/owner_windows.rs) の `collect_registration`・`hold_editor`、Windows の [host.rs](../../../src/debugger/platform/windows/host.rs) の受付と登録の順番、[commands/debugger.rs](../../../src/commands/debugger.rs) の Ctrl+C の扱い。
- 実行したもの: 10 章。過去の大規模な測定（`Claimed` の競合の 2,560 回・3,840 回）と変異テストの全面的な再実行は行っていません。

## 3. R3-1（案 W）

### 3.1 回収の証明

| 確認事項 | 結果 |
| --- | --- |
| 既存の起動フックの記録とホストの回収の確認を使う | 使っている。ホストの結果の `left.reclaimed` は `Remaining::is_gone`（`in_flight`・`unclear` が空で、動いているものも照会の失敗もない）のままで、案 W は `wind_down` の待つ長さと `PROGRAM_GRACE` の起点だけを変えた [コード] |
| 記録のないプロセスを、見つからないことだけで回収済みとしない | 変わっていない。許可（答えの `nonce` が一致し、`permits()`）があり `launched`・`failed` のない世代は `Program::Unrecorded` で `in_flight` に入る。プロセスを探して所属を決める処理は加わっていない |
| `in_flight` の扱いを弱めない | 弱めていない。`inspect` と `is_gone` は変わっていない。`wind_down` は `in_flight` を読んで待つだけ |
| 記録が届かないまま期限を過ぎると回収未確認 | そうなる。`wind_down` が期限で戻り、lldb-dap のグループを終わらせ、`confirm` の後も `in_flight` が残るので `reclaimed: false`。所有者の `adapter_standing` は `Unconfirmed`（`may_pass: false`）。実際の lldb-dap の模擬 `a_creation_that_does_not_end_in_time_stays_unconfirmed` で、回収未確認と次の開始の拒否を確かめた（10 章） |
| 確認できない状態で次の開始を許さない | 許さない。ディレクトリと記録が残り、`classify` が `Unconfirmed`（再起動の後だけ消える）を返す。所有者が待ちきれなかった場合は `Working`（下の I-1）で、次の開始はホストの結果を読むまで始まらない |

### 3.2 起動フック

| 確認事項 | 結果 |
| --- | --- |
| `SHARED.ending` の設定と参照 | 終了用のスレッドが、パイプの終わりを読んだ直後、`SHARED.creating` を取る前に設定する。フックは `SHARED.creating` を持ったまま、`launched` の公開の直後に読む。終了用のスレッドがロックを待っている間に作成が終われば、フックは必ず `True` を見る（CPython のロックが順序を与える） |
| 作成から `launched` の公開までの既存の同期 | 変わっていない。作成・同定・`launched` の公開はすべて `SHARED.creating` の中。終了用のスレッドもロックを持って終わらせるので、記録の前に作成されたプログラムを終わらせることはない |
| 終了の求めの後に作成が終わった場合 | フックが `LaunchError` を出し、`except` で LLDB の `Kill` で終わらせ、`failed`（`launched: true`、同定した `process`）を書く。`go` を待たない。模擬 `an_end_during_a_slow_creation_waits_for_it`・`the_editor_ends_the_adapter_during_a_slow_creation` で、プログラムが動かず完全回収になることを確かめた |
| 終了用のスレッドとフックの競合 | `LaunchError` で `with` を抜けるとロックが空き、終了用のスレッドの `Kill` とフックの `end` が重なり得る。どちらも LLDB の SB API で、片方は既に終わったプロセスへの失敗になるだけ。どちらも記録を書かず、ホストは終わらせる前に公開された `launched` で判断する。案 W の前にも、終了用のスレッドの `Kill` と `go` の拒否の後のフックの `end` が重なっていた |
| 終了処理や記録の公開の失敗 | `launched` の公開に失敗すれば記録がなく `in_flight`（回収未確認）。`failed` の公開に失敗しても `launched` で同定されたプログラムを `confirm` が確かめる。`Kill` に失敗しても `PROGRAM_GRACE` の後に `confirm` が同定したグループを終わらせる（`kill_group_of`）。記録なしに回収済みとする経路はない |
| 確認の後の小さな隙間 | フックが `SHARED.ending` を確かめた後、ロックを放すまでに終了が求められると、フックはガードと `go` に進み、終了用のスレッドが解放の直後に終わらせる（案 W の前からの仕組み）。所有者が終了を決めていれば `go` は実行を許さない。エディタが先にアダプタを終わらせ、所有者がまだ終了を決めていない場合だけ `go` と競合し得るので、3.5・4 章の DBG2-2 の必須事項で扱う |
| 作成の前の確認 | フックは作成を始める前には `SHARED.ending` を見ない。安全性には影響しない（作られたプログラムは記録の直後に終わる）が、不要な作成と待ちが生じ得る → I-2 |

### 3.3 期限

ホスト（`wind_down`）は、起動中の世代を最初に見たときに、`max(終了の求め + 3 s, 今 + 残り)` を 1 回だけ決めます（残りは `60 s −（今 − ready.json の更新時刻）`、0 未満なら 0）。記録が届いた後は、記録の時点から `PROGRAM_GRACE` 1.5 s、プログラムが終わった後に `ADAPTER_GRACE` 0.3 s、続いて lldb-dap のグループを終わらせ、`confirm`（最大 `CONFIRM_LIMIT` 10 s）の後に結果を書きます。所有者（`late_host_limit`）は `finish` の始めに 1 回だけ、自分の知るアダプタの起動中の世代の残りの最大 `L` を数え、`L` が 0 なら 5 s、そうでなければ `max(5 s, L + 12.8 s)`（12.8 s ＝ 1.5 ＋ 0.3 ＋ 10 ＋ 1）をホストの待ちにします。

| 確認事項 | 結果 |
| --- | --- |
| 残りが 3 s 未満のとき、所有者が必要なホストの終了処理を待てるか | **通常は待てるが、最悪の場合は待ちきれないことがある（安全側）。** ホストは 3 s まで記録を待つので、記録が来れば最悪「終了の求め＋3 s＋約 12.8 s」。所有者は「`L` ＋ 12.8 s」なので、`confirm` が 10 s 近くかかる場合に最大「3 s − `L`」早く打ち切る。期限が過ぎて `L` が 0 の場合の 5 s は案 W の前からのまま。打ち切りは `Standing::Working`（「its debug adapter host has not finished」）で回収未確認になり、ディレクトリと記録は残る。次の開始は最大 10 s 待ち、ホストの結果で判定し直す（既存のテスト `a_session_waits_for_an_earlier_one_that_is_being_ended`）。実際の `confirm` は 1 s 前後で終わる見込みで、12.8 s の余裕に収まる [推定] → I-1 |
| 残りを数える時点と待ち始める時点の差 | 両者とも壁時計で残りを数え、単調時計の期限に変える。所有者は `late_host_limit` の直後に `standing` が期限を決めるので、差は計算の間だけ。ホストは所有者のロックの解放（`finish` の始め）か SIGTERM を見た後の最初の確認で数える。どちらも「答えの時刻＋60 s」という同じ時刻を指すので、数えた時点の差は結果を変えない |
| 期限が既に過ぎている場合 | 残りは 0。ホストは 3 s、所有者は 5 s（案 W の前と同じ）。記録が来なければ回収未確認 |
| `ready` の更新時刻と Session の起動の期限の起点 | Session の起動の期限は要求を読んだ時刻（`read_at`）から数える。答えは要求を受け付けた時に書くので、要求が登録や Restart の予告を待った場合は最大 `decide`（3 s）遅い。前の実行の終わりを待った世代（`Held`）は答えを書く時から数える。ホストと所有者の待ちは Session の期限より最大約 3 s 長くなり得るが、終了の処理の間は Session は起動の期限を見ない（`tick` は `ending` があれば戻る）。ホストと所有者は同じ時刻から数えるので、互いには整合する。安全性への影響はない。設計書の「答えの公開とほぼ同時」を直した |
| 時計を戻す・進める・時刻を得られない | 答えの時刻が未来なら残りは 0。答えの後に戻されたなら残りは長くなるが、数えた時点から 60 s を超えない。進められると短くなる（安全側）。更新時刻を読めない世代は数えず、すべて読めなければ 0（3 s・5 s）。ホストと所有者の計算の間に時計が変わると両者の期限がずれるが、所有者が短ければ I-1 と同じ回収未確認、長ければ待つだけで、回収を誤って確かめることはない。コードのコメントが「戻した時計は残りを延ばさない」と言い切っていたので直した（8.3） |
| 同じ期限を繰り返し設定して待ちが延び続けないか | 延びない。ホストは `get_or_insert_with` で 1 回、所有者は `finish` で 1 回だけ数える。後から起動中になった世代も、最初に決めた期限で打ち切る（回収未確認。安全側） |
| 複数の世代の記録 | 起動中の世代の残りの最大を使う。lldb-dap は `launch` を順に処理するので、1 つのアダプタで 2 つの世代が同時に起動中になることは実際にはない [推定] |
| 待つ間に起動中の記録が変わる | ホストは確認のたびに `remaining` を読み直す。`launched` が届けばプログラムの分岐（`PROGRAM_GRACE` は記録から）、`failed`（作成なし）なら終わりの分岐に移る |
| 通常の Stop・Restart・異常終了の期限 | 延びない。起動中の世代がなければ、ホストは以前と同じ（`PROGRAM_GRACE` の起点は最初に見た時点で、通常の終了では終了の求めの時点）、所有者は 5 s。macOS の Restart はホストの終了を伴わない。アダプタの異常終了は `watch` が `AdapterEnded` を返し、`wind_down` を通らない。テスト `the_owner_waits_as_before_for_a_host_without_a_launch` |

### 3.4 約 73 s

「約 73 s」は、起動中の世代がある終了で、所有者の `finish` がホストを待つ上限です。`finish` が答えから 60 s より前に始まれば、`L` ＝ 答え＋60 s − 今なので、待ちの終わりは `finish` の始まりによらず「答え＋72.8 s」になります。コードの構成と一致します。

ただし、atc が終わるまでの上限そのものではありません。

- 今までの上限（終了の求めから `Limits::stop` 5 s ＋ `Limits::report` 15 s ＋ `LATE_HOST_LIMIT` 5 s ＝ 25 s）も残る。atc が終わるのは両者の遅いほうで、起動の期限の終わり近くに終了を求めた場合は後者が遅くなり得る（例: 答えの 59 s 後の Ctrl+C では最悪で答えから約 84 s）。この場合も、ホストは通常それより早く結果を書く。
- ほかに、今までどおり `remove_session` の `store.lock` の待ち（最大 5 s）と、結果を書かずにロックを放したホストの照会（`RECHECK_LIMIT` 10 s）が加わり得る。
- 壁時計で数えるので、答えの後に時計を戻すと延びる（`finish` の始めから最大 72.8 s）。

設計書 8.1・15.6 と [DBG1_SPEC.md](DBG1_SPEC.md) の記述を、この構成に合わせて直しました。

### 3.5 エディタの Stop の直後の `go` との関係

案 W はこの既存の問題を悪化させていません。

- 問題の窓は、エディタの Stop から VS Code がホストに SIGTERM を送るまで（約 2 s）です。案 W は所有者の `go` の判断（`session.rs`）も、この窓も変えていません。
- SIGTERM の後に作成が終わった世代は、フックが記録の直後に `go` を待たずに終わらせます。案 W の前は、終了用のスレッドとフックのロックの取り合いの順番に頼っていました。また、案 W の前のホストは 3 s で lldb-dap を終わらせたので、その後に作成が終わると、debugserver がプログラムを切り離して動かしたまま残し得ました（回収未確認）。案 W ではホストが待ち、フックが終わらせます。
- ホストの待ちは長くなりましたが、`go` を出すのは所有者で、フックは `SHARED.ending` が立てば `go` を待ちません。
- 残るのは、3.2 の「確認の後の小さな隙間」と、上の窓だけです。どちらも DBG2-2 の必須事項（4 章）で扱います。

## 4. エディタの Stop の直後の `go`（判断の記録）

利用者の判断（2026-12-17）で、エディタの Stop からホストの SIGTERM までに `go` が公開され得る問題は、**DBG2-2 で対応する必須事項**とし、この対応に限り `session.rs` の変更を認めました。今回は実装していません。DBG3 の正式配布の前に、修正と検証を済ませます。後続の実装では次を守ります。

- 現在のアダプタ・世代に属する正当な Stop を認識した後は、新しい実行の許可を出さない。
- Restart と Stop を区別する。
- 古いアダプタからの通知で新しい世代を止めない。
- F-4 の保留の通知の契約を保つ。
- 異常終了を正常な Stop として隠さない。
- 既に公開した `go` を取り消せるとは保証しない。
- 利用者が Stop を押した時点と、所有者が通知を認識した時点を区別する。

## 5. R3-2（`live/<ID>.json`）

| 確認事項 | 結果 |
| --- | --- |
| 記録の公開は `store.lock` の下 | `begin` が `store.lock` を持ったまま `sweep` と `create` を呼ぶ。`create` は `publish_session`（`partial/` で作り `sessions/` へ rename）→ 記録の公開 → `owner.lock`・`files.lock` の取得の順 [コード] |
| 記録の公開の前にデバッグ対象を起動できない | 要求（`requests/<id>.json`）の公開は `prepare_session` の最後（ビルドの後）で、`create` より後。拡張機能は要求がなければ受け付けず、ホストは受付がなければ起動しない |
| 記録の公開の失敗で開始を拒否する | `create` が失敗し、`discard` で作ったディレクトリも消す。テスト `a_session_whose_record_cannot_be_made_does_not_start` |
| 作成の途中で所有者が消えた場合 | 記録の前ならロックのないディレクトリだけ、記録の後・ロックの前ならディレクトリと記録が残る。どちらもディレクトリがあるので記録は見ず、`classify` が判定し、`Over` なら `discard` が記録ごと消す。要求は公開されていないので何も起動していない |
| 通常の終了・準備の失敗・取消での削除 | 完全回収・警告付き回収は `finish` → `remove_session` → `discard`。準備の失敗・取消は `start_with` → `remove_session`。どれも記録を消す（`assert_everything_is_removed` が `live/` も確かめる。`check.py` の `expect_nothing_left` も） |
| 停止の確認より前に記録を消す経路 | ない。`discard` を呼ぶのは、`create` の失敗（要求の公開の前）、準備の失敗（同じ）、`Standing::Gone` の `finish`、`sweep` の `Earlier::Over` だけ。ほかに記録を消すのは、ディレクトリがなく別の起動の記録だけ。回収未確認と `remember_lost_records` は記録に触れない |
| 記録の削除の失敗 | `discard` は記録の削除に失敗するとディレクトリを消さずに戻る。`finish` では回収は確かめ済みなので警告付き回収（`files` に理由）、`sweep` では注記。残ったディレクトリは次の掃除が判定し直す |
| 記録の削除の後、ディレクトリの削除の前に所有者が消えた場合 | ディレクトリ（`sessions/` か `partial/`）が残る。`partial/` は `clear_partial` が消し、`sessions/` は `classify` が記録で `Over` と判定して消す（停止を確かめたセッションなので）。変異 M3 で順番を確かめてある |
| ディレクトリが消えた直後の所有者の強制終了 | 記録が残り、同じ起動の間は拒否する。テスト `a_session_whose_directory_disappears_stops_new_ones_until_a_restart` |
| `lost.json` の公開の失敗 | 記録だけで拒否する（同じテストは `lost.json` のない状態で拒否を確かめる） |
| `lost.json` のためにディレクトリを作り直す途中の失敗 | `remember_lost_records` は `partial/<id>` で作ってから `sessions/` へ移す。途中で失敗すれば `partial/` の残りは次の掃除で消えるが、記録は消していないので、`sessions_without_files` がディレクトリのない記録として拒否する。`store.lock` の下なので掃除と重ならない |
| 同じ起動・別の起動・知らない版・不正な記録・読めない記録 | 名前が別のセッション・中身が別のセッション → 回収未確認（再起動しても消さない）。別の起動 → 消す（消せなければ注記）。同じ起動 → 回収未確認（再起動で消える）。読めない・知らない版・リンク → 回収未確認（消さない）。`<ID>.json` でない名前は見ない。テスト `records_of_sessions_are_trusted_only_for_what_they_can_tell` |
| リンクをたどらない | `live/` は `ensure_child`（`open_dir_nofollow`）、記録は `read`（通常のファイルの読み取り）、`contains` は `symlink_metadata`、ready の時刻は `modified`（`symlink_metadata`） |
| 既存の macOS の回収判定を弱めない | `classify` の順番と `standing` は変わっていない。記録を見るのはディレクトリがない場合だけ。拒否の文は `unconfirmed` に移しただけで同じ |

保証しない範囲（状態ディレクトリ全体や `live/` の外からの削除、記録とディレクトリの両方の削除、記録の書き換え、DBG2-1 より前のセッション）は、設計書 8.2 のままです。Windows の製品のコードは変わっていません（`Store::live` と `discard` は macOS だけ）。

## 6. R3-3（`files.lock` の保持）

| 確認事項 | 結果 |
| --- | --- |
| `files.lock` そのものを検査している | `files_are_locked` が `is_locked(files.lock)` を直接見る。`classify` の結果が「its atc process has not finished」であることも求め、これは `files.lock` の判定からだけ出る |
| 所有者のロックを放した後も保持される | T3-1（ホストが消えてアダプタが残る間）と T3-2（所有者のロックが空いた後、ホストが終わる間） |
| `store.lock` を待つ間も保持される | T3-2 はテストが `store.lock` を持ち、ホストの報告の後に 10 回の確認の間だけ待ってから確かめる。`remove_session` は `store.lock` を取ってから `Locks` を放す。待ちの段階に入ったことは同期でなく時間で確かめているが、M1 がこの段階で検出されるので、そこまで届いている |
| 回収未確認でファイルを消さない | T3-3 と既存の確認（`session.json` が残り、`sweep` が消さず、何も終わらせない） |
| 新しい記録で見かけ上成功しない | `sessions_without_files` はディレクトリのある記録を見ないので、記録が `files.lock` の判定を代わりに満たすことはない。`assert_files_are_kept` の `sweep` の障害も `classify` の結果から出る |

変異 M1・M1b を、レビューで独立に再現しました（`owner.rs` を退避して変え、確かめた後に戻し、ハッシュが同じことを確かめた）。

| 変異 | 結果 |
| --- | --- |
| M1: `finish` で、所有者のロックと一緒に `files.lock` を放す | T3-1 が「while the adapter runs without its host: files.lock is free」、T3-2 が「while the owner waits to remove the session: files.lock is free」で失敗。T3-3（`Completed` の後に空いていることを確かめる）は成功 |
| M1b: `ReleaseOwnership` で、所有者のロックと一緒に `files.lock` を放す | T3-1 が同じ文で、T3-2 が「while the host ends: files.lock is free」で失敗 |

T3-4（Windows）は未実施の回帰テストのままで、次に Windows 実機を使えるときに確かめます。

## 7. `Claimed` の競合（`collect_claim`）

| 確認事項 | 結果 |
| --- | --- |
| ホストが受付を確かめてから登録を公開する | macOS の `host::run` は受付（セッションとウィンドウ）を確かめ、アダプタのロックを取り、所有者のロックを確かめてから `started` を公開する。Windows のホストも受付を読んでから `started` を公開する。受付は名前が空いているときだけ公開され、セッションの間は消えない [コード] |
| 所有者が登録を見た後に受付を読み、入力の順を整える | `collect` は `collect_adapters`（登録を含む）の後に `collect_claim` を呼び、受付を見つけたら、その確認で集めたアダプタの入力の前（`adapters_from`）に `Claimed` を入れる |
| `Claimed` が `AdapterStarted` より前に届く | 登録が見えた確認では受付も見え、`Claimed` はその前に入る。受付だけが見えた確認では列の末尾に入る |
| 既に列にある入力の優先順位 | `adapters_from` より前の入力（ハンドルからの終了の求め）はそのまま先。以前も `Claimed` はそれらの後、アダプタの入力の前だった。拒否（`Refused`）は今はアダプタの入力の後に入るが、受付が見つからない確認でだけ読まれ、受付のないホストは登録しないので、同じ確認にアダプタの入力は来ない |
| 不正な受付を有効としない | 条件は同じ（受付があり、セッションの ID が一致する）。別のセッションの受付は拒否の経路に進む |
| Windows の `hold_editor` と `judge` の順番 | `hold_editor` は `collect_claim` の中で、`judge` は `collect` の後半なので、同じ確認の中でも保持が先。Windows の `collect_registration` はエディタの状態を使わず、`expects_adapter` は受付の段階によらない。`Skipped` も `Claimed` の後に入る |
| 既存の拒否・異常終了の判定 | `Session` の扱いは変わっていない（`session.rs` は無変更） |

受付の読み取りか `requests/<id>.json` の削除に失敗すると、`collect` はアダプタの入力を列に入れた後で失敗し、`Session` は `AdapterStarted` の後に `Failed`（ファイルを使えない）を受け取ります（以前は `Failed` だけ）。どちらも失敗として終わり、アダプタを知っている分、ホストを通した終了になります。`claimed` を削除の前に立てるのは以前からです。直す必要はないと判断しました。

決定的な回帰テストは、所有者の構築を変えないという指示のとおり加えていません。DBG2-2 で既存の作り方を整理するときに、小規模に加えられるかを考え直します（9 章）。Windows でのコンパイルと `owner_windows_tests.rs` は次の CI で確かめます。

## 8. 指摘

### 8.1 製品の必須の修正

なし。

### 8.2 任意の改善

どれも安全側の動作で、今回は製品のコードを変えていません。

| 番号 | 内容 | 最小の修正案 |
| --- | --- | --- |
| I-1 | 起動の期限の残りが 3 s 未満のとき（または期限が過ぎていて起動中の世代があるとき）、所有者の `finish` のホストの待ちが、ホストの最悪の場合（3 s ＋ 12.8 s）より短い。結果は「host has not finished」の回収未確認で、次の開始がホストの結果で判定し直す（3.3） | `late_host_limit` で、起動中の世代があるアダプタには `LATE_HOST_LIMIT.max(L.max(LAUNCH_GRACE) + AFTER_LAUNCH)` を使う。`launch_left` が「起動中の世代はあるが残りはない」と「起動中の世代がない」を区別して返す（例: `Option<Duration>`）必要がある。期限を過ぎた起動中の世代での所有者の待ちが 5 s から最大約 15.8 s に延びる（起動中の世代がある場合だけ）。DBG2-2 で期限を扱うときに判断する |
| I-2 | 起動フックは作成を始める前に `SHARED.ending` を見ないので、答えより先にホストが終了を求めていても作成し（認証ダイアログが出得る）、記録の直後に終わらせる。安全だが、不要な作成とホストの待ちが生じる | `start` の `with SHARED.creating:` の中、`create` の前で `SHARED.ending` なら `LaunchError` を出す（作成していないので `failed` は `launched: false`）。作成を遅らせた模擬で確かめる |
| I-3 | VS Code の Stop で起動中に終わると、「the program could not be started: the debug adapter is ending」（起動の失敗、終了コード 1）になり、利用者の Stop が起動の失敗に見える | DBG2-2 の必須事項 6（正当な Stop の認識）で Stop を区別するときに扱う |
| I-4 | DBG2-1 より前に作った atc（配布されていない開発用ビルド）は `live/` を知らないので、それがセッションのディレクトリを消すと記録だけが残り、OS の再起動まで新しいセッションを拒否する（安全側） | 対応しない。DBG3 が最初の配布なので、配布版の組み合わせでは起きない。開発用ビルドを混ぜるときの注意として残す |

### 8.3 レビューで直した記述

| 場所 | 内容 |
| --- | --- |
| [reclaim.rs](../../../src/debugger/platform/macos/reclaim.rs) `launch_time_left` のコメント | 「戻した時計は残りを延ばさない」を、「答えの後に戻した時計は残りを延ばし得るが、数えた時点から `limit` を超えない。ホストと所有者は 1 回だけ数える」に改めた（コメントだけ） |
| [DBG2_DESIGN.md](DBG2_DESIGN.md) | 状態の記述（冒頭・0 章・11 章・15 章）、8 章の冒頭（「R3-1 は実装していません」が残っていた）、8.1 の期限の起点・時計・ホストの終わりを待ちきれない場合・約 73 s の構成・フックの確認の後の小さな隙間・残る隙間の判断、10.3（`check.py`・`vscode.py` を「DBG2-1 では NOT RUN」としていたが、15.4 のとおり実施済み）、12 章の DBG3、5.7 と 9 章への DBG2-2 の必須事項、15.6、16 章（このレビューの要約） |
| [DBG1_SPEC.md](DBG1_SPEC.md) | 終了の求めの後に作成が終わったプログラムの扱い（確認の後の小さな隙間）と、約 73 s の構成 |
| [INVARIANTS.md](../INVARIANTS.md) | 「終了の求めの後に作成が終わったプログラムは動かさない」に、Stop の直後の `go` が DBG2-2 の必須事項であることを添えた |
| [DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)、[内部文書の索引](../README.md) | DBG2-1 のレビュー済みの記録と DBG2-2 への申し送り |

## 9. DBG2-2 への申し送り（必須）

利用者の判断（2026-12-17）で、次を DBG2-2 の必須事項としました（[DBG2_DESIGN.md](DBG2_DESIGN.md) 5.7）。Service の実装は今回行っていません。

| 番号 | 事項 |
| --- | --- |
| 1 | 非ブロッキングの `start` |
| 2 | Snapshot・Event と `revision` の整合性 |
| 3 | `Output` の通知の統合 |
| 4 | 準備中の取消と `Completed` の統一 |
| 5 | `go` の公開に失敗した場合に `Started` を送らない |
| 6 | 正当な Stop を認識した後に新しい `go` を公開しない（4 章の条件。`session.rs` の変更はこの対応に限る。DBG3 の正式配布の前に修正と検証を済ませる） |
| 7 | 起動の途中の終了で待ちが長くなるとき、UI がその理由を知れること。認証ダイアログが出ていると断定せず、起動の処理の終わりと安全な回収を待っていることを表示できる設計にする |
| 8 | `Claimed` の競合の決定的な回帰テストを、既存の構築方法の整理の中で小規模に加えられるか考え直す |

## 10. 検証

macOS 実機（Darwin 25.6.0）で、短い一時ディレクトリ（`/private/tmp/claude-501/s/t.XXXX`）を使って実行しました。

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告は以前からの `settings_store.rs:223` だけ |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告はデバッガ以外の既存のもの（`watch_tui.rs`・`stress.rs`・`commands/stress.rs`・`tui/view.rs`・`workspace.rs`・`settings_store.rs`）だけ |
| `cargo test --locked --all-features -- debugger::` | 成功 191、失敗 0（R3-1 の所有者・ホスト・期限の計算、R3-2、R3-3 の T3-1〜T3-3 を含む） |
| `cargo test --locked --all-features --no-fail-fast`（全体） | 成功。単体 2,638 件成功・18 件無視・失敗 0、ほかの統合テストもすべて成功 |
| `check.py`（実際の lldb-dap。R3-1 の代表的な模擬） | 5 件すべて成功: `an_end_during_a_slow_creation_waits_for_it`（11.7 s）、`the_editor_ends_the_adapter_during_a_slow_creation`（10.3 s）、`an_adapter_that_disappears_during_a_slow_creation`（5.2 s）、`a_creation_that_does_not_end_in_time_stays_unconfirmed`（61.1 s）、既存の `a_forced_end_at_every_step_of_a_launch`（11.0 s）。ゾンビ 0、実行の前後でゾンビ・lldb-dap・debugserver・ホスト・ガードの残りはない |
| 変異 M1・M1b | 6 章。どちらも検出 |
| `git diff --check` | 成功 |

コメントと文書を直した後にも、`fmt`・`check`・`clippy`・デバッガ関連のテスト・`git diff --check` を実行し直しました。I-1 は安全側の結果になることをコードの期限の計算と既存のテストで確かめ、時間のかかる再現は行っていません。

## 11. NOT RUN と制限

| 事項 | 状態 |
| --- | --- |
| Windows 向けのコンパイル・テスト | **NOT RUN**。次の CI で確かめる（`collect_claim` は共通の部分） |
| R3-3 の T3-4（Windows） | 未実施の回帰テスト。次に Windows 実機を使えるとき |
| R3-1 の実際の認証ダイアログでの検証 | **NOT RUN**。R3-1 は実装と模擬の検証が済んだだけで、実際のダイアログでの検証は DBG3 の正式配布の前の必須条件 |
| Developer mode の変更 | 別途承認を得る |
| ゾンビを残す 6 件 | NOT RUN（DBG6） |
| OS の再起動を伴う検証 | NOT RUN（別途承認。再起動は起動の識別子を書き換えて模擬しただけ） |
| `vscode.py`、`check.py` の残りの確認、`Claimed` の競合の負荷の比較、変異テストの全面的な再実行 | 実行していない（実装担当の結果は設計書 15 章） |
| R3-4・WF の O-1〜O-3・C-8 | 対象外 |
| `REMOVES_AFTER_RESTART` | `false` のまま |

## 12. コミット

利用者の承認のとおり、次の 3 つのコミットに分けてコミットし、push しました。CI の完了は待っておらず、ポーリングもしていません。DBG2-2・merge・リリースには進んでいません。

1. `54fb9e4` `fix: preserve debugger claim event ordering` — `Owner::collect_claim`（両 OS の共通の部分）
2. `1ca8be0` `fix: retain debugger session records until safe reclamation` — R3-2（`Store::live`、`SessionRecord::read_from`、`create`・`discard`・`sweep`・`sessions_without_files`）、R3-3 のテスト（T3-1〜T3-3）と R3-2 のテスト、`common.py` の `expect_nothing_left` の `live/` の確認
3. `fix: allow pending macOS debugger launches to settle during shutdown`（この記録を含むコミット） — R3-1 の案 W（ホスト・期限の計算・所有者・起動フック・`PrivateDir::modified`）、R3-1 のテストと `check.py` の模擬、文書

各コミットの前に、インデックスの内容を一時ディレクトリに取り出し、1 つ目と 2 つ目の状態でもコンパイル（`cargo check --all-targets`）とデバッガ関連のテスト（181 件・185 件）が成功することを確かめました。文書は、設計書が全体を 1 つの新しいファイルに記録していることと、仕様・不変条件の段落に R3-1 と R3-2 の記述が混ざっていることから、3 つ目のコミットにまとめました。
