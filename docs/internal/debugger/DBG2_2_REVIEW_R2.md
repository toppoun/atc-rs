# DBG2-2: 限定の再レビュー R2

開発者向け。2026-12-17 の DBG2-2 の限定の再レビューの記録です。独立レビュー R1（[DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md)）の必須の修正 K-1 と、任意の改善 J-2 の対応を確かめました。R1 を担当したエージェントがその後 K-1・J-2 を実装したので、別のエージェントが新しい会話で確かめました。実装担当の報告（[DBG2_DESIGN.md](DBG2_DESIGN.md) 18.1）はそのまま受け取らず、コード・テスト・実行の結果から判断しました。

基準は `feat/interactive-debugger` の `f7aff68d47cac4c67194083c596bf021977d45bc` です。DBG2-2 の変更（変更した 21 ファイルと R1 の記録）は未コミットの状態で受け取りました。作業は macOS 実機（Darwin 25.6.0、Apple Silicon）だけで行いました。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **K-1・J-2 は適切に直っている。新しい必須の修正はない。DBG2-2 全体を承認する**（R1 の判定を引き継ぐ）。利用者の承認に従い、コミット・push した（7 章） |
| K-1（必須） | 適切（3 章）。準備中は何回目の割り込みでも、準備の取消と後片付けを待ち、今までどおりの文と終了コード 1 で終わる。公開の後は 1 回目が `end`、2 回目が `force`、3 回目以降が `exit(130)` |
| J-2（任意） | 適切（4 章）。変異で止まり続けず、テストが先に失敗しても `Drop` の `join` が終わる |
| Service の本体 | R1 の時点から変わっていない（2 章） |
| 新しい任意の改善 | J-4: 公開の後に数が 3 を飛び越える場合（`SIGTERM` 2 回で 2 から 4）の単体テストがない。コードは正しい（5 章） |
| 受け入れた制限 | 端末への書き込みが止まり、CLI が `Published` を受け取れない間は、公開の後でも 3 回目ですぐには終わらない。利用者が受け入れ、解消のための追加の開発はしない（3.4） |
| レビューで直したもの | 文書だけ。製品のコードとテストは変えていない（7 章） |
| NOT RUN | 6.3 |

番号は R1 に続けます（必須は K-、任意は J-）。

## 2. 範囲と方法

**範囲**: K-1・J-2 の修正と、その影響が及ぶ範囲だけです。R1 で確かめた Service・Snapshot・Event・Stop・Restart・回収の処理は再レビューしていません。J-1・J-3 は対応しない決定なので対象外です。

**読んだもの**:

- [commands/debugger.rs](../../../src/commands/debugger.rs) の `f7aff68` との差分の全体。特に `start`・`follow`・`report_reclaim`・`InterruptWatch`・`react` と単体テスト。割り込みを数える `interrupts`（macOS と Windows）は差分がないことを確かめた。
- [owner_tests.rs](../../../src/debugger/owner_tests.rs) の `an_end_on_either_side_of_the_publication_is_not_lost` と、その補助（`follow_to_the_end`・`the_rest`・`until`）。[owner.rs](../../../src/debugger/owner.rs) の `EndHandle`、`SessionHandle` の `Drop`、`unpublished`、`remove_session`。
- [check.py](../../../tools/debugger-check/check.py) の追加の 3 件と、使っている [common.py](../../../tools/debugger-check/common.py) の `Cli.signal`・`Watcher`・`Place.expect_nothing_left`・`Window.check`。[lock.rs](../../../src/debugger/platform/macos/lock.rs) が `flock` を使うこと（確認が持つ `store.lock` と同じ種類のロック）。
- 文書: [DBG2_DESIGN.md](DBG2_DESIGN.md) 17.1・18.1、[DBG1_SPEC.md](DBG1_SPEC.md) 12 章、ロードマップ、索引。

**Service の本体に変更がないことの確認**: R1 の作業場所に、R1 の時点の控え（`owner.rs`・`session.rs`・`types.rs`）と、R1 が書き出した `owner.rs`・`owner_tests.rs` の `f7aff68` との差分が残っていました。現在のファイルと照合した結果は次のとおりです。

| ファイル | 結果 |
| --- | --- |
| `owner.rs`・`session.rs`・`types.rs` | 控えとバイト単位で一致し、`f7aff68` との差分も R1 が書き出したものと一致した |
| `owner_tests.rs` | R1 の差分との違いは J-2 の 3 か所（下の 4 章）だけ |
| ほかの製品のファイル（`debugger.rs`・`output.rs`・`owner_windows*.rs`・`host.rs`・`reclaim.rs`・`cpp.rs`・`lldb_launch.py`） | 更新時刻が、R1 が差分を書き出した時刻より前。R1 の後に変更されていない |

K-1・J-2 で変わった製品のコードは、`commands/debugger.rs` だけです。

**実行したもの**: 6 章。指示どおり、全体のテスト、Service 全体の再レビュー、過去の実機検証の全面的な再実行は行っていません。

## 3. K-1

### 3.1 実装

- `InterruptWatch` は「要求を公開した」旗（`Arc<AtomicBool>`）を持ちます。`follow` は `Event::Published` を受け取ると、「waiting for VS Code」を表示する前に `watch.published()` で旗を立てます。
- 監視のスレッドは 30 ms ごとに `interrupts::count()` を読み、I/O のない `react(&mut seen, count, published)` の答えを実行します。

```rust
fn react(seen: &mut u32, count: u32, published: bool) -> Option<Reaction> {
    if count >= 3 && published {
        return Some(Reaction::Leave);
    }
    if count == std::mem::replace(seen, count) {
        return None;
    }
    Some(match count {
        1 => Reaction::End,
        _ => Reaction::Force,
    })
}
```

**`f7aff68` の監視との比較**: 以前は `if count != seen { match count { 1 => end, 2 => force, _ => exit(130) }; seen = count }` でした。

- `published` が真のとき、`count` は 1・2・3 以上のどれかです。1・2 は `seen` と違えば `End`・`Force`、3 以上は `Leave` です。以前の監視が 3 以上を見たときは必ず終了していたので、`seen` を確かめずに `Leave` を返しても結果は同じです。
- `seen` を更新するのが操作の前か後かは、監視のスレッドの中の局所変数なので、外から区別できません。
- 公開の前は、3 以上でも `Force` にとどめます（数が変わったときだけ）。
- 旗を読むのは数を読んだ後です。間に旗が立っても、次の見回り（30 ms 後）で `Leave` になるだけです。

判定の順番と副作用の順番は、公開の後は以前と同じで、公開の前だけが `Force` に変わっています。

### 3.2 要件ごとの確認

| 要件 | 判定 | 根拠 |
| --- | --- | --- |
| `Published` を受け取る前は、3 回以上でもすぐに終わらない | 満たす | `react` は `published` が偽なら `Leave` を返さない。単体テストの 1・2 番目の場合。変異 M1 で検出（6.2） |
| 準備の取消と後片付けを待つ | 満たす | `Force` は取消の旗を立てる（`EndHandle::force`）。メインスレッドは `Completed` まで `follow` で待つ。`unpublished` の `remove_session` は `lock_store(store, &\|\| false)` で、取消を見ずに store lock を待つ。`check.py` で、コンパイラの終わりと後片付けの間の待ちを実測した（3.3） |
| 取消の文と終了コード 1 | 満たす | `NotPrepared(error)` は `Err(error.into())` で返り、`main` が `error: cancelled before the debugger started` を表示して 1 で終わる。`check.py` で確かめた |
| 後片付けに失敗したときの文 | 満たす | `report_reclaim` が `NotStarted{files: Some}` の文を、エラーより先に表示する。`a_cancellation_that_cannot_remove_the_session_says_so` で確かめた |
| `Published` の後は 1 回目 `end`、2 回目 `force`、3 回目以降 `exit(130)` | 満たす | 3.1。単体テストの 3・4 番目の場合と、`a_third_interrupt_leaves_at_once_once_the_request_is_published`（実測 2 s 未満に 130）。3 を飛び越える数（4 以上）の単体テストはない（J-4） |
| `Published` の前に 3 回以上になっても、受け取った後に取りこぼさない | 満たす | `Leave` の判定は `seen` の比較より前にある。単体テストの 5 番目の場合。順番を入れ替える変異 M3 で検出 |
| `SIGTERM`・`SIGHUP` の数え方、Windows のコンソールを閉じたとき | 変わっていない | `interrupts` のモジュールは `f7aff68` と同じ（差分なし）。コンソールを閉じたときは数が 2 までなので `Leave` にならない（単体テストの 6 番目の場合）。Windows の `close` の単体テストも変わっていない |
| `react` の切り出しで判定や副作用の順番が変わっていない | 満たす | 3.1 |
| Service の本体に不要な変更がない | 満たす | 2 章 |

**Windows**: 準備が失敗したときの道筋でも `interrupts::done()` を呼ぶようになったので、準備中にコンソールを閉じたとき、ハンドラは `CLOSE_LIMIT`（4 s）より早く戻り得ます。このときセッションは既に `Completed` で、ファイルの削除も終わっているので、その後にシステムがプロセスを終わらせても失うものはありません。R1 の判断（互換性の問題ではない）と同じです。Windows ではコンパイルしていません（6.3）。

### 3.3 加えたテストの確認

**単体テスト `interrupts_leave_at_once_only_after_the_request_is_published`**

`react` だけを、6 通りの数の列で確かめます。準備中の連打、`SIGTERM` が先の場合、公開の後の 1・2・3 回目、公開の後にまとめて 3 回、公開が見える前に 3 回に達した場合、コンソールを閉じた場合です。`follow` が旗を立てるかどうかは確かめません。これは下の `check.py` が受け持ちます（変異 M2 で確かめた）。

**`check.py` の 3 件**

- **信号の統合・届く順番に依存しないか**: 依存しません。
  - `Cli.signal` は atc のプロセスにだけ送ります（`Popen.send_signal`）。
  - macOS は、届く前の同じ信号を 1 回にまとめることがあります。そこで、各場合で種類の違う信号を組み合わせています。違う種類はまとめられず、Ctrl+C（`SIGINT`）は 1、`SIGTERM`・`SIGHUP` は 2 と数えます。
  - `SIGINT`+`SIGTERM`、`SIGTERM`+`SIGINT` は、どの順番でも 3 です。`SIGINT`×3+`SIGHUP` は、`SIGINT` がすべて 1 回にまとめられても 3 以上です。`SIGINT` の後の `SIGTERM` も 3 です。
  - 途中の数（1 か 2）を監視が先に見ても、準備中はどれも取消なので結果は変わりません。
  - 公開の後の確認でも、途中で `end`・`force` を見た後、次の見回りで 3 になります。強制終了が 30 ms の見回りより先に `Completed` まで進まない限り、結果は 130 です。
- **コンパイラの取消を実際に確かめているか**: 確かめています。
  - 使い捨てのコンパイラは `exec /bin/sleep 60` で、atc の子孫として `Watcher` が追います。
  - 信号は atc にしか届かないので、60 s より前に `sleep 60` が消えるのは、atc の runner が取り消したときだけです。
  - K-1 を戻す変異 M1 では、コンパイラが動き続けて「the build to be cancelled」が 10 s で時間切れになりました。
- **後片付けを待つことを実際に確かめているか**: 確かめています。
  - 確認は、コンパイラが動き出した後に `store.lock` を `flock` で持ちます。atc の lock も `flock` です。
  - 取消の後の `remove_session` は、このロックを最大 5 s 待ちます。
  - 確認は、コンパイラが消えてから 1 s 後に atc が動いていることを見ます。4 番目の場合は、その後に `SIGTERM` を送り、3 回目を後片付けの間に届けます。
  - ロックを放すと、終了コード 1、取消の文、「could not be removed」が出ないことを確かめます。`expect_nothing_left` で、プロセス・`sessions/`・`partial/`・`requests/`・`live/` に何も残らないことも確かめます。
  - `a_cancellation_that_cannot_remove_the_session_says_so` はロックを放さない場合です。約 5 s 後に、消せなかったファイルの文・取消の文・終了コード 1 で終わります。その後、プロセスが 1 つも残らないこと（コンパイラの取消を含む）と、次の開始が残ったセッションを消して正常に終わることを確かめます。
- **公開の後の即時の終了と、既存の回収の契約**: 保たれています。`a_third_interrupt_leaves_at_once_once_the_request_is_published` は次を確かめます。
  - ブレークポイントで止まり、エディタが Stop に従わない状態で、Ctrl+C と `SIGTERM` を送る。2 s 未満に終了コード 130 で終わり、回収の文は出ない。
  - atc の終了の後、ホストとガードがセッションのすべてのプロセス（lldb-dap・プログラムを含む子孫）を 15 s 以内に終わらせ、ゾンビは 0。
  - セッションのディレクトリは 1 つ残る。`atc debugger check` はそのセッションを拒否し、終わったセッションをエディタに渡さない。
  - 次の開始は、残ったセッションを消して正常に終わる（終了コード 0）。

  これは atc を強制終了したときの既存の契約（ホスト・ガード・次の開始の `sweep`）と同じ結果です。

### 3.4 受け入れた制限

CLI のメインスレッドが端末への書き込みで止まっている間は、`follow` が `Published` を受け取れません。そのため、公開の後でも 3 回目で終わりません。1 回目・2 回目は効き、セッションは終わります。書き込みが再開すれば `Published` を受け取り、次の見回りで終わります。`f7aff68` では、監視は公開の後に作られ、メインスレッドに依存しませんでした。利用者はこの違いを受け入れ、解消のための追加の開発はしません。[DBG2_DESIGN.md](DBG2_DESIGN.md) 18.1 と [DBG1_SPEC.md](DBG1_SPEC.md) 12 章に記録しています。

## 4. J-2

- 変更は、準備のクロージャの 2 か所の `at_session.recv().unwrap()` を `go_on(&at_session)`（`recv_timeout(WAIT)`、20 s）に替えただけです。テストが合図を送る順番、`expected`、`Published` と `Reclaiming` の有無、残ったファイルの確認は、R1 の時点と同じです。通常の期待値は弱めていません。
- **変異（`end` が取消の旗を立てない）**: 20.26 s で失敗しました。止まり続けません。
  - セッションのスレッドの 2 回目の待ちが時間切れになって panic し、見張りが失敗の `Completed` を加えます。
  - テストは `NotPrepared(Cancelled)` との比較で失敗し、ハンドルの `Drop` が終わります。
  - テストのプロセスは残りませんでした。R1 では、同じ変異で止まり続けていました。
- **テストが先に失敗した場合**: 準備を進める合図を送る前にテストが失敗するよう、一時的に `assert!` を差し込みました。テストの失敗の後、ハンドルの `Drop`（`force` と `join`）が待ちます。`to_session` はハンドルより後に捨てられるので、送り口は閉じていません。それでも準備のクロージャは 20 s で時間切れになって終わり、テストは 20.06 s で終わりました。
- 通常の実行では 0.46 s 程度で成功しました（5 回）。

## 5. 新しい任意の改善

| 番号 | 内容 | 判断 |
| --- | --- | --- |
| J-4 | 公開の後に、数が 3 を飛ばして 4 以上になる場合の確認がない。`SIGTERM` を 2 回送ると数は 2、4 と進む。`react` の条件を `count == 3` にする変異（M4）は、単体テストでも `check.py` でも検出されない。`check.py` の公開の後の確認も、ちょうど 3 である | コードは `>= 3` で正しく、`f7aff68` の `_ =>` と同じ。製品の安全性に関係しないので必須ではない。単体テストの公開の後の列に `(2, true, Some(Force))`、`(4, true, Some(Leave))` を加えると守れる。このレビューではテストを変えていない |

## 6. 検証

### 6.1 静的な確認とテスト

| 検証 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功（既存の警告 1 件。`settings_store.rs`。変更していないファイル） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告はすべて変更していないファイルの既存のもの（`watch_tui.rs`・`workspace.rs`・`tui/view.rs`・`stress.rs`・`commands/stress.rs`・`settings_store.rs`） |
| `git diff --check` | 成功 |
| `commands::debugger` の単体テスト | 5 件成功（`interrupts_leave_at_once_only_after_the_request_is_published` を含む） |
| `cargo test --locked --all-features --test debugger_cli` | 5 件成功 |
| J-2 の対象（`an_end_on_either_side_of_the_publication_is_not_lost`） | 5 回続けて成功 |
| `check.py` の K-1 の追加 3 件（`cargo build` の後） | 2 回とも成功。`interrupts_while_it_builds_wait_for_the_cancellation` 7.0 s・6.9 s、`a_cancellation_that_cannot_remove_the_session_says_so` 6.6 s・6.5 s、`a_third_interrupt_leaves_at_once_once_the_request_is_published` 3.6 s・3.9 s。ゾンビ 0 |

Rust のテストは、作業用の短い `TMPDIR` で実行しました。

### 6.2 変異テスト

変えた後に関係するテストを実行しました。毎回、控えから元に戻し、`shasum` が変更前と一致することを確かめました。最後に、元のコードで `atc` を作り直してから、`check.py` の 3 件をもう一度成功させています。

| 番号 | 変異 | 結果 |
| --- | --- | --- |
| M1 | K-1 を戻す（`count >= 3` なら公開の前でも `Leave`） | 単体テストが失敗（`Leave` と `Force`）。`interrupts_while_it_builds_wait_for_the_cancellation` が失敗（コンパイラが取り消されず、10 s で時間切れ）。`a_cancellation_that_cannot_remove_the_session_says_so` が失敗（終了コードが 1 でない）。公開の後の確認は成功（動作が変わらないため） |
| M2 | `follow` が `watch.published()` を呼ばない | 単体テストは成功（`react` だけを見るため）。`a_third_interrupt_leaves_at_once_once_the_request_is_published` が失敗（強制終了と回収を待って終わり、130 にならない） |
| M3 | `Leave` の判定を `seen` の比較の後に移す（公開の前に 3 回に達した場合を取りこぼす） | 単体テストが失敗（5 番目の場合で `None`） |
| M4 | `Leave` の条件を `count == 3` にする | **生き残った**（J-4） |
| M5 | J-2: `EndHandle::end` が取消の旗を立てない | `an_end_on_either_side_of_the_publication_is_not_lost` が 20.26 s で失敗し、止まり続けない |
| M6 | J-2: テストが準備を進める前に失敗する | 20.06 s で終わり、`Drop` の `join` も終わる |

### 6.3 NOT RUN と残る問題

| 項目 | 状態 |
| --- | --- |
| Windows のコンパイルとテスト | NOT RUN。この Mac に Windows のターゲットを入れていない。`react` と単体テストは OS に依存しない。後続の CI で確かめる（待っていない） |
| 全体のテスト、Service 全体の再レビュー、`check.py`・`vscode.py` の既存の確認の再実行 | 指示どおり行っていない。既存の割り込みの確認（`a_cancelled_build`・`a_second_interrupt_does_not_wait`・`termination_of_atc_by_signal`・`atc_is_killed_while_it_builds`・`interrupt_while_stopped`）は、実装担当の実行（18.1）だけ |
| R3-1 の実際の認証ダイアログでの検証 | NOT RUN。DBG3 の正式配布の前の必須事項のまま |
| 実際の VS Code での、Stop の直後の `go` の検証 | NOT RUN。DBG3 の正式配布の前の必須事項のまま |
| Windows 実機、Windows の T3-4 | NOT RUN |
| ゾンビを残す 6 件 | NOT RUN（実行していない） |
| Developer mode の変更、OS の再起動、ツールの更新 | 行っていない |
| `REMOVES_AFTER_RESTART = false` | 変えていない |
| J-1・J-3、I-4、R3-4、O-1〜O-3、O-M1、C-8 | 範囲外のまま。J-4 は後続の改善候補 |
| 戻らない `wake` のスレッド、`Drop` が待つこと、通知を読む前に公開した `go`、3.4 の制限 | 既知の設計上の制限のまま |

実行の前後で、デバッガに関係するプロセス（`lldb-dap`・ホスト・ガード・`debugger start`・使い捨てのコンパイラ）とゾンビは 0 でした。

## 7. 判定とコミット

K-1 は R1 の修正案どおりに直っており、要求された性質をすべて満たします。追加のテストは信号の統合や届く順番に頼らず、コンパイラの取消と後片付けを実際に確かめています。J-2 も目的どおりです。新しい必須の修正はないので、R1 の判定を引き継いで **DBG2-2 全体を承認します**。

利用者の承認に従い、DBG2-2 の変更とこのレビューの文書を 1 つのコミットにして、`feat/interactive-debugger` に push しました。コミットメッセージは「feat: expose asynchronous debugger service with snapshots and events」です。Stop・実行の許可の修正は別のコミットにしませんでした。次の理由で、安全に分けられないと判断しました。

- `session.rs` の変更は、`Owner::collect` が入れる `Input::StopNoticed` に依存する。その `owner.rs` は Service の変更（`Owner::look` の切り出しなど）と同じ関数の中で変わっている。
- テスト（`owner_tests.rs`）も両方にまたがる。
- 分けると、作っても試してもいない中間の状態をコミットすることになる。

レビューで変えたのは文書だけです。

- この記録を加えた。
- [DBG2_DESIGN.md](DBG2_DESIGN.md): 冒頭の状態、0 章、11 章、17 章の状態の注記、19 章（この記録の要約）。
- [DBG1_SPEC.md](DBG1_SPEC.md): 冒頭の状態、12 章の Ctrl+C の受け入れた制限。
- [DBG2_2_REVIEW_R1.md](DBG2_2_REVIEW_R1.md) の冒頭の状態、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)、[内部文書の索引](../README.md)。

CI は待っていません。DBG2-3 の正式な完了処理、DBG3、merge、リリースには進みません。
