# DBG1-WC-3B-2: 独立レビュー R1 の記録

開発者向け。2026-12-14 に、DBG1-WC-3B-2（Windows のアダプタホスト `platform/windows/host.rs` と、そのための既存の API の小さな変更）を独立にレビューした結果です。基準は `feat/interactive-debugger` の `e562b761c44717cc04fa22c581a0f720d76c8586`、変更は未コミットでした。設計と承認の条件は [DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) の 0.1（本文に優先）、実装の記録は同 19 章、前の段階のレビューは [DBG1_WC3B1_REVIEW_R1.md](DBG1_WC3B1_REVIEW_R1.md)、現行の契約は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) が正本です。

範囲は今回の変更とその影響だけです。WC-1〜WC-3B-1 で確かめた変わっていない部分は、全面的には見直していません。大規模な反復試験と変異テストは再実行していません（新しい変異は、標準入出力の解放の 3 件だけ）。

根拠は次のように区別します。**[R1]** はこのレビューで実行した結果（作業ツリー、またはリポジトリの外の写し。どれも通常の権限で、自分を kill-on-close の Job に先に入れたスクリプトから、期限を付け、出力をファイルに書いて実行した）、**[コード]** は読解、**[CI]** は GitHub Actions のログ、**[推定]** は未確認の推論です。

## 1. 結論

| 判断 | 結果 |
| --- | --- |
| 総合評価 | **承認。** 起動と終了の順番は、失敗・強制終了・所有者の消失の経路を含めて守られている。許可されないプロセス、記録の前の再開、Job の外のプロセスの実行、子への不要なハンドルの継承、誤った `reclaimed` を生む経路は見つからなかった |
| 必須の修正 | なし（このレビューでは製品コードを変えていない） |
| ホストの起動・終了 | 安全（2〜4 章）。標準入出力が同じハンドルを共有する場合の解放も、写しの回帰テストで 5 通りの組み合わせを確かめた [R1] |
| S-1〜S-4・S-6 | ホスト側の対応はすべて妥当（5 章）。管理者の構成で作られた証明も `reclaimed` は真になり、`result` には証明の検証の有無と期限に間に合ったかが記録されない。読む側の条件を必須の申し送りにした（N-1・N-2） |
| ロックと欠番 | 安全（6 章）。`skipped` と `started` は同じ番号のロックで排他され、欠番の後に遅れたホストが登録・起動することはない |
| macOS の CI の失敗 | **テスト固有の競合**（7 章）。今回の変更とは関係がなく、終わり方の判定と回収に影響しない [コード]。macOS の実機では確かめていない。テストの修正案を示した（コミットには含めない）。CI 全体は成功していない |
| 任意の改善 | 4 件（10 章） |
| コミット | 承認。`feat: implement Windows debugger adapter host` で 1 つにまとめ、通常の push を行う（13 章） |

## 2. ホストの状態遷移と順番

指示の順番を、`serve` から実際に呼ばれる順で確かめました [コード]。

| 必須の順番 | 実装 | 結果 |
| --- | --- | --- |
| `account` の照合 → 番号の取得 | `serve` は `check`（要求・受付・`session.json`・`BootId`・`Account::check`・作業ディレクトリ）を通ってから `take_number` を呼ぶ。`check` の失敗は `?` で戻り、ファイルを作らない | 守られている |
| ロックの取得 → `skipped` の確認 → `started` の公開 | `take_number` がロックを取り、`register` がそのロックの下で `skipped`・`owner.lock`・`SameAccount::admit` を確かめてから `started` を公開する。`register` の失敗は `directory`・`store`・`lock` の順に閉じて戻る | 守られている |
| `started` → 世代の要求 → `ready` → プロセスの作成 | `supervise` は `ask` → `await_ready`（nonce・セッション・アダプタ・世代・`Grant::Job` の名前を照合）→ `check_files` → `Tally::open` → `run_adapter` の順にしか進まない。`ready` を確かめられなければ Job も開かない | 守られている |
| Job の取得 → 台帳の開始 → プロセスの作成 | `Tally::open` が `Binding` の名前で Job を開き、その場で `begin`（制限が作られたとおりで、計数 0）。ホストは Job の名前を自分で選ばず、Job を直接開かない | 守られている |
| 停止状態で作成 → 台帳への登録・記録 → 所有者の確認 → 再開 | `Suspended::create`（`JOB_LIST` で作成と同時に Job に入り、`job.contains` で確かめる）→ `Suspended::process` → `Tally::hold` → `process` の公開 → `owner.lock` → `resume` | 守られている。所有者の確認と再開の間に所有者が消える隙間は残るが、ホストが Job のハンドルを持ち、監視が 50 ms 以内に気づいて Job を終わらせる（設計 8.2 のとおり） |
| 起動の停止 → Job の終了 → 回収の確認 → `result` の公開 → ハンドルの解放 → ロックの解放 | `run_adapter` の後は何も起動しない。`Tally::settle` が封鎖 → 最後の照会 → `Job::end` → 台帳の照合を 1 つの期限で行う。`serve` が `result` を公開し、`tally`・`directory`・`store`・`lock` の順に閉じる | 守られている（panic の巻き戻しの場合は 3 章と O-2） |

終わり方（`end`）は `run_adapter` の監視の結果から、回収（`left`）は `Tally::settle` の結果から、別々に決まります。所有者の消失でも、証明がなければ `reclaimed` は偽です [コード]。

## 3. 途中の失敗・強制終了・所有者の消失

| 場面 | 動作 | 判断 |
| --- | --- | --- |
| 番号の前の失敗 | 何も作らずにエラーで終わる | 安全 |
| 番号の後、`started` の前の失敗・強制終了 | ロックファイルだけが残る。何も起動していない | 安全 |
| `started` の後の通常の失敗（拒否・応答なし・所有者の消失・Job を使えない・入力やソースの不一致・作成・同定・記録・再開・解放・監視の失敗） | すべて `Outcome` になり、`result` に `NotStarted`・`Unwatched` などとして記録する。Job を開いていれば、作成の後の失敗でも `Tally::settle` で終わらせて証明を試みる | `started` の後は `result` を書く、という契約どおり |
| 作成から再開の前までの失敗 | `Suspended` の破棄が `TerminateProcess` で終わらせ、その後に Job も終わらせる。`resume` の失敗も `Suspended` の破棄で終わる | 一度も実行されない |
| ホストの強制終了（どの段階でも） | `result` は残らない。ロックとハンドルは OS が閉じる。作成の後なら、停止中または動いているアダプタは所有者の Job の中にあり、所有者が台帳で証明する（WC-4） | 安全。テスト `a_host_that_is_ended_at_any_stage_leaves_nothing_that_runs` が 9 段階で確かめている |
| `result` の公開の I/O エラー | 公開は一時ファイルから名前を置き換えずに移すので、壊れた `result` は残らない。ハンドルを閉じ、ロックを放してから、エラーで終わる | `reclaimed` と誤認されない（テスト `a_result_that_cannot_be_published_claims_nothing`） |
| panic（今は起こる箇所が見つからない） | 巻き戻しで `result` は残らない。巻き戻しの順番では、ロックがセッションのディレクトリと `Store` のハンドルより先に放される | 回収の安全性には影響しない（`result` がないことは回収の根拠にならない）。仕様 6.3 の「ハンドルを閉じてからロックを放す」が panic のときだけ守られない（O-2） |
| 実行中の所有者の消失 | 監視が気づき（アダプタが先に終わっていれば `Exited`）、Job を終わらせ、自分の台帳で証明して記録する | 終わり方（`Stopped { OwnerGone }`）と回収（証明の有無）が別に記録される |

**「`started` の後に `result` を書く」の範囲。** 通常のエラーは、何も起動しなかった場合も含めて、すべて `result` に記録されます。書けないのは、強制終了・`result` の公開の I/O エラー・panic の 3 つで、どれも `result` がない状態になります。`result` がないことは「回収を確かめていない」ことを意味し、所有者の台帳（WC-4）か、次の atc の判定（WC-3B-3）が扱います。`INVARIANTS.md` と仕様 15.10 の「必ず」「何が起きても」は、この区別が分かるように改めました（11 章）。`host.rs` の冒頭の説明（"records a result whatever happens"）も同じ意味ですが、製品コードは変えていません（O-2）。

## 4. 子の起動・ハンドル・unsafe

| 確認事項 | 結果 |
| --- | --- |
| 許可されていないプロセス | 起動するのは `Adapter::program` の 1 つだけで、`ready` を確かめた後だけ。`std::process::Command` は使わない [コード] |
| Job の外での実行 | `PROC_THREAD_ATTRIBUTE_JOB_LIST` で作成と同時に Job に入り、`job.contains` で確かめる。入っていなければ `Suspended` の破棄で終わらせる（WC-2 のまま）[コード] |
| 子への継承 | 子に渡るのは `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` の 3 つだけ。標準入出力はそれぞれ別に複製するので、同じハンドルを共有していても一覧に同じ値は並ばない。Job・ロック・セッションのディレクトリ・台帳の一員・`NUL` のハンドルは継承できない [コード] |
| 早く閉じすぎるハンドル | `Launch` が借りた標準入出力は作成の後に使われない。台帳（Job と一員）は `result` の公開の後まで保持される [コード] |
| 無期限の待機 | `ready` は 10 s、`FileLock::create` は 1 s、`skip` は待たない、終了処理は 1 つの期限（10 s）。監視（`watch`）はアダプタの終了か所有者の消失まで続くが、これは仕様（50 ms ごとに所有者を見る）。標準入出力の `CloseHandle` は、ほかのスレッドが読み書きしていないので止まらない [コード] |
| `Launch`・`Program` の `Debug` | 変数の名前だけを表示する。`Granted` の `Debug` も変数の値を含まない [コード] |

### 4.1 標準入出力が同じハンドルを共有する場合

`release_standard_streams` は、解放の前に 3 つの値を読み、ほかの流れがまだ使う値を閉じません。入力と出力が同じなら入力では閉じず、出力の番で 1 回だけ閉じます。比べるのは置き換える前の値だけなので、閉じた値の番号が後の `NUL` の複製に使い直されても、判定は変わりません [コード]。

実装担当が未テストと報告していたので、写しに回帰テストを加えて確かめました（付録 A）。別のプロセスで、3 つの標準の流れに一時ファイルのハンドルを共有のしかたを変えて割り当て、**厳密なハンドルの確認**（`ProcessStrictHandleCheckPolicy`。閉じたハンドルを閉じると例外で終わる）を有効にしてから `release_standard_streams` を呼びます。新しい入力と出力が別々の `NUL` であること、標準エラーが変わらないこと、ハンドル数が「新しい 2 つ − 使われなくなった古い値の数」だけ変わること、使われている古い値が開いたままであることを確かめます。

| 確認 | 結果 |
| --- | --- |
| 共有なし・入力と出力・入力とエラー・出力とエラー・3 つとも同じ | [R1] 5 通りとも成功（ホストのテスト 14 件がすべて成功） |
| 変異 A: 共有していても閉じる | [R1] 検出（入力と出力の共有で、2 回目の `CloseHandle` が例外 `0xC0000008`） |
| 変異 B: 入力の判定で出力との共有を見ない | [R1] 検出（同じ例外） |
| 変異 C: 何も閉じない | [R1] 検出（ハンドル数が 2 多い） |

最初の実行では、テスト自身が「新しい出力の値が古い値のどれかと同じ」を誤りとして数え、共有なしの場合に失敗しました [R1]。入力を閉じた直後の複製が、その番号を使い直したためで、製品の誤りではありません。テストはファイルの種類（`NUL` か）で見分けるように直しました。

二重の `CloseHandle`・必要なハンドルの早い解放・継承の漏れ・無期限の待機は見つかりませんでした。

## 5. S-1〜S-4・S-6

| 番号 | 確認 | 結果 |
| --- | --- | --- |
| S-1 | `TokenRestrictedSids` を `information`（揃えたバッファ）で読み、`GroupCount` で判定する。読めなければ `Account::of_token` が失敗し、`Account::check` が `Unreadable` で拒否する。ホストでは番号の前に拒否される | 妥当 [コード]。変異 M17 の検出は実装担当の報告による |
| S-2 | `SameAccount` は `SameAccount::admit(session, adapter, …)` だけが作り、セッションと番号を持つ。`Binding::admits` が `Ledger::watch`・`Tally::open`・`Tally::begin`・`settle` で照合する。`settle` は照合を受け取らない。ホストは自分の番号で、自分で読んだ `account` を照合する | 妥当 [コード]。所有者側（`started` の `account` との照合）は WC-4 |
| S-3 | `Tally::open` が `binding.job()`（`job_name(session, adapter)`）で開き、その場で `begin` する。`begin` は非公開で、制限（`KILL_ON_JOB_CLOSE` だけ）と計数 0 を確かめる | 妥当 [コード] |
| S-4 | `Proof` は `Binding`（セッション・番号・`started` の nonce・世代・`boot`）の写しを持ち、`Copy` を持たない。`host::left` は `Settlement` を値で受け取り、証明者がホストで `Binding` が一致する場合だけ `reclaimed` を真にする。`result` の同一性の項目はホスト自身の文脈から書く | 妥当 [コード]。別のセッション・番号・世代・nonce・`boot` の証明と、所有者の証明は記録されない（テスト `only_a_proof_of_its_own_job_is_recorded`） |
| S-6 | ホストは終了処理の始めに期限を 1 つ作り、`Tally::settle` → `Job::end` → 台帳の照合が残りを使う。証明は期限に間に合ったか（`is_in_time`）を持つ | 妥当 [コード]。ホストは期限を過ぎた証明でも `reclaimed` を真にする（物理的な終了の記録）。`result` には間に合ったかが記録されないので、期限のある許可に `result` を使わない（N-2） |

**別のセッションや世代の証明の流用。** 台帳を作る時点（`Binding::admits`）と記録する時点（`left`）の両方で照合され、流用できません [コード]。

**管理者の構成の証明。** `host::left` は `Proof::is_verified` を見ず、管理者どうしの構成（`Support::Elevated`、実環境で未検証）でも `reclaimed` を真にします。`HostResult` には `account` があるので、読む側は構成を判定できます。今は Windows でホストの `result` を読む経路がないので、検証済みとして扱われる経路はありません。ただし、共通の所有者のコード（`owner.rs` の `adapter_standing`）は、ホストの `result` の `left.reclaimed` をそのまま回収の根拠にします（macOS の動作）。WC-4 でこれを Windows で有効にすると、承認済みの案 1（所有者が生きている間は、ホストの `result` を回収の根拠にしない）と S-9 に反します。必須の申し送り N-1 にしました。

## 6. ロックと欠番（`host::skip` とホストの登録）

| 確認事項 | 結果 |
| --- | --- |
| `skipped` と `started` の排他 | `skip` は番号のロックを排他で取った下で `started` を見て `skipped` を公開する。ホストは同じロックを持ったまま `skipped` を見て `started` を公開する。`contains` はどんな種類の項目でも「ある」とするので、どちらも安全側 [コード] |
| 作成とロックの間の隙間 | ホストがロックファイルを作ってからロックを取るまでに `skip` がロックを取れば、`skipped` が公開され、ホストは取り直しの後にそれを見て何も公開せずに終わる。`skip` が 1 s を超えてロックを持てば、ホストは `WouldBlock` で失敗する（番号は欠番） [コード] |
| 一時的に止まっていたホスト | ロックを持ったまま止まっていれば `skip` は `Held` を返し、欠番にできない。ロックの前に止まっていれば、欠番の確定の後に `skipped` を見て終わる。取り直しの期限を過ぎていれば失敗する。どの場合も登録・起動しない [コード]（テスト `a_number_that_the_owner_gave_up_is_never_registered`） |
| 番号の再利用 | 番号は `create_new` のロックファイルで決まり、欠番・失敗した番号のファイルは残るので、使い直されない [コード] |
| ロック・`skipped` の読み取り・公開の失敗 | ホスト: ロックの失敗は番号を残して失敗、`skipped` を読めなければ登録しない、`owner.lock` が持たれていなければ登録しない。`skip`: ロックを取れなければ `Held`、`started` を読めなければエラー、公開の失敗はエラー（欠番にしていない）[コード] |
| 既存の `started`・許可済みのアダプタ | `started` があれば `Registered` で、欠番にしない。許可は `started` の後にしか生まれないので、許可済みのアダプタは必ず `started` を持つ [コード] |

WC-4 の所有者側の条件は 9 章の N-3 にまとめました。

## 7. macOS の CI の失敗（Run 49107682667）

| 確認事項 | 結果 |
| --- | --- |
| 失敗の内容 | [CI] `debugger::owner::tests::a_program_that_ends_with_its_host_shows_no_exit_code` の `owner_tests.rs:119:14`（`notice_about` の公開の `unwrap`）で、`status/.<token>.tmp` から `status/2.json` への rename が `NotFound`。成功 2620、失敗 1 |
| 何が起きたか | [コード] テストは `drop(host)`（ホストのロックを放す。`result` はない）の後に、エディタの通知 `Exited { exit_code: 9 }`（1.json）と `Disconnecting`（2.json）を公開する。所有者は 20 ms ごとにロックを見ており、`Restarts::WithinAdapter` ではアダプタの終わりがセッションの終わりなので、`HostLost` と判定して `finish` → `remove_session` でセッションのディレクトリを消す。2.json の一時ファイルを作ってから rename するまでの間に消されると、この失敗になる。CI の macOS のランナーでテストのスレッドが待たされれば起こり得る [推定。実機では再現していない] |
| 今回の変更との関係 | なし。失敗した実行は WC-3B-2 の前の `e562b76`。macOS で動くコードは、macOS の CI が成功した `3e26265`（Run 49049813616）・`dad5e77`（Run 49081358822 の macOS のジョブ）と同じ（その間の Windows 以外の変更は `platform.rs` の `cfg(windows)` の再公開だけ）[コード・CI]。このテストは `00dfd4a`（DBG1 R2）からある。WC-3B-2 も macOS の所有者のコードを変えていない |
| 製品の安全性・終わり方の判定 | 影響しない [コード]。所有者は 1 回の確認で通知を先に読み、アダプタのロックを後で見る。通知は `drop(host)` の後に書かれるので、読まれた時点でロックは空いており、ホストの消失は通知より先に処理される（DBG1 R2 の修正）。macOS の `judge_end` は `recorded` だけで決まり、`Disconnecting` で変わらない。回収も影響しない。セッションの終わりの後に書かれた通知が書けないのは、仕様どおりの動作 |
| 分類 | **テスト固有の競合。** テストが、所有者にセッションを終わらせる操作の後も、セッションのディレクトリが残っていることを前提にしている |

**修正案（このコミットには含めない。macOS で確かめる必要がある）。** 期待値は変えずに、テストの前提だけを製品の契約に合わせます。ホストが消えた後の通知は、セッションの終わりより遅れて届くことがあり、そのときエディタは書けません。

1. `Fixture` に「遅れた通知」を書くメソッドを加える。公開が `NotFound` で失敗したら、セッションのディレクトリ（`<base>/atc/debugger/sessions/<id>`）がもうないことを `assert` してから、書けなかったことを返す。`NotFound` 以外のエラーと、ディレクトリが残っているのに失敗した場合は、今までどおり失敗にする。
2. このテストの 2 つの通知に使う。`completion.reason == EndReason::HostLost` と `completion.reclaim == Reclaim::Reclaimed` の確認はそのまま残す。書けた回数を数え、10 回のうち少なくとも 1 回は通知が書けたことも確かめれば、R2 の競合（ホストの消失と終了の通知が同じ確認で読まれる）を試す意味も保てる [推定。時間の分布は macOS で確かめる]。

この修正が入るまで、macOS の CI はこのテストでときどき失敗し得ます。**CI 全体が成功したとは扱いません。** 必要な対応: 上の修正を macOS で確かめてから入れる（WC-3B-3 と別の小さなコミットでよい）。それまでは、macOS のジョブがこのテストだけで失敗した場合に、ほかに失敗がないことをログで確かめる。

## 8. テストと検証

| 検証 | 結果 |
| --- | --- |
| `platform::windows` のテスト（作業ツリー） | [R1] 成功 116、失敗 0、無視 11（1 回） |
| 写しの回帰テスト（付録 A）と `host` のテスト | [R1] 成功 14（既存 13 と新しい 1）、無視 3。変異 3 件をすべて検出（4.1） |
| `cargo fmt --all -- --check`・`git diff --check` | [R1] 成功 |
| `cargo check --locked --all-features`・`cargo clippy --locked --all-targets --all-features` | [R1] 成功。警告は変更していないファイル（`watch_tui.rs`・`stress.rs`・`commands/stress.rs`・`tui/view.rs`・`workspace.rs`）の既存のものだけ |
| 実装担当の報告（追加 22 件、`platform::windows` 116 件を 3 回、変異 18 件の検出、結合テスト、macOS 向けの型検査） | 再実行していない。上の作業ツリーの 116 件は報告と一致した |
| 後始末 | 起動したプロセスはすべて Job とともに終わった。写しの `host.rs` は作業ツリーと同じ内容に戻したことをハッシュで確かめた |

**Watch のテストとの関係。** 実装担当の全体の実行で失敗した Watch・TUI のテストは、以前から基準のコミットで記録されている不安定なものです。今回変わった部品のうち Windows の `FileLock::create` を製品で使うのはホストだけで、ホストはまだどの製品の経路からも呼ばれず、Watch・TUI はデバッガのコードを使いません [コード]。20 分以上終わらなかった `saves_in_a_contest_with_broken_samples_are_not_run_until_repaired` も、子プロセスを起動せず、デバッガのコードを使いません。今回の変更に関係する証拠はなく、**原因は未確定のまま**です（調べていない）。

## 9. 後続段階への申し送り

以前からの申し送り（R2-1、0.1 の条件、S-5・S-7・S-8・S-9、`BootId` による自動の削除を実環境の確認まで有効にしない、知らない版を `boot` だけで削除しない、`reclaimed.json` と `result` の厳密な照合、WE の通知の修正を公開の条件とする、設計書 19.9 の項目）は変えません。このレビューで加えるもの:

| 番号 | 段階 | 事項 |
| --- | --- | --- |
| N-1（必須） | WC-3B-3・WC-4 | 共通の所有者のコード（`owner.rs` の `adapter_standing`）は、ホストの `result` の `left.reclaimed` をそのまま回収の根拠にする。Windows では、所有者が生きている間はこれを使わず、所有者の台帳（`Watched`）の証明だけを根拠にする（案 1）。所有者が消えた後に次の atc がホストの `result` を受け入れる条件（設計書 19.9）には、`HostResult` の `account` から求めた構成が通常の権限（`Support::Ordinary`）であることを加え、管理者どうしの構成の `reclaimed` を検証済みとして扱わない（S-9） |
| N-2（必須） | WC-3B-3・WC-4 | `HostResult` には、証明が期限に間に合ったかが記録されない。期限のある許可（Restart の 5 s など）に、ホストの `result` を使わない（S-6） |
| N-3（必須） | WC-4 | `host::skip` は、ロックファイルがある番号にだけ使う（ないときの `NotFound` を欠番と扱わない）。`Held` なら待ち、`Registered` なら `started` を読み、エラーなら欠番にしない。所有者は終わるとき、自分のロックを放してからアダプタのロックを見る（`register` がこの順番を前提にしている）。`skip` をホストの消失の確定として使わない |
| N-4 | WC-3B-3 | `result` がないことの原因（強制終了・`result` の公開の I/O エラー・panic）は区別できない。どれも「回収を確かめていない」として扱う |
| N-5 | WD・WF | 実際のエディタが標準入出力に同じハンドル（たとえば双方向のパイプ）を渡す場合の、作成と解放と終わりの伝わり方を実環境で確かめる（写しの回帰テストは関数の単位だけ） |

WC-3B-3・WC-4・WD・WE・WF への、設計書 19.9 の申し送りはそのまま有効です。

## 10. 任意の改善

| 番号 | 事項 |
| --- | --- |
| O-1 | 付録 A の回帰テスト（標準入出力の共有）を製品のテストに取り込む |
| O-2 | `serve` が panic で巻き戻るとき、ロックがセッションのディレクトリと `Store` より先に放される。panic の起こる箇所は見つかっておらず、プロセスはすぐ終わるので、影響はセッションの削除の再試行（WC-3B-3）が吸収する見込み [推定]。直すなら、ロックを最後に放す型にまとめる。あわせて `host.rs` の冒頭の "records a result whatever happens" を、強制終了・公開の失敗・panic を除くと書き改める |
| O-3 | `HostResult` に、証明の構成（`Support`）と期限に間に合ったかを記録する。N-1・N-2 の判定を読む側で組み立て直さずに済む |
| O-4 | `Tally::open` が Job を開いた後に断った場合（制限が違う・先に一員がいる）も、`result` の理由は「Job を開かなかった」になる。`reclaimed` は偽で安全側だが、理由の文言は実際と少し違う |

## 11. 文書

実装の記録（設計書 19 章）が、コードとテストの結果に合うことを確かめました。このレビューで直した文書:

- `INVARIANTS.md`: 「`started` の後は必ず `result` を書き」を、通常のエラーでは必ず書くこと、強制終了・公開の I/O エラー・panic では書けず、`result` がないことは回収の根拠にならないことに改めた。
- `DBG1_WINDOWS_SPEC.md`: 冒頭・15 章の表・15.10 の状態を「レビュー待ち」から「R1 で承認」に改め、15.10 の「何が起きても」を同じ区別に改めた。
- `DBG1_WC3_DESIGN.md`: 冒頭と 19 章に、このレビューの結果と申し送りへの参照を加えた（19.11）。
- `DEVELOPMENT_ROADMAP.md`、内部文書の索引: WC-3B-2 を「レビュー待ち」から「R1 で承認」に改め、このレビューの記録を索引に加えた。

## 12. 実施していないもの（NOT RUN）

- macOS の実機での確認（7 章の競合の再現と修正案）。macOS 向けの型検査の再実行（実装担当の結果による。macOS に見える変更は `Grant::Job` と `owner_tests.rs` の腕 1 つだけで、macOS の起動フック `lldb_launch.py` は `files` 以外の種類を拒否する [コード]）。
- 全体のテスト・結合テスト・全面の変異テスト・`platform::windows` の反復の再実行、200 世代の資源試験。
- 管理者として動かした所有者・ホスト（承認なしに行わない）。昇格したランナーでの CI は push の後に走るが、結果は待たない。
- GDB・VS Code での実行、実際のエディタが同じハンドルを渡す場合、OS の再起動・休止状態。
- Watch のテストが終わらなかった原因の調査。
- CI の完了の確認（待たない、ポーリングしない）。

## 13. コミット

必須の修正がないので、ユーザーの承認の条件に従い、作業ツリーの変更（実装・テスト・実装の記録・関連する文書）と、このレビューの記録と文書の訂正を、1 つのコミット `feat: implement Windows debugger adapter host` にまとめ、通常の push を行います。CI の完了は待ちません。WC-3B-3 への着手、master への merge、force push、リリース、GDB・VS Code の実機での検証、管理者権限での実行、OS の設定の変更は行いません。写しの回帰テスト（付録 A）と macOS のテストの修正案は、このコミットに含めません。

## 付録 A. 写しで加えた回帰テスト（製品には加えていない）

`src/debugger/platform/windows/host/tests.rs` の末尾に加えたもの。`release_standard_streams` と、`host.rs` が取り込む `File`・`GetStdHandle`・`SetStdHandle`・`STD_*_HANDLE` を `use super::*` で使います。

```rust
// R1 of DBG1-WC-3B-2: standard streams that share a handle.
const ALIAS: &str = "ATC_TEST_HOST_ALIAS";
const ALIAS_REPORT: &str = "ATC_TEST_HOST_ALIAS_REPORT";

/// Gives this process standard streams that share handles as `ALIAS` says, with strict handle
/// checks (closing a closed handle raises an exception), lets go of them as a host does, and writes
/// what it found to `ALIAS_REPORT`.
#[test]
#[ignore = "launched as a child process by host tests"]
fn aliased_streams_helper() {
    use std::os::windows::io::IntoRawHandle as _;
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, GetFileType};
    use windows_sys::Win32::System::SystemServices::{
        PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY, PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY_0,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessHandleCount, ProcessStrictHandleCheckPolicy,
        SetProcessMitigationPolicy,
    };

    let case = std::env::var(ALIAS).unwrap();
    let report = PathBuf::from(std::env::var(ALIAS_REPORT).unwrap());
    let directory = report.parent().unwrap().to_path_buf();
    let open = |name: &str| -> HANDLE {
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(format!("{case}.{name}")))
            .unwrap()
            .into_raw_handle()
    };
    let (a, b, c) = (open("a"), open("b"), open("c"));
    let [input, output, error] = match case.as_str() {
        "none" => [a, b, c],
        "io" => [a, a, c],
        "ie" => [a, b, a],
        "oe" => [b, a, a],
        "ioe" => [a, a, a],
        other => panic!("{other}"),
    };
    let count = || {
        let mut count = 0;
        // SAFETY: plain system call with a valid output.
        assert_ne!(
            unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) },
            0
        );
        count
    };
    let strict = PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY {
        Anonymous: PROCESS_MITIGATION_STRICT_HANDLE_CHECK_POLICY_0 { Flags: 0b11 },
    };
    // SAFETY: plain system calls with open handles and a valid input.
    unsafe {
        assert_ne!(SetStdHandle(STD_INPUT_HANDLE, input), 0);
        assert_ne!(SetStdHandle(STD_OUTPUT_HANDLE, output), 0);
        assert_ne!(SetStdHandle(STD_ERROR_HANDLE, error), 0);
        assert_ne!(
            SetProcessMitigationPolicy(
                ProcessStrictHandleCheckPolicy,
                (&raw const strict).cast(),
                size_of_val(&strict),
            ),
            0,
            "{}",
            io::Error::last_os_error()
        );
    }
    let before = count();
    let released = release_standard_streams();
    let after = count();

    let mut problems = Vec::new();
    if let Err(error) = released {
        problems.push(format!("not released: {error}"));
    }
    // SAFETY: plain system calls.
    let (new_input, new_output, new_error) = unsafe {
        (
            GetStdHandle(STD_INPUT_HANDLE),
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        )
    };
    // A closed old handle's number can come back for a new one, so the kind of file tells them
    // apart: the old ones are files on disk, the new ones `NUL`.
    for (name, handle) in [("input", new_input), ("output", new_output)] {
        // SAFETY: an open handle.
        if unsafe { GetFileType(handle) } != FILE_TYPE_CHAR {
            problems.push(format!("the {name} is not NUL"));
        }
    }
    if new_input == new_output {
        problems.push("the input and the output got one handle".into());
    }
    if new_error != error {
        problems.push("the standard error changed".into());
    }
    // Exactly the old handles that no stream uses any more are closed, each once.
    let mut gone: Vec<HANDLE> = [input, output]
        .into_iter()
        .filter(|handle| *handle != error)
        .collect();
    gone.dedup();
    let expected = before + 2 - gone.len() as u32;
    if after != expected {
        problems.push(format!(
            "{before} handles before, {after} after, {expected} expected"
        ));
    }
    for handle in [a, b, c].into_iter().filter(|handle| !gone.contains(handle)) {
        let mut flags = 0;
        // SAFETY: a handle that must still be open; strict checks raise if it is not.
        if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
            problems.push("a handle that a stream uses was closed".into());
        }
    }
    let text = if problems.is_empty() {
        "ok".to_owned()
    } else {
        problems.join("\n")
    };
    std::fs::write(&report, text).unwrap();
}

/// Standard streams that share a handle: the host closes each old handle once, and none that a
/// stream still uses. Each case runs in its own process with strict handle checks.
#[test]
fn standard_streams_that_share_a_handle_are_let_go_of_once() {
    let temp = tempfile::tempdir().unwrap();
    for case in ["none", "io", "ie", "oe", "ioe"] {
        let report = temp.path().join(format!("{case}.report"));
        let mut child = Helper::command(module_path!(), "aliased_streams_helper")
            .arg("--test-threads=1")
            .env(ALIAS, case)
            .env(ALIAS_REPORT, &report)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut status = None;
        assert!(
            wait_until(LIMIT, || {
                status = child.try_wait().unwrap();
                status.is_some()
            }),
            "{case}: the helper did not end"
        );
        let status = status.unwrap();
        let found = std::fs::read_to_string(&report).unwrap_or_else(|error| error.to_string());
        assert!(status.success(), "{case}: {status:?} {found}");
        assert_eq!(found, "ok", "{case}");
    }
}
```

製品に取り込むときは、`cargo fmt` を通し、ヘルパーが期限までに終わらなかった場合に子を終わらせる処理を加えてください（写しでは、テストを入れた Job が終わらせていた）。
