# DBG1-WC-4: Windows の所有者の統合の独立レビュー R1

開発者向け。2026-12-14 の DBG1-WC-4（Windows の所有者と、既存のホスト・回収・CLI の統合）の独立レビューの記録です。基準は `feat/interactive-debugger` の `d3326635e65a7b0eba845337c486ea551ae37cc1` で、実装担当の変更は未コミットの状態で受け取りました。実装の記録は [DBG1_WC3_DESIGN.md](DBG1_WC3_DESIGN.md) 21 章です。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正なし。コミットしてよい。** WC-4 を完了とし、これで WC（WC-1〜WC-4）は完了 |
| M20 | 回帰テストを加えて検出するようにした（5 章）。製品のコードは変えていない（テスト専用の障害注入だけ） |
| 時刻の照合の保証 | 接続したプロセスの同一性の証明ではない。保証の範囲をコードの説明・仕様・`INVARIANTS.md` に明記した（5.3） |
| 任意の改善 | Q-1〜Q-3 の 3 件（9 章）。どれも安全側の動作で、WD 以降に回してよい |
| 公開の条件 | 変えていない。`atc debugger start` は Windows では `adapter::select` で拒否されたまま |

レビューで変えたもの:

- `src/debugger/owner_windows_tests.rs`: M20 の回帰テスト `a_stream_counts_only_for_a_known_member_that_had_started_when_it_connected` を追加。
- `src/debugger/platform/windows/pipe.rs`・`pipe/tests.rs`・`platform.rs`: テストの間だけ、パイプの読み手が観測する接続の時刻とクライアントを差し替える障害注入（`Observed`）。`#[cfg(test)]` の外の動作は変わらない。
- `src/debugger/owner_windows.rs`: `check_clients` の説明に、時刻の照合の保証の範囲を加えた（コードは変えていない）。
- 文書（11 章）。

## 2. 範囲と方法

範囲は WC-4 の変更と統合の経路です。確認済みの低レイヤーの基盤（アクセス制御・ロック・プロセスの同定・Job・パイプ・台帳・ホスト・`reclaim` の判定）は、WC-4 で変わった部分と、所有者からの使われ方だけを見ました。

- 読んだもの: `owner_windows.rs` の全体、`owner.rs`・`session.rs`・`reclaim.rs`・`bridge.rs`・`pipe.rs`・`process.rs`・`lock.rs`・`commands/debugger.rs`・`adapter.rs` の差分、`examine`・`by_records`・`end_job`・`replace`・`Reclaimed::new`・`Session` の許可の経路（`verdict`・`accept`・`settled`・`proceed`・`launched`）、所有者のテストの全体、設計 21 章・仕様 15.8.5・15.8.8・15.12・WC-3B-3 レビュー 8 章。
- 実行したもの: 7 章。すべて PowerShell から、kill-on-close の Job に自分から入るスクリプトで、期限を付け、出力をファイルに書いて実行した。

## 3. 所有者の統合の安全性

### 3.1 開始・受付・許可

| 契約 | 確認した実装 | テスト |
| --- | --- | --- |
| 通常の権限以外を拒否し、そのときは何も作らない | `start` は `select`・`resolve`・`check_environment` の後、`Store::open` の前に `supported_account()`。管理者・読めない・支援しない構成は `Unsupported` | `other_rights_and_elevated_configurations_are_refused_before_anything_starts` |
| エディタの `check` | `claimable` が `check_account`（セッションの `account` と `Account::check`）。違う・読めない・管理者どうしを拒否 | 同上 |
| `Account` と `HostStarted` の対応 | `collect_registration` が `started.adapter == next` のときだけ、その番号の `account` を `KnownAdapter` に記録。`prepare` はそのアダプタの記録だけで `SameAccount::admit` を行い、`Standard` 以外を拒否 | `failures_before_a_run_starts_leave_nothing`（別の権限・管理者どうし） |
| Job の作成と監視がプロセスより先 | `prepare` は `Sinks::create` → `Job::create`（同名があれば失敗）→ `ledger.watch` → `Grants::enter` → `permitted` への記録 → `ready` の公開。プロセスはホストが `ready` を読んだ後で作る | 所有者のテスト全体 |
| `Grants` への記録が `ready` より先 | 同上。途中で失敗すると `Watched` と Job は閉じられ、何も公開されない | M19（実装時の変異）で検出 |
| 公開に失敗した Job も回収の対象 | `answer` の失敗の前に `permitted` に入っているので、`finish` が `end_generation` で証明する | コードの読解 |
| 所有者のロックを放した後に許可しない | `Session::verdict` は `ending` があれば拒否し、`settled` も `ending` がなければだけ `Prepare` を出す。`ReleaseOwnership` は `ending` の中でだけ出る。`finish` は最初に `Grants` を締め切る | `session.rs` の既存のテスト |

### 3.2 実行の許可（`go`）

- `launched` のプログラムは、`Process::find`（番号と生成時刻）で開き、そのアダプタの Job の一員かを確かめる。開けない・終わっていた・確かめられない・Job がないは失敗。結果は世代ごとに 1 度だけ求めて保持する（Q-1）。
- 両方のパイプは、`launched` の後（`Created`）にだけ見る。`connected()` のとき、両方のクライアントが分かり（`None` は失敗）、読み手が接続を見た時刻までに始まっていて、同じ Job の一員であること。どれかが分からなければ `LaunchFailed` で、`go` は `proceed: false`。
- `Session::proceed` は `connected` と `guarded` の両方がそろった現在の世代（nonce も一致）だけを許可する。`StreamsConnected` は `connecting()` の世代だけを受け付ける。
- 古い世代の流用: `Permitted` は世代ごとに Job・`Sinks`・出力を持ち、`of_generation_mut` は世代の番号で探す。パイプの名前は世代で共通だが、新しい `Sinks` は古い Job の証明の後にだけ作られ、古い読み手が止まらなければ名前が使えず作成に失敗する（`replace` も `Detached` を拒否する）。

### 3.3 終了

- `finish` は所有者のロックを放し、`Grants` を締め切り、`END_LIMIT` の 1 つの期限で、証明のない Job ごとに `end_generation` を呼ぶ。`end_job` はホストのロックが空いたことを実際に確かめてから台帳で証明する（S-5）。ロックが空かなければ Job を封鎖して終わらせるが、証明にしない（`HostRuns`）。
- 証明は所有者自身の台帳のものだけ（`Prover::Owner`、`Binding` の一致）。ホストの `result` は終わり方の判定にだけ使い、`Reclaimed::new` には渡らない。
- `Reclaimed::new` は、許可したすべての Job に所有者の証明が 1 つずつあり、許可していない Job の証明も、同じアダプタの 2 つ目の証明もないことを確かめる。1 つでも欠ければ `reclaimed.json` を作らず、削除しない（回収未確認）。
- 所有者のロックを放してから削除までは、`files.lock` を持ったままなので、別の atc の `examine` は `Working`（待つ）か `Owned` になり、開始も削除もしない。削除に失敗してロックを放した後は、`reclaimed.json` で判定される。
- `remove_owned` は O-3 の照合（`sessions/` の中・セッションの名前・ロックの場所）を通ったときだけ消す。

### 3.4 途中の失敗と強制終了

| 場合 | 結果 |
| --- | --- |
| ビルドなど開始の途中の失敗 | `remove_unused`（許可のない `Grants` を締め切り、アダプタのない `reclaimed.json` を公開して消す） |
| ロックを取れなかった作成 | 公開の前にロックファイルを作るので、次の `sweep` で「何も許可していない」として消える |
| 所有者のスレッドの開始の失敗 | 何も許可していないので、同上 |
| ホストの強制終了 | 所有者が証明して消す（実際のホストのテスト。通常の権限でだけ実行される） |
| 所有者の強制終了 | ホストが証明を記録し、次の atc が消す（同上） |
| 両方の強制終了 | 証明がないので回収未確認で残り、新しい開始を拒否する（同上） |
| コンソールが閉じられた | 2 回目の Ctrl+C と同じく強制で終わらせ、最大 4 s 待つ。打ち切られた場合、所有者のロックはすでにないのでホストが Job を終わらせる。`reclaimed.json` の前ならホストの記録で、後なら `reclaimed.json` で次の atc が判定し、移動の途中なら `clear_partial` が片付ける |

## 4. Restart・C-9・期限・O-1〜O-4

| 契約 | 確認した結果 |
| --- | --- |
| 古い世代の物理的な終了の証明が次の世代の許可より先 | `Settled::Gone` は `replace` が `Ok` を返したときと、許可のない（Job のない）アダプタだけ。`Session::settled` は `unsettled` が空になってから `Prepare` を出す |
| 取り出した証明を別の Restart の許可に使えない | `Replaced::into_proof` は `Replaced` を消費し、証明は `State::proofs` に入るだけ。`replace` が受け取る `Ended` は `end_generation` だけが作り、期限を非公開の項目に持つ |
| 許可の集合と証明の集合の一致 | `Reclaimed::new`（3.3）。Restart なし・1 回・3 回・途中の拒否は `the_proofs_that_permitted_restarts_complete_the_record_of_the_session` |
| 証明の後の解放 | `permitted.watched = None`（Job と一員のハンドル）。`finish` でも証明の直後に `drop`。`check_program` の `Process` はその場で閉じる |
| 証明のない Job は同時に 1 つまで | 新しい Job は、前のアダプタがすべて `Gone` になった後の `Prepare` でだけ作られる。拒否された世代の交代の Job は残るが、`Settled::Never` でセッションが終わるので、新しい Job は作られない |
| 同じ期限 | 世代の交代の期限は `Session::settle_by`（`Held` の `until`）を 1 度だけ取って `Deadline::at_moment` にし、`end_generation` が `Ended` に入れ、`replace` がそれを使う（O-1）。例外は Q-2（より早い期限を使い続ける場合。安全側） |
| 拒否する場合 | `Output::Unknown`（O-2）・`Detached`・`HostRuns`・証明なし・期限切れ・`Binding` の不一致・未検証の構成は `replace` が拒否し、`Settled::Never` |
| `Output::Done` の流用 | `expire` は失効した世代の `Permitted` の読み手だけを終わらせ、その結果をその `Permitted` に残す。`collect_settling` と `finish` は同じ `Permitted` の出力だけを取り出す。別の世代の結果を使う経路はない |
| O-3 | `publish` はディレクトリの名前、`remove_owned` は場所・名前・ロックを照合し、合わなければ何も書かない・消さない |
| O-4 | `adapter_records` は 1000 を超える番号の記録を読み取りの失敗にする（同じ起動では回収未確認、違う起動では矛盾） |

## 5. M20 と時刻の照合

### 5.1 追加したテスト

`a_stream_counts_only_for_a_known_member_that_had_started_when_it_connected`（`owner_windows_tests.rs`）。所有者・Job・台帳・パイプ・プログラム（Job の中のテストのプログラム）は本物で、`go` の判定は製品の経路（`collect_launch` → `check_clients` → `Session` → `go`）を通ります。

| 場合 | 期待 |
| --- | --- |
| 何も差し替えない（Job の中のプログラムが、始まった後に両方のパイプを開く） | `go` は `proceed: true`、出力が届き、終わりに回収されて消える |
| 標準出力・標準エラーのそれぞれで、接続を 1 時間早く見たことにする（Job の一員のクライアントが、接続を見た時刻より後に始まったことになる） | `go` は `proceed: false`、理由はそのパイプの名前と「but it started after that」、Job は証明されて消える、プログラムは終わっている |
| 標準出力・標準エラーのそれぞれで、クライアントを分からないことにする | 同じく拒否、理由は「cannot be told」 |

障害注入（`pipe/tests.rs` の `Observed`・`observe`）は、パイプの名前ごとに、次に作られる読み手が記録する接続の時刻とクライアントを差し替えます。セッションごとに名前が違うので、並行するほかのテストには効きません。番号の再利用を実際に起こすことはしていません。

### 5.2 変異

1 件ずつ作業ツリーに入れ、このテストだけを kill-on-close の Job の中で実行し、元に戻しました（戻した後の SHA-256 が元と一致することを確かめた）。

| 番号 | 変異 | 結果 |
| --- | --- | --- |
| M20 | `check_clients` が時刻を照合しない（`if false && !client.started_by(at)`） | 検出（標準出力・`Earlier` で `proceed: true`） |
| M20b | 標準エラーだけ時刻を照合しない | 検出（標準エラー・`Earlier`） |
| M20c | クライアントの分からないパイプを飛ばす | 検出（標準出力・`Unknown`） |

`at` を番号の照会の後で取る変異は、このテストでは検出できません（実際の再利用を起こさないため）。順番は読解と `read_all` の説明で確かめました。

### 5.3 保証の範囲

時刻は次の順番です。T_c: クライアント P が名前を開いた（システムが P の番号を記録する）。T_obs: 読み手の接続の待ちが終わり、`at = SystemTime::now()` を取る。T_q: 読み手が `GetNamedPipeClientProcessId` の番号でプロセス Q を開く。`ERROR_PIPE_CONNECTED`・`ERROR_NO_DATA` では T_c は読み手が待ち始める前です。

| 場合 | 判定 |
| --- | --- |
| Q = P | P の開始 < T_c ≦ T_obs なので通る（Job の一員なら許可）。その間にシステムの時計が戻されると拒否され得る（安全側） |
| P が終わり、番号を受け継いだ Q が T_obs の後に始まった | Q の開始 > `at` なので**拒否する**。これが照合の効果（M20）。ただし T_obs の後に時計が戻されると通り得る |
| P が終わり、番号を受け継いだ Q が T_c〜T_obs の間に始まった | 時刻では**除けない**。Q が同じ Job の一員でなければ拒否される |
| 時計が進められた | 正しいクライアントは通る。再利用の扱いは上と同じ |
| 精度 | 開始時刻はマイクロ秒に切り捨てるので、`at` の 1 µs 未満の後に始まったものは通り得る（無視できる） |

Q を開いた後はハンドルを持つので、番号はそれ以上再利用されず、`started_by` と `Job::contains` は同じ Q についての答えです。

したがって、照合が保証するのは「システムが接続の相手として示した番号のプロセスは、この Job の一員で、読み手が接続を見た時点（時計が戻されていなければ）までに始まっていた」ことだけで、**接続したプロセスの同一性の証明ではありません**。それでも必須の修正としない理由:

- パイプは現在の利用者だけの DACL・インスタンス 1 つ・リモートの拒否で作られるので、P は同じ利用者のプロセスに限られる（仕様 15.8.5）。
- 残る場合は、P が終わり、その番号が T_c〜T_obs（通常はマイクロ秒〜ミリ秒）にこの Job の新しい一員へ渡ったときだけ。P が開いたハンドルを誰も持っていなければ、そのパイプは終わり（`Ended`）になる。インスタンスは 1 つなので、P が先に開けば GDB は開けず、5.2 の 2 のとおりプログラムを作らない（実際の GDB での確認は WD）。
- 回収（プロセスが残らないこと）はこの照合に頼らない。Job と台帳の証明だけで決まる。照合が守るのは、表示する出力と実行の許可が Job のプロセスの開いたパイプに基づくことで、残る場合の影響は、同じ利用者のほかのプロセスの出力をプログラムの出力として見せ得ることに限られる。

この範囲は `check_clients` の説明、仕様 15.8.5・15.12、`INVARIANTS.md` に書きました。

## 6. 以前からの必須事項（設計 21.5 の照合）

| 番号 | 判定 | コードとテスト |
| --- | --- | --- |
| C-1・N-1 | 対応済み | `host_proved_end`・`standing`・`classify` は macOS だけ。Windows の所有者は `end_generation`・`replace`・`Reclaimed`・`examine`・`remove_owned`・`remove_earlier` だけを使う |
| C-2・N-2 | 対応済み（Q-2 は安全側の例外） | 4 章 |
| C-3 | 対応済み | 3.1・3.3 |
| C-4・C-5 | 対応済み | `begin` は `lock_store` の下で `sweep`（`examine`）。`Stopped` だけを `remove_earlier`。`Working` は 10 s まで見直し、`store.lock` を放してから待つ。`examine` は同じ起動では Job を開かない |
| C-6 | 対応済み | 受付で `EditorProcess::hold`（受付のファイルより後に始まったものは持たない）、予告のない終わりでだけ `state_within(EDITOR_LIMIT)` |
| C-7・S-9 | 対応済み | 開始・`check`・許可（3.1）。`replace`・`Reclaimed`・`examine` の拒否も残る |
| C-8 | 対応済み | `REMOVES_AFTER_RESTART` は偽（定数の表明のテストあり）。`BootId` の違いだけでは停止済みとしない（`judge` の違う起動の分岐は、偽のとき `Unconfirmed`）。開始の拒否と CLI の報告は再起動を案内しない |
| C-9 | 対応済み | 4 章 |
| S-5 | 対応済み | `end_job` の `wait_until_free` と `settle` の `nobody_starts` |
| S-7 | 対応済み | 4 章 |
| N-3・L-4 | 対応済み | `gave_up`: ロックファイルがあり、より後の番号の `started` があるときだけ `host::skip`。`Skipped` 以外（ホストがロックを持つ・登録した・エラー）は欠番にしない。`skip` はロックの下で、遅れたホストの登録と直列になる |
| R2-1 | 対応済み | 所有者の回収は台帳の証明だけ。`a_member_that_hides_and_does_not_end_keeps_the_session_unconfirmed` |
| `NoticeReader` | 対応済み（Q-3） | `InvalidData` 以外のエラーでは消さず番号も進めない |
| 多数の Restart の予告 | 対応済み | 予告された Restart の後に連なる限り保持し、`KEPT_AHEAD`（64、`MAX_PENDING_STATUS` と同じ）を超えたものは保持しない。保持されなかったアダプタは置き換えとみなされず、要求は「予告されていない」か「現在のアダプタでない」で拒否される。どの場合も古い Job の証明なしに許可されることはない |
| `build.lock`・入力・`main.exe` | 対応済み（実際のビルドと GDB は WD） | `build.lock` はビルドの間だけ `FileLock::create`。入力と `main.exe` は `HeldFiles`（読み取り共有だけ、リンクを辿らない、通常のファイルだけ）で所有者の間ずっと開き、削除の前に閉じる |
| `CTRL_CLOSE_EVENT` | 対応済み（実際の統合ターミナルは WF） | 3.4 |
| 停止を確認できなければ開始しない | 対応済み | `Owned`・`Unconfirmed` は待たずに `Busy`、`Working` は期限まで待ってから `Busy` |
| 一時的に読めない通知 | 対応済み | 上の `NoticeReader` |

## 7. テストと検証

すべて PowerShell から、kill-on-close の Job に自分から入るスクリプトで、期限を付け、出力をファイルに書いて実行しました。終わった後に、テストのプログラムが残っていないことを確かめました。

| 検証 | 結果 |
| --- | --- |
| 新しいテスト単独 | 成功（0.83 s） |
| M20・M20b・M20c | すべて検出（5.2） |
| デバッガの単体テスト（`debugger::`。`commands::debugger` を含む） | 成功 269、失敗 0、無視 15（ほかのプロセスとして起動される補助） |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功（警告なし） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件は変更していないファイル（`commands/stress.rs`・`commands/watch_tui.rs`・`stress.rs`・`tui/view.rs`・`workspace.rs`）の既存のもの |
| `aarch64-apple-darwin` 向けの `cargo check`・`clippy`（`--all-targets --all-features`。C コンパイラの代わりを使う） | 成功。警告は上の 12 件と、macOS だけの既存の `settings_store.rs:223` だけ |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`） | 結合テストはすべて成功。単体テストは成功 2758、失敗 2、無視 31。失敗は `commands::workspace_watch::tests::home_during_initialization_absorbs_saves_of_contests_indexed_later` と `tui::global_home::tests::cookie_symlink_is_rejected_without_exposing_or_opening_the_target` で、どちらも以前の基準のコミットでも失敗が記録されているテストで、デバッガのコードを使わない。単独でそれぞれ 3 回続けて成功 |
| `git diff --check` と新しいファイルの行末の空白 | 成功 |

区別しておくこと:

- **通常の権限の Windows（この PC）**: 所有者のテストはすべて、実際のホストを使う 2 件（正常系と強制終了）を含めて実行し、成功した。
- **昇格した CI の runner**: WC-4 の変更での CI はまだ動いていない（push の後に動く。待たない）。`Fixture` のテストは記録だけの通常の権限の構成を作り、台帳の検証の可否はその記録から決まるので、runner でも同じ経路を通る見込みだが、未確認。実際のホストを使う 2 件は、runner では許可の前の拒否を確かめるか（`the_real_host_…`）、何も確かめずに終わる（`forced_ends_…`）。

NOT RUN:

- 昇格した CI の runner での WC-4 の実行（push の後の CI。完了は待たない）。管理者の権限での実行。
- macOS のテストの実行（`NoticeReader`・`Session`・共通の所有者の変更を含む。次の macOS の確認）。
- 実際の GDB・VS Code・WE の拡張機能、実際の統合ターミナルを閉じる操作。
- OS の再起動・休止状態からの復帰。
- 番号の実際の再利用（5 章の障害注入で代えた）、既存の変異テストの全体と大規模な実測の再実行（指示による）。

## 8. macOS への影響

`cfg` による分離に加えて、共通の部分を読みました。

- `owner.rs`: macOS の経路は関数の移動と `cfg` の付加だけで、中身は同じ。`collect_registration` は元の登録の処理そのまま、`remember_lost_records` は今までどおり `session_record` を渡す。`Launch::restarts()` は今までの項目を返す。
- `session.rs`: 欠番（`Input::Skipped`）は Windows だけが渡す。予告の保持の拡張は `Restarts::NewAdapter` の場合だけに効き、macOS（`WithinAdapter`）では `adapter_started` が最初に戻るので変わらない。`keep` が「次のアダプタ以外の予告を捨てる」処理をやめた点も、`WithinAdapter` では次のアダプタの予告が保持されない経路なので影響しない。`SETTLE_LIMIT` は既定値と同じ 5 s。
- `bridge.rs` の `NoticeReader`: 両 OS に効く変更。macOS でも、読めない通知（権限・一時的なエラー）を消さずに待つ。`InvalidData`（完全だが通知でない）は今までどおり消して進む。Q-3 の点は両 OS で同じ。単体テスト `a_notice_that_cannot_be_read_for_a_moment_is_read_later` の Unix 版は `chmod 000` を使うが、macOS で実行していない。
- `commands/debugger.rs`: macOS の表示・割り込みは同じ（`done()` は何もしない）。

macOS の実機での回帰は次の macOS の確認に申し送ります（10 章）。以前からの macOS の所有者のテストの競合（WC-3B-2 の R1 の 7 章）は別件のまま、修正していません。

## 9. 必須の修正と任意の改善

**必須の修正: なし。**

| 番号 | 内容 | 影響と扱い |
| --- | --- | --- |
| Q-1 | `Permitted::check_program` は世代ごとに最初の結果を保持し、後で読んだ `launched` がそれと同じ記録（nonce・`ProcessId`）かを見ない。nonce の違う `launched` を先に読んで一員と確かめ、その記録が消されて別のプロセスの記録に置き換えられると、置き換えた記録は確かめられない | `launched` は上書きできない公開で、フックは 1 度だけ書くので、同じ利用者が非公開のディレクトリを書き換えた場合だけ。結果を記録（nonce と `ProcessId`）に結び付けるか、許可した要求の nonce と違う記録は確かめずに失敗にする。WD でフックをつなぐときに入れてよい |
| Q-2 | 世代の交代の期限を決めた要求が、さらに次の Restart で取り下げられると、古いアダプタは最初の要求の期限を使い続ける。新しい要求の期限（`Session` の期限）より早く `Settled::Never` になり、セッションが起動の失敗で終わり得る | より早い期限で拒否するだけで、安全側。古いホストが 5 s 以内に終わらないまま 2 回続けて Restart した場合だけ。S-8 の実測（WD・WF）で起きるなら、期限の決め方（現在の `Held` の期限に合わせるか）を決め直す |
| Q-3 | `NoticeReader` は `InvalidData` 以外のエラーで止まるので、通常のファイルでないもの（リンク・ディレクトリ。`InvalidInput`）や、ずっと読めない通知が 1 つあると、その後の通知を読まなくなる（両 OS。以前は消して進んだ） | 同じ利用者だけが書ける非公開のディレクトリで、拡張機能は書かない形。影響は終わり方の判定（Stop がホストの消失に見えるなど）だけで、回収には影響しない。「通常のファイルでない」も、通知にならないものとして消して進むかを、WE で拡張機能を変えるときに決める |

## 10. WD・WE・WF への申し送り

設計 21.10 の表に加えて:

| 段階 | 事項 |
| --- | --- |
| WD | パイプのクライアントの照合は同一性の証明ではない（5.3）。GDB が両方のパイプを自分で開くこと、ほかのプロセスが先に開いたら GDB がプログラムを作らずに失敗することを実機で確かめる（仕様 15.8.8 の WD の行）。Q-1。`build.lock` と `main.exe` の保持（読み取り共有だけ）で、実際のビルド・GDB・プログラムの起動が妨げられないこと |
| WE | Q-3（通知の書き方と、通常のファイルでないものの扱い）。`onError`・`onExit` の後の `disconnecting` の修正（公開の条件） |
| WF | Q-2 の頻度（S-8 と一緒に）。実際の統合ターミナルを閉じた場合、再起動・休止状態からの復帰（C-8）、N-5 |
| 次の macOS の確認 | `NoticeReader`（Unix のテストの `chmod 000` を含む）・`Session`・共通の所有者の変更を含めた macOS のテストの実行 |
| CI | WC-4 の変更での最初の CI（昇格した runner）。`Fixture` のテストが runner で通ることは未確認 |
| 将来のアーキテクチャ改善 | 変えない（ロードマップの方針どおり、共通化は完成の後） |

公開の条件（S-8・N-5・WE の通知の修正、`select` の有効化は WE・WF の後）は変えていません。

## 11. 文書

- `DBG1_WC3_DESIGN.md`: 冒頭と 21 章の状態をレビュー済みに改め、21.7.2 の M20 を検出に、21.9 の時刻の照合の制限を 5.3 に合わせ、21.11 にこのレビューの要約を加えた。
- `DBG1_WINDOWS_SPEC.md`: 冒頭・15 章の表・15.12 の状態を「R1 で承認、WC は完了」に改め、15.8.5 の `client` の行と 15.12 の `go` の行に照合の決定と保証の範囲を加えた。
- `DEVELOPMENT_ROADMAP.md`: WC-4 と WC を完了に改め、WC-4 からの申し送りに Q-1〜Q-3 と CI を加えた。
- `INVARIANTS.md`: Windows の部品が「まだどの操作からも使われない」という古い記述を改め、所有者の `go` の条件に照合の保証の範囲を加えた。
- 内部文書の索引: このレビューの記録を加え、仕様と設計の状態を改めた。
- `ARCHITECTURE.md`: 実装担当の変更のままで、このレビューでは変えていない。

## 12. コミット

製品の必須の修正がないので、指示どおりに、実装担当の変更・M20 の回帰テスト・このレビューの記録と文書の更新を 1 つのコミット（`feat: integrate Windows debugger owner and session lifecycle`）にし、通常の push を行います。CI の完了は待たず、ポーリングもしません。WD への着手、merge、force push、リリース、管理者の権限での実行、GDB・VS Code の起動、OS の再起動・設定の変更は行っていません。
