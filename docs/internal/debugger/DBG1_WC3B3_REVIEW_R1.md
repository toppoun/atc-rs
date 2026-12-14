# DBG1-WC-3B-3: 独立レビュー R1 の記録

開発者向け。2026-12-14 に、DBG1-WC-3B-3（Windows の回収の判定・永続的な証明・終わり方の判定・削除・パイプの期限付きの終了。`platform/windows/reclaim.rs` と、`pipe.rs`・`store.rs`・`host.rs` などの変更）を独立にレビューした結果です。基準は `feat/interactive-debugger` の `4b1f3aae90dc4383546b33e0790c3e0131452f0c`、変更は未コミットでした。設計と承認の条件は [DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) の 0.1（本文に優先）、実装の記録は同 20 章、前の段階のレビューは [DBG1_WC3B1_REVIEW_R1.md](DBG1_WC3B1_REVIEW_R1.md) と [DBG1_WC3B2_REVIEW_R1.md](DBG1_WC3B2_REVIEW_R1.md)、現行の契約は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) が正本です。

範囲は今回の変更とその影響だけです。WC-1〜WC-3B-2 で確かめた低レイヤーの基盤（Job・spawn・台帳の内部）は、全面的には見直していません。変異テストは再実行していません（M18 だけ、検出の仕方を読んで確かめた）。

根拠は次のように区別します。**[R1]** はこのレビューで実行した結果（どれも通常の権限で、自分を kill-on-close の Job に先に入れたスクリプトから、期限を付け、出力をファイルに書いて実行した）、**[模擬]** はリポジトリの外の写しで `Account` の読み取りだけを「管理者として昇格している」に変えて実行した結果、**[コード]** は読解、**[CI]** は GitHub Actions のログ、**[推定]** は未確認の推論です。

## 1. 結論

| 判断 | 結果 |
| --- | --- |
| 総合評価 | **承認。** 誤った回収済み、ホストの記録による所有者の証明の代替、ホストがロックを持つ間の回収済み、期限を過ぎた証明による許可、停止の確認の前の削除、未知の版・読めない記録の削除、取消の失敗の後の早すぎる解放を生む経路は見つからなかった（3〜6 章） |
| 製品の必須の修正 | **なし**（このレビューでは製品コードを変えていない） |
| 前回の Windows の CI の失敗 | **テストの前提の問題**（2 章）。CI の runner では、テストのプロセスの `SeDebugPrivilege` が有効で、後から起動したホストがそれを受け継ぎ、権利を外した一員を開けた。ホストの証明は正しい（一員の終わりを実際に見た）。テストの修正 T-1 |
| CI で失敗する新しいテスト | 今回の新しいテストと拡張したテストのうち **11 件が、昇格して動く CI の runner で失敗する**（[模擬] で確認。2.3）。製品は管理者の構成の証明を設計どおりに拒否しており、テストが通常の権限を前提にしていた。テストの修正 T-2 |
| WC-4 への新しい必須の申し送り | C-9（Restart のあったセッションの `reclaimed.json`。8 章）。製品の安全性には影響しない（安全側に失敗する）が、そのままでは Restart のあったセッションが削除されない |
| 任意の改善 | 5 件（9 章） |
| コミット | 承認。実装の `feat: implement Windows debugger recovery and cleanup` と、テストの修正（T-1・T-2）の別のコミットに分けて、通常の push を行う（12 章） |

## 2. 前回の Windows の CI の失敗（Run 49229799288）

### 2.1 事実

- 失敗したのは `4b1f3aa` の `host::tests::a_host_that_cannot_prove_the_end_records_why` だけで、`host/tests.rs:1053` の `assert!(!left.reclaimed)` [CI]。単体テストは 2711 件成功、1 件失敗。macOS とメタデータの検証は成功。
- このテストは、ホストを起動した後で、Job に入れた停止中の一員の権利を誰にも与えない形に変え（`restrict(…, None)`）、ホストがその一員を開けないので回収を証明できないことを確かめる。テストのプロセスは `give_up_debugging_others()` を呼んでいなかった [コード]。
- 同じ種類の Job・台帳・プロセスのテストは、隠す前に `give_up_debugging_others()` を呼び、CI で成功している [コード・CI]。

### 2.2 原因と判断

| 確認事項 | 結果 |
| --- | --- |
| ホストは一員を開けない、という前提 | **CI では成り立っていなかった** [推定。runner での直接の確認はない]。台帳は、`TotalProcesses` が数えた一員をすべて保持して終わりを確かめたときだけ証明を作る（WC-3B-1）。権利のない一員は、`SeDebugPrivilege` が有効でなければ開けない。CI のホストが証明を作ったことは、ホストがその一員を開けたことを意味し、そのための権利は有効な `SeDebugPrivilege` のほかにない（所有者の暗黙の権利は `READ_CONTROL`・`WRITE_DAC` だけで、台帳は使わない） |
| 別のプロセスであるホストの権限 | ホストは作られた時点のテストのプロセスのトークンの写しを受け取る。有効な特権は有効のまま受け継がれる。`give_up_debugging_others()` は自分のプロセスのトークンだけを変えるので、**ホストを起動する前に**呼ばなければならない。テストは呼んでいなかった。`host` の単体テストは名前の順で `job`・`ledger` のテストより先に走り得て、それらが呼ぶ前にホストが起動した [推定] |
| 製品の問題か | **いいえ。** 権限が多いことは、見える一員を増やすだけで、誤った証明は生まない。ホストは一員の終わりを実際に確かめている。`SeDebugPrivilege` は通常の権限のトークンにはなく、昇格した構成（`Support::Elevated`、未検証）は回収の根拠としてどこでも拒否される（S-9）。製品の契約は変えない |
| 管理者の環境でも検証対象の条件が成り立つか | 修正の後は、ホストの起動の前にテストのプロセスが特権を手放すので、ホストもそれを持たない。特権は無効のまま受け継がれ、ホストは有効にしない（製品のコードに `AdjustTokenPrivileges` はない [コード]）。ほかのテストで、この特権を必要とするものはない |

**T-1（テストの修正）**: `a_host_that_cannot_prove_the_end_records_why` の最初で、ホストを起動する前に `give_up_debugging_others()` を呼ぶ。期待値は変えていない。管理者の権限での実行は行っていないので、CI の次の結果で確かめる（NOT RUN）。

### 2.3 同じ原因で失敗する新しいテスト（T-2）

CI の runner は昇格した管理者として動きます（WC-1 の R1 で確かめた。`account` のテストの説明も同じ）。今回の変更は、管理者どうしの構成の証明（`Support::Elevated`）を、`replace`・`Reclaimed`・ホストの `result` のどれでも受け入れません（S-9）。ところが新しいテストの多くが、セッションの `account` に今のプロセスの `Account::current()` を使い、証明が受け入れられることを期待していました。

[模擬]: 写しで `Account::of_token` だけを「整合性 0x3000・昇格・所有者 `S-1-5-32-544`」に変えて、`platform::windows` と `store` のテストを実行した。

| 実行 | 結果 |
| --- | --- |
| 修正の前 | 成功 137、失敗 13。うち 2 件（`account` のテスト）は、模擬で本物のトークンと値が食い違うための模擬の副作用（基準のコミットは CI で成功している）。残る **11 件**は今回の変更のテスト: `host` の 3 件（`a_host_starts_its_adapter_in_order_and_records_how_it_ended`、`only_a_proof_of_its_own_job_is_recorded`、`the_end_of_the_owner_ends_the_adapter_and_the_host_proves_it`）と `reclaim` の 8 件。どれも「管理者の構成は検証されていない」という製品の拒否による |
| T-2 の後 | 成功 148、失敗 2（模擬の副作用の 2 件だけ） |

**T-2（テストの修正）**:

- `reclaim` のテストの `account()` は、今のプロセスの `Account` を通常の権限の構成（整合性 0x2000、昇格なし、所有者は利用者）に直したものを返す。ここでは記録はただのデータで、テストは必要な構成を自分で作る。通常の権限の環境では今までと同じ値で、「管理者どうし」の場合は従来どおり `elevated()` で作って拒否を確かめる。
- `host` のテストの `HostProof::support` の期待値を、ホストが実際に動いた構成（`fixture.account.support()`、`account.support()`）にした。通常の権限では今までと同じく `Standard` を求める。
- `the_end_of_the_owner_ends_the_adapter_and_the_host_proves_it` は、通常の権限なら今までどおり次の atc が停止済みと判定して消すことを、昇格した構成なら「昇格して動いた」として回収未確認（`Restart`）になり消さないことを、それぞれ厳密に確かめる。昇格した CI では、実物のホストの記録が S-9 で拒否されることを確かめる形になる。

期待値を緩めたものはありません。どちらの構成でも、結果は 1 つに決まっています。

## 3. 回収の証明の安全性（`reclaim.rs`）

### 3.1 所有者が生きている間

| 確認事項 | 結果 [コード] |
| --- | --- |
| 所有者自身の台帳の証明だけを根拠にする | `end_generation` は `HostResult` を受け取らない。`EndOfJob::Proved` は、証明者が `Owner` で、`Binding` が監視している Job のものと一致する場合だけ。それ以外の証明は `Unproven` |
| ホストがロックを持つ間は回収済みにしない | ホストのロックが空くのを待ち（5 s と期限の残りの短いほう）、空かなければ Job を封鎖して終了を命じたうえで `HostRuns`。照会に失敗すれば `Unproven`。どちらも `replace` が拒否する。空いた後の `settle` の `nobody_starts` は、ホストのロックが空いていることの実際の確認（S-5） |
| 旧 `host_proved_end` の経路を Windows で誤用できない | `host_proved_end` は macOS にだけあり、`owner.rs` は macOS でだけコンパイルされる（`debugger.rs` の `cfg`）。Windows で `owner.rs` を有効にすると、`reclaim` の関数に置き換えるまでコンパイルできない。macOS の動作は同じ（`left.reclaimed` をそのまま読む。`EndEvidence::editor` は `None` で、`judge_end` は記録を返すだけ） |

### 3.2 所有者が消えた後（ホストの `result` の受け入れ）

`host_proved` は次をすべて求めます [コード]。テストは各項目を 1 つずつ崩して拒否を確かめています。

| 条件 | 実装 |
| --- | --- |
| 同一性 | `session`・`adapter`・`nonce`（`started` のもの）・`generation`（許可した世代）・`job`（`job_name` と許可の名前の両方）・`boot`・`account`（`result` と `started` の両方がセッションのもの） |
| 許可との対応 | 判定の対象は、矛盾のない記録から求めた許可の集合（`permissions`）のアダプタだけ。許可は `Grant::Job` でなければ Job の名前が合わず拒否される |
| 証明の存在と構成 | `left.reclaimed` が真、`proof` があり、記録の構成と `proof.support` の両方が `Standard`、`running`・`unclear` が空 |
| ロックの解放 | `by_records` が先に、`owner.lock`・`files.lock`・`build.lock`・すべてのアダプタのロックが持たれていない（照会できる）ことを求める。アダプタのロックの状態は `result` より先に読む（ホストは `result` の公開の後にロックを放す） |
| 欠損・破損・不一致 | 読めない記録は `Found::Unreadable`（ないこととは区別）で、どれも回収未確認。`result` がないことは原因によらず回収未確認（N-4） |
| 期限のある許可に使わない | `result` を受け取るのは `examine` だけで、`replace` は `EndOfJob`（所有者の証明）しか受け取らない（N-2）。`inTime` は見ない（期限のあるものは何も載らない） |

### 3.3 `Grants`・`Reclaimed`

| 確認事項 | 結果 [コード] |
| --- | --- |
| 締め切り後にだけ確定する | `Reclaimed::new` は `Closed` しか受け取らず、`Closed` は `Grants::close` だけが作る |
| 許可と証明の集合の一致 | 証明ごとに、証明者が所有者・検証済みの構成・セッションの `account`・許可した `Binding` と完全に一致（nonce・世代・起動を含む）・アダプタの重複なし。最後に欠けた許可がないことを確かめる |
| 使い回し | `Proof` は複製できず、`Reclaimed::new`・`replace` が値で受け取る。`Watched::settle` をもう一度呼ぶと新しい証明が作られるが、それはその時点で確かめ直したもので、使い回しではない |
| 許可の公開に失敗した場合 | 許可は公開の前に `Grants::enter` に入るので、公開に失敗しても、その Job の証明がなければ `Reclaimed::new` は失敗する（見落とさない）。逆に、公開されなかった許可を含む `reclaimed.json` は、次の atc から見ると「許可していないアダプタ」を含むので拒否される（安全側。11 章の制限） |
| 読む側（`fits`） | 版・セッション・起動・`account`・通常の権限・重複・許可の外・Job の名前・世代・nonce・欠落を確かめる |

### 3.4 以前のセッション

| 確認事項 | 結果 [コード] |
| --- | --- |
| ない・読めないの区別 | `skipped`・`started`・`result`・`process`・`lost.json`・`reclaimed.json` は `Found`（`Missing`・`Present`・`Unreadable`）、要求と `ready` は 1 つでも読めなければ全体がエラー、ロックは `LockState`（`Missing`・`Free`・`Held`・`Unknown`）。読めないもの・照会できないものは、どれも回収未確認 |
| 同時消失 | `result` が残らないので、同じ起動の中では回収未確認（`Restart`）。ホストの実物のテストが `examine` まで確かめている |
| Job の名前の消失・記録した PID の終了 | 同じ起動の中では、プロセスも Job も調べない（テストは Job を調べると panic する関数を渡す） |

## 4. `BootId` と再起動の後の復旧

| 確認事項 | 結果 |
| --- | --- |
| アクセス拒否と不存在 | `Job::exists` が「ない」と答えるのは `ERROR_FILE_NOT_FOUND` だけ。アクセス拒否・別の種類のオブジェクト（`ERROR_INVALID_HANDLE`）などはエラーで、矛盾として扱う。開いたハンドルはすぐ閉じる [コード・テスト] |
| 異なる Windows のセッション | セッションの `account` の Windows のセッションと、判定する atc のものが違えば矛盾。自分の `account` を読めない場合も矛盾 [コード] |
| ロックの照会・記録の解析の失敗 | どれも矛盾（「矛盾なし」にしない） [コード] |
| 未知の版 | 記録を読めない・知らない版・`account` がない・別のセッションの記録は、起動によらず `Kept`（消さず、削除も案内しない）。`owner.lock` は版によらず最初に見る [コード] |
| `lost.json` | 同じ起動では、ほかの証明があっても回収未確認。違う起動では、記録に頼らない確認（ロック・読めること・Windows のセッション・番号 1〜1000 の Job の名前）がすべて成り立つときだけ `AfterRestart`（削除は無効） [コード]。根拠なく解除する経路はない |
| `REMOVES_AFTER_RESTART` が偽 | `examine` はこの定数を `judge` に渡し、`judge` は真のときだけ `AfterRestart` を返す。偽のときは回収未確認（`Restart`）で、再起動も案内しない（WC-4 の C-4）。自動の削除の経路はない [コード] |
| 番号 1〜1000 | ホストが取れる番号は `host::NUMBERS`（1000）までで、判定は同じ定数を使う（一致）。1000 回の照会は、このマシンで 1〜2 ms（`OpenJobObjectW` を PowerShell から 1000 回、5 回測定）[R1]。`store.lock` を持つ時間への影響は小さい。違う起動で、かつ記録だけでは停止済みにならないセッションにだけ行う |

実際の再起動・休止状態からの復帰は行っていません（NOT RUN）。

## 5. 終わり方の判定と期限

`judge_end` は設計 9.2 の表と同じ順番です [コード]。

| 順 | 実装 | 確認 |
| --- | --- | --- |
| 1・2 | `NotStarted`・`Unwatched`・`Signalled`、NTSTATUS のエラーの形の `Exited` は、予告とエディタの状態によらず記録のまま | 異常終了が後から届いた予告で隠されない |
| 3・4 | 予告があれば、`Exited 0`・`Stopped` は記録のまま、ほかの `Exited` と記録なしは `Stopped { Asked }` | 表のとおり |
| 5 | 予告がなく、エディタが終わっていれば `Stopped { EditorGone }`（記録の有無によらない。表の 5 は 6 より先） | 表のとおり |
| 6・7 | 記録のまま。何もなければ `None`（ホストの消失） | 表のとおり |

- NTSTATUS の形（上位 2 ビットが 11）は、予告で隠さないための区別として説明され、原因の確定として使われていない。終わり方は回収の結果を見ない。macOS は変わらない。
- WE の通知の修正は、仕様 2.5 と設計 9.3 で Windows のデバッガの公開の条件のまま。
- **期限**: `end_generation` は 1 つの `Deadline` から、出力（1 s と残り）・ホストのロック（5 s と残り）・`settle`（残り）を渡し、段階ごとに数え直さない。Restart は `REPLACEMENT_LIMIT` 5 s、通常の終了は `END_LIMIT` 10 s、ホストの終了処理も 1 つの期限。
- **期限を過ぎた証明**: `Proof` は作られた時点で期限に間に合ったかを持ち、`replace` は間に合わなかった証明と、期限を過ぎた後の許可の両方を拒否する。テストは、遅い最後の照会で作った証明と、期限を過ぎた後の `replace` を拒否することを確かめている。ただし、`replace` に渡す期限が `end_generation` と同じであることは呼び出し側に任されている（O-1）。

## 6. 削除・パイプ・資源管理

### 6.1 削除

| 確認事項 | 結果 [コード] |
| --- | --- |
| `Stop` と回収の証明の対応 | `Stop` はこのモジュールだけが作り（`Reclaimed::publish` と `examine` の停止済み）、複製できない。削除の 2 つの関数はどちらも `Stop` を値で受け取り、その `session` を消す |
| 別のセッションの `Stop` | 削除されるのは、常に証明のあったセッション（`Stop` の `session`）。`remove_owned` は渡された `SessionDir` とロックがそのセッションのものかを確かめないが、食い違っても、証明のないセッションは消えない（本物のロックが開いたままなら rename が失敗する）（O-3） |
| 停止の確認の前の削除 | Windows で `Store::discard` を呼ぶ製品の経路はない（`owner.rs` は macOS だけ） |
| 解放の順番 | セッションのディレクトリを閉じる → `store.lock`（5 s）→ 自分のロックを放す → 要求のファイル → rename → 消去。`store.lock` を得られなければ何も消さない（ロックは放す。`reclaimed.json` は残るので、次の atc が消せる） |
| ロックの解放の後の競合 | 次の atc の判定と削除は `store.lock` を持って行う。所有者のロックが空いた後は、ホストは登録できない |
| 再試行 | 2 s の 1 つの期限、20 ms おき、rename は 5・32、消去は 5・32・145 だけ。`clear_partial` も期限を共有し、過ぎた後は 1 回ずつ。無限に繰り返す経路はない |
| `Stayed`・`Left`・回収未確認 | `Unremoved` の 2 つと、`Earlier::Unconfirmed` は別の型 |

### 6.2 パイプ

| 確認事項 | 結果 [コード] |
| --- | --- |
| `CancelIoEx` の失敗の後の寿命 | `OVERLAPPED` は読み手のスタック、バッファは `read_all` のスタック、パイプ・イベントは読み手が持つ `Operation` の中にある。`GetOverlappedResult` は完了まで待つので、切り離した読み手は操作が終わるまでそれらを持ち続ける。use-after-free はない |
| 切り離した後の出力 | 出力は `Cancelled`（最終の状態）になり、遅れて読めたものは `OutputBuffer::append` が捨てる（テストが確かめている） |
| `Detached` で次の世代を許可しない | `replace` が最初に拒否する。パイプを作れないことだけには頼らない |
| `Drop` | 読み手ごとに 1 s まで（2 つで最大 2 s）。無期限には待たない |
| 削除と終了を妨げない | 切り離した読み手が持つのはパイプのハンドルで、セッションのファイルではない。プロセスの終わりで OS が取り消す |

M18（止まらない読み手を期限なしで待つ）は、テストのスレッド自身が `finish_within`・破棄で止まるので、テストの中の判定では失敗にならず、外側の 10 分の期限で打ち切られる形でしか検出できません。壊した契約（無期限に待たない）どおりの現れ方です。その 2 件のテストは子のプロセスを作らず（書き手はテストのプロセスが開いたファイル）、Job の終了でテストのプロセスごと片づきます [コード]。

### 6.3 ホスト

| 確認事項 | 結果 |
| --- | --- |
| 共有の標準入出力の回帰テスト | WC-3B-2 の R1 の付録 A の 5 通りを取り込み、期限で子を終わらせる形になっている [コード]。成功 [R1] |
| panic のときの `Held` の破棄の順番 | フィールドは宣言の順に破棄される（言語の保証）。ディレクトリ → `Store` → ロック。`Outcome`（台帳）は `Held` より後に宣言されるので先に破棄される。番号を取ってから `Held` を作るまでの間に処理はない [コード] |
| `proof`・`support`・`inTime` | ホスト自身の証明（`Binding` が一致）のときだけ記録し、`support` と `in_time` は証明から取る [コード] |
| Job を開いた後に拒否した場合 | 開かなかった・もうなかった・開けなかったか拒否した、を文言で分け、テストが 3 通りを確かめている |

## 7. テストと検証

すべて PowerShell から、kill-on-close の Job に先に入るスクリプトで、期限を付け、出力をファイルに書いて実行しました。

| 検証 | 結果 |
| --- | --- |
| `platform::windows` と `store` のテスト（作業ツリー、T-1・T-2 の後） | 成功 150、失敗 0、無視 12（補助）[R1] |
| 同じテストの昇格の模擬（T-2 の前・後） | 2.3 のとおり [模擬] |
| `cargo fmt --all -- --check`、`cargo check --locked --all-features`、`git diff --check` | 成功 [R1] |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件はどれも変更していないファイル（`commands/stress.rs`・`commands/watch_tui.rs`・`stress.rs`・`tui/view.rs`・`workspace.rs`）の既存のもの [R1] |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`、T-1・T-2 の後） | 結合テストはすべて成功。単体テストは成功 2732、失敗 2（`commands::workspace_watch::tests::discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` の共有違反 32、`tui::home::tests::workspace_home_production_loop_isolates_authentication_input_and_resize`）。どちらも以前から基準のコミットで失敗が記録されている Watch・TUI のテストで、デバッガのコードを使わない。2 件だけを 3 回続けて実行すると 3 回とも成功 [R1]。原因は調べていない（指示どおり） |
| 1000 個の Job の名前の照会 | 1〜2 ms（4 章）[R1] |

NOT RUN: 管理者の権限での実行（T-1・T-2 の CI での確認は次の CI の結果による）、macOS 向けの `cargo check`・`clippy`（テストしか変えていないので、実装担当の結果のまま）と macOS のテストの実行、変異テストの再実行、実際の再起動・休止状態からの復帰、GDB・VS Code・WE での実行、`ERROR_DIR_NOT_EMPTY` の実測、実際に `CancelIoEx` が失敗する状況。CI の完了は待っていません。

macOS の `a_program_that_ends_with_its_host_shows_no_exit_code` は最新の CI で成功しましたが、競合が解消したとは扱いません。修正は実機で確かめる別件のままです（WC-3B-2 の R1 の 7 章）。

## 8. WC-4 への申し送り

設計 20.9 の C-1〜C-8 と、前の段階からの S-5・S-7・S-8・S-9・N-3・N-5 が、設計・仕様・ロードマップに記録されていることを確かめました。N-5（実際のエディタが標準入出力に同じハンドルを渡す場合の確認。WD・WF）と WE の通知の修正はロードマップの WC-3B-3 の節に明記しました。このレビューで次を加えます。

| 番号 | 事項 |
| --- | --- |
| **C-9（必須）** | Windows では Restart ごとに新しいアダプタ番号になり、古い番号も `Grants` に残る。ところが `replace` は古い世代の証明を使い切り、`Replaced` は一員の数しか持たない。C-3 のとおりセッションの終わりの証明だけを `Reclaimed::new` に渡すと、Restart のあったセッションでは古い番号の証明が欠け、`reclaimed.json` を作れない。所有者は削除せず（安全側）、Stop のときに VS Code がホストを `taskkill` して `result` もなければ、次の atc も回収未確認のまま残す。WC-4 は所有者を組み込む前に、次のどちらかを決める: (a) `Replaced` が証明を持ち、`Reclaimed::new` に渡せるように API を小さく変える（推奨。証明は許可と `reclaimed.json` 以外に使えない形にする）、(b) 古い世代の `Watched` をセッションの終わりまで保持し、終わりにもう一度 `end_generation` で確かめる（`settle` は `&self` で何度でも呼べるが、2 回目の証明は確かめていない。S-7 の資源の見積もりに古い世代の分を含める） |
| C-2 の補足 | `replace` に渡す期限は、`end_generation` に渡したものと同じでなければならない（新しい期限を作ると、期限を過ぎた許可を防げない）。O-1 で型にすることを勧める。世代の交代では古い `Sinks` を必ず渡す（`None` なら出力は `Complete` とみなされる。O-2） |

WC-4 に残る必須事項の全体（このレビューの時点）:

| 区分 | 事項 |
| --- | --- |
| 所有者の組み込み | C-1（Windows の経路を `reclaim` に置き換え、`host_proved_end` を作らない）、C-2（`end_generation` → `replace`、同じ期限、`Detached`・`HostRuns`・期限切れは拒否）、C-3（`Grants::enter` を許可の公開の前に、`close` の後に `Reclaimed` → `publish` → `remove_owned`）、C-9（Restart の証明）、S-5（`nobody_starts` の実際の確認）、S-7（`Watched` の解放と資源の上限）、N-3（`host::skip` の使い方と、終わるときのロックの順番） |
| 掃除と削除 | C-4（`sweep` は `store.lock` を持って `examine`、`Stopped` だけを `remove_earlier`。`Working` は 10 s まで見直す。`Kept`・`Resolve`・`Restart` は削除も再起動も案内しない）、C-5（同じ起動の中で以前の Job を開かない） |
| 終わり方 | C-6（受付で `EditorProcess::hold`、アダプタの終わりで `state_within(EDITOR_LIMIT)` を `EndEvidence::editor` に） |
| 構成と再起動 | C-7・S-9（管理者どうしの構成は今はどこでも受け入れない。変えるなら `replace`・`Reclaimed`・`examine` をそろえる）、C-8（自動の削除は実際の再起動と休止状態からの復帰を確かめてから。OS の再起動は別に承認を得る） |
| 後の段階 | S-8（実際の GDB での回収未確認の頻度。WD・WF）、N-5（WD・WF）、WE の通知の修正（Windows の公開の条件）、`ERROR_DIR_NOT_EMPTY` の実測（WF）、共通の基盤への整理（デバッガの完成の後。ロードマップの「将来のアーキテクチャ改善の方針」） |

## 9. 任意の改善

| 番号 | 内容 |
| --- | --- |
| O-1 | `Ended` に `end_generation` の期限を持たせ、`replace` がそれを使うようにする。今は呼び出し側が同じ期限を渡す約束だけ（C-2） |
| O-2 | 世代の交代で `Sinks` を渡し忘れても `Complete` にならないようにする（たとえば交代用の関数は `Sinks` を必須にする） |
| O-3 | `Reclaimed::publish`・`remove_owned` で、`SessionDir`・ロックが `Stop` のセッションのものかを確かめる。今も誤ったセッションを消すことはないが、WC-4 の組み込みの誤りを早く見つけられる |
| O-4 | `host::NUMBERS` を超える番号の記録を矛盾にする。`bridge::numbers` は上限を見ないので、そのような番号の許可は、違う起動の判定で Job の名前を調べられない。今は `REMOVES_AFTER_RESTART` が偽なので影響はない。有効にする前に入れる |
| O-5 | 期限のないまま止まり得る呼び出し（M18 の型）を、テストで別のスレッドで呼び、期限を過ぎたら失敗にする。今は外側の Job の期限でしか分からない |

## 10. 文書

- `DBG1_WC3_DESIGN.md`: 冒頭と 20 章の状態をレビュー済みに改め、20.9 に C-9 と C-2 の補足、20.11 にこのレビューの要約を加えた。
- `DBG1_WINDOWS_SPEC.md`: 冒頭・15 章の表・15.11 の状態を「R1 で承認」に改め、15.11 に C-9 への参照を加えた。
- `DEVELOPMENT_ROADMAP.md`: WC-3 を完了に改め、WC-3B-3 の節に C-9・N-5・WE の条件を加えた。
- 内部文書の索引: このレビューの記録を加え、設計と仕様の状態を改めた。
- `ARCHITECTURE.md`・`INVARIANTS.md`: 実装担当の変更（`reclaim` の追加）のままで、このレビューでは変えていない。

## 11. 残る制限

- 新しい関数は、どの製品の経路からもまだ使われない（WC-4）。
- 許可の公開に失敗した（ファイルがない）アダプタを含む `reclaimed.json` は、次の atc から見ると合わない（安全側。所有者の削除と公開の両方が失敗した場合だけ）。
- 昇格した構成は、CI の runner でだけ動く（実物の確認は NOT RUN）。前回の CI の失敗の原因（`SeDebugPrivilege` の受け継ぎ）は、コードとテストの読解と CI の結果からの推定で、runner の特権を直接は確かめていない。

## 12. コミット

製品の必須の修正がないので、指示どおりにコミットし、通常の push を行いました。

1. `feat: implement Windows debugger recovery and cleanup`: 実装担当の変更（製品コード・テスト・文書）と、このレビューの記録・文書の更新。
2. `test: keep Windows debugger tests valid on elevated runners`: T-1・T-2（`host/tests.rs` と `reclaim/tests.rs` のテストだけ）。製品の契約は変えていない。

CI の完了は待っていません。WC-4 への着手、merge、force push、リリース、GDB・VS Code の実機の検証、管理者の権限での実行、OS の再起動・休止状態への移行は行っていません。
