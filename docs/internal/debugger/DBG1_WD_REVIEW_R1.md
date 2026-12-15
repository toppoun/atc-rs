# DBG1-WD: GDB の統合の独立レビュー R1

開発者向け。2026-12-15 の DBG1-WD（GDB アダプタ・起動フック・デバッグ用ビルド・ツール用のパス）の独立レビューの記録です。基準は `feat/interactive-debugger` の `2902442cdb556df966580654947bb9ead7910aa3` で、実装担当の変更は未コミットの状態で受け取りました。実装の記録は [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 16 章です。

## 1. 結論

| 項目 | 判定 |
| --- | --- |
| 総合評価 | **製品の必須の修正なし。コミットしてよい。** WD を完了とする |
| GDB アダプタ・パス・ビルド | 承認済みの契約（仕様 5・7・16 章）どおり（3 章） |
| 起動フック・リダイレクトの失敗 | 通常の製品の失敗経路で、確認なしに `main` より先へ進む経路は見つからなかった。GDB が `-x` のファイルを読めないと警告だけで続けることを実測したが、製品の経路では起きない（4.2）。多重の防御を任意の改善 R-1 とした |
| Q-1・S-8・N-5 | Q-1 は記録に結び付いた。S-8 は公開の前の改善は不要。N-5 は安全に終わる（5 章） |
| 任意の改善 | R-1〜R-5（8 章）。どれも安全側か、製品の経路で到達しないもの |
| 公開の条件 | 変えていない。`atc debugger start` は Windows では `adapter::select` で拒否されたまま。`REMOVES_AFTER_RESTART = false` |

レビューで変えたものは文書だけです（10 章）。製品のコードとテストは変えていません。

## 2. 範囲と方法

範囲は WD の変更と、その影響が及ぶ経路です。WC までの確認済みの基盤（アクセス制御・ロック・プロセスの同定・Job・パイプ・台帳・ホスト・回収の判定・所有者の統合）は、WD で変わった部分と、GDB からの使われ方だけを見ました。

- 読んだもの: `adapter/gdb.rs`・`adapter/gdb_launch.py`・`platform/windows/tool_path.rs`・`owner_windows_gdb_tests.rs` の全体、`adapter.rs`・`owner.rs`・`owner_windows.rs`・`owner_windows_tests.rs`・`prepare.rs`・`prepare/cpp.rs`・`platform/windows/host.rs` の差分、ホストの `run_adapter`・`check_files`、所有者の `collect_launch`・`HeldFiles`・`hold`、`Session` の `LaunchFailed`・`launching`、`runner::execute_in` の期限と後始末、`store.rs` の `create_file`・`publish`、仕様 5・7・11〜13・16 章、WC-4 レビュー R1 の 5.3・9・10 章。
- 実行したもの: 6 章。すべて PowerShell から、kill-on-close の Job に自分から入るスクリプトで、期限を付け、出力をファイルに書いて実行した。

## 3. GDB アダプタ・パス・ビルド

| 契約 | 確認した実装 | 確認の方法 |
| --- | --- | --- |
| コンパイラの隣 → `PATH` の順で GDB を見つける | `locate`: 設定のコンパイラを `PATH` の規則で探し（ディレクトリ付きはそのまま、拡張子がなければ `.exe` も、相対の `PATH` の項目は使わない）、同じディレクトリの `gdb.exe`、なければ `PATH` の最初の `gdb.exe`。隣でなければ警告 | `gdb_is_taken_next_to_the_compiler_before_path` |
| DAP・Python・必要な機能の確認 | `probe`: `gdb -nh -q -batch -ex "python …"` で `gdb.dap`・`gdb.Inferior.arguments`・`gdb.events.new_thread`・登録済みのプリンタを報告させる。Python がなければ拒否。`judge`: DAP がない・14 未満・機能の欠けを拒否 | `only_what_gdb_has_decides_and_an_untried_version_is_told`、実機 |
| 確認用のプロセスの期限と後始末 | 既存の `runner::execute_in`（プロセスツリーに入れて起動、20 s で終了させて待つ、読み手を join）。変更なし | コードの読解 |
| 未検証の版を検証済みとしない | 17.2 以外は「atc が必要とするものはあるが、停止・値の表示・終了コードは確かめていない」と警告して使う。版番号だけで拒否も許可もしない | 同上の単体テスト |
| 確認した GDB とホストが起動する GDB の対応 | 所有者は確かめたツール用のパスを `gdb.json` に公開し（要求より前）、ホストは `PATH` ではなくこの記録だけを使う。`recorded_program` が、名前が `gdb.exe`・通常のファイル（リパースポイントでない）・ツール用のパスが記録と同じ、を確かめる | `only_a_regular_gdb_whose_path_is_unchanged_is_started`、実機 |
| `gdb.json` の欠損・破損・不一致 | 欠損は「記録がない」、読めない・形が違うは読み取りの失敗、名前・種類・パスの不一致は `InvalidData`。どれも `program()` の失敗で、ホストは GDB を起動せずに `NotStarted` を書く。要求のアダプタが `gdb` でなくても同じ | コードの読解、上の単体テスト |
| 起動の引数と `PATH` | `-nh -q -x <フック> -i=dap`、cwd は GDB の `bin`、`PATH` の先頭に GDB の `bin`（仕様 7.2 と 16.3 の承認済みの形） | `gdb_is_started_with_the_initialization_of_the_system_and_the_hook`、実機 |
| ASCII・UNC・長いパスの拒否 | `tool_path`: `\\?\C:\…` だけを受け取り、外した形が ASCII・259 文字以内・正規化し直して同じ、の場合だけ成功。Contest とソースは状態ディレクトリに触れる前（`start_with` の 2 番目）、保存先はセッションを作る前（`check_store_for_tools`。セッションの名前と `adapters\` と 32 文字の名前を足した長さ） | `tool_path` の 5 件、`a_contest_that_the_tools_cannot_use_is_refused_before_anything_is_made`、`a_state_directory_that_the_tools_cannot_use_is_refused`、実機の `gdb_a_state_directory_…`。UNC は単体テストだけ |
| ツール用のパスと同一性の確認用のパスの区別 | `Resolved`（正規化したパス）は `check_source`・SHA-256・`revalidate` に、`ToolPaths` は g++ の引数・`TMP`・cwd、要求、エディタの照合、GDB の引数・フック・cwd に使う。macOS では両者は同じ | `tools_get_paths_that_they_can_use_or_the_start_is_refused`、コードの読解 |
| `main.exe` と `.debug_info` | `-o <program>\main.exe` で名前ごと指定。PE のセクション表（長い名前は COFF の文字列表）で `.debug_info` が中身を持つことを確かめ、なければビルドの失敗 | `debug_information_is_found_by_the_long_name_of_its_section`、`build_on_windows` の 2 件 |
| `build.lock` と `HeldFiles` の保持期間 | `build.lock` はビルドの間だけ（失敗・取消でも `?` で放す）。ビルドの後、入力と `main.exe` を読み取り共有だけで開き、セッションの終わりまで持つ。GDB は `main.exe` を読み、プログラムを起動できる | 実機の全テスト |
| Restart で再ビルドも入力の置き換えもない | ビルドは `prepare_session` の 1 回だけ。Restart は新しいアダプタが同じ `program\main.exe` と `input` を使い、ホストが入力とソースを確かめる | `gdb_a_restart_runs_the_same_input_and_program_and_keeps_the_output_apart` |
| `tmp` を消せなかった問題の修正 | 成功の経路では `drop(temp)` でディレクトリのハンドルを閉じてから `remove_child`。失敗・取消の経路では、関数を抜けるときにハンドルが閉じられ、呼び出し側がセッションごと消す。`remove_child` の失敗は開始の失敗になる（安全側）。Unix では開いていても消せるので結果は同じ | `a_debug_build_makes_main_exe_with_its_debug_information`（`tmp` が残らない）、実機 |
| 通常の Test・Watch・Stress と macOS | `runner.rs`・`workspace` は変更なし。`tool_path` は `debugger` の中だけで使う。macOS の変更は 7 章 | `cargo check`・`clippy`（両ターゲット）、全体のテスト |

## 4. 起動フックとリダイレクトの失敗

### 4.1 フック

| 契約 | 確認した実装 | 確認の方法 |
| --- | --- | --- |
| `launched` の nonce・世代・プロセスの同一性 | 最初の `new_thread` で、番号と `GetProcessTimes` の生成時刻（Rust と同じ整数の換算）を `gen/<世代>.launched.json` に、環境変数の nonce と一緒に公開。上書きしない（`os.rename` は既存の名前を置き換えない） | `gdb_the_hook_records_the_program_as_atc_finds_it_and_waits_for_go`（`Process::find` で見つかる） |
| `go` の欠損・拒否・不一致・期限切れ | `main` に着いたときだけ、5 ms おきに最大 10 s。nonce が違う・`proceed` が真でない・所有者のロックが空いた・期限切れ・読めない、はすべて失敗 | `gdb_the_hook_keeps_the_program_before_main_without_a_permission`（4 通りとも `failed`、`main` に着かず、続行しても終了コード 1） |
| 所有者の消失 | ロックを共有で取ろうとし、取れれば消失（ホストの `is_locked` と同じ判定）。開けない・ほかのエラーは例外で、失敗として止める | 同上の「owner gone」 |
| 記録したプロセスと違うプロセス | `main` で調べたプロセスが記録と違えば失敗（同じ GDB の 2 つ目のプログラムを含む）。最初の `new_thread` で接続を外すので、記録は 1 度だけ | `gdb_the_hook_lets_no_other_program_of_the_same_gdb_past_main` |
| 失敗の公開とプロセスの終了 | `fail` は 1 度だけ `failed` を公開し（失敗しても続ける）、番号と生成時刻を確かめてから `TerminateProcess`。ブレークポイントで止めたまま（`stop` が真）。`stop` の中の例外も止める側 | 同上 |
| 環境変数がプログラムに渡らない | `ATC_DEBUGGER_` で始まるものをすべて `unset environment` | プログラムのコンストラクタが変数を見つけたら書く印が出ない（実機） |
| 利用者のブレークポイントを飛ばさない | 内部のブレークポイントは `internal=True`・`main` だけで、許可の後は偽を返す。同じ番地の利用者のブレークポイントは別に評価される | `gdb_breakpoints_before_and_at_main_stop_and_a_long_stop_before_main_passes` |
| コンストラクタの中で長く止まれる | `go` を待ち始めるのは `main` に着いてから。所有者は `launched` と接続の確認の後すぐに `go` を書くので、`main` に着いたときには置かれている | 同上（16 s の停止） |
| libstdc++ のプリンタの保護 | 失敗は `<error: …>` の値にし、`map` のヒントを持つものは要素の数を隠す。システムの `gdbinit` が登録したものは設置時に、オブジェクトファイルごとのものは `new_objfile` で包む | 実機（`vector`・`map`・`set`・`unordered_map` の全要素） |

`main` より前の初期化・コンストラクタが確認の前に動くことは、仕様 5.3 の保証しない範囲のままで、実装も文書もそれを変えていません。

### 4.2 包みと設置の失敗

包みは、本体を 16 進の文字列として持ち、`compile`・`exec` して、何であれ例外なら `os._exit(9)` します。本体の構文の誤りは `compile` の `SyntaxError`、デコードの誤りも含めて `except BaseException` に入るので、GDB が自分で本体を解釈して誤りを飛ばすことはありません。包みの文字列は固定の書式と 16 進の数字だけで作られ、本体の内容によって包み自体の構文が崩れることもありません。実機で、構文の誤り・設置中の例外・nonce の変数がない・セッションのディレクトリがない、の 4 通りすべてで GDB は 9 で終わり、プログラムは作られませんでした（このレビューでも再実行）。

包みの外に残るのは、GDB がファイルを読むことと、包みの先頭の `import os`（Python の起動時に読み込み済みで、失敗しない）だけです。

| 経路 | 結果 |
| --- | --- |
| GDB が `-x` のファイルを読めない | **GDB は警告だけ出して続ける**（このレビューで実測: `gdb -nh -q -batch -x <ないファイル> -ex "echo …"` は終了コード 0 で次のコマンドを実行した）。包みは動かないので、フックなしで実行が続き得る |
| 製品の経路でそうなるか | ならない。ホストは `create_new` でファイルを作って書き、書けなければ GDB を起動しない。その後、読み取り共有だけ・リパースポイントを開かない形で開き直し、開けなければ起動しない。開いている間は、消す・名前を変える・書く・共有なしで開くことは誰にもできず、GDB の読み取りの共有とは両立する。保持はホストがアダプタを見張り終えるまで（`run_adapter` の終わり。GDB が終わるか、所有者が消えるまで） |
| 作ってから開き直すまでの間 | 外から消されれば開き直しが失敗して起動しない。置き換えられた場合は、同じ利用者による非公開のディレクトリの改変で、保証の範囲外 |
| 公開の途中の失敗 | フックの公開は一時ファイル → 置き換えない rename。失敗すると一時ファイルを消して例外になり、`created` では失敗の記録とプロセスの終了へ、設置中なら包みが GDB を終わらせる。所有者の `go` も同じ形で、途中のファイルは見えない |
| システムの `gdbinit` で `script-extension` を変えた場合など | MSYS2 の環境の設定を利用者が変えた場合で、保証の範囲外 |

多重の防御として、`-x` の後に、フックが設置できた印を確かめて、なければ `os._exit(9)` する `-ex "python …"` を足すことを勧めます（R-1）。このレビューで、印がないときに GDB が 9 で終わり、後のコマンドを実行しないことを実測しました。

### 4.3 パイプとリダイレクトの失敗

GDB 17.2 は、リダイレクトの一部に失敗した場合も、別のプロセスが先にパイプを開いた場合もプログラムを作ります（実装担当の実測。このレビューでも `launched` が書かれることを再現）。以前の想定（WC-4 レビュー 5.3）とは違いますが、`go` の条件はこの想定に頼っていません。

| 確認事項 | 結果 |
| --- | --- |
| 不正なパイプのクライアントに `go` を許可しない | 所有者は、`launched` の後、両方のパイプが接続されていて閉じていないこと、記録したプロセスとクライアントが同じ Job の一員であることを確かめてからでないと `go` を許可しない。先に開いたプロセス（Job の外）は照合で拒否される。どちらの試験でも、所有者は接続の期限（5 s）で拒否の `go`（`proceed: false`、理由「the program could not be started: its output could not be connected」）を書き、フックはその理由を `failed` に書いた |
| リダイレクトに失敗したプログラムが `main` より先へ進まない | フックがその拒否を `failed` に書き、プログラムを終わらせて `main` の前で止めた。`main` に着いた印は出ない |
| 既存の Job・台帳による回収 | どちらも `LaunchFailed`（失敗の終わり）で完全回収、セッションは削除された |
| 古い世代のパイプ・出力の流用 | パイプは世代ごとに、古い世代の停止の証明の後で作り直す（WC-4）。Restart の実機で、世代 1 と 2 の出力が混ざらない |
| 接続の時刻を同一性の証明としない | `check_clients` は Job の一員であることを条件にし、時刻は番号を受け継いだプロセスを除くだけ。回収はこの照合に頼らない（WC-4 R1 5.3 のまま）。GDB が自分でパイプを開くので、クライアントは GDB（Job の一員）になる |
| 確認不能なプロセスを回収済みとしない | 回収は所有者自身の台帳の証明だけで決まる（WC-3・WC-4）。WD はこの判定を変えていない |

リダイレクトに失敗したプログラムの `main` より前の出力の行き先は、確かめていません（実装担当の 16.6 のまま）。5.3 の保証しない範囲です。

### 4.4 OpenProcess の失敗と `failed` の公開の失敗

- フックが止めたプロセスを特定できない（`OpenProcess`・`GetProcessTimes` の失敗）場合、フックは終わらせられずに `main` で止めたままにし、`failed` を公開します。所有者は `launching()` がある間（`go` を出した後の Active を含む）毎回 `failed` を読み、`Session` は許可の後でも `LaunchFailed` でセッションを終えます（`a_launch_that_fails_after_the_permission_is_still_a_failure`）。終わりはエディタへの依頼と、応答がなければ所有者による Job の終了で、有限です（実機の GDB の無応答で約 5.1 s）。その間に利用者が続行すると `main` より先へ進み得ます（実装担当の 16.13 のとおり）。
- `failed` の公開も失敗した場合（ディスクの異常など）、所有者は失敗を知りません。プロセスを終わらせられていれば、続行しても終了コード 1 で終わるだけです。特定もできず公開もできない二重の失敗のときだけ、続行で `main` より先へ進み得ます。同じ利用者の自分のプロセスについての、通常は起きない組み合わせなので、仕様の制限に書き足すだけにしました（R-5）。

## 5. Q-1・S-8・N-5

### 5.1 Q-1

`Permitted::check_program` は、最初に調べた `launched` と結果の組を持ち、同じ記録（nonce・`ProcessId`）にだけ結果を返します。許可した要求の nonce と違う記録は、Job の一員でも調べずに失敗、調べた後に違う記録が来れば以前の結果を使わずに失敗です。`launched` は上書きできない公開なので、違う記録は非公開のファイルが外から変えられたことを意味し、失敗でセッションを終えるのは安全側です。

回帰テスト `what_was_found_out_about_a_program_belongs_to_its_record_alone` は、Job の一員と一員でないプロセスを実際に作り、(1) 正しい記録の受け入れと繰り返し、(2) 一員の結果の後の、別のプロセス・別の nonce の記録の拒否と、拒否の後も正しい記録の結果が変わらないこと、(3) 別の nonce の記録を先に読んだ後の、正しい記録の拒否、を確かめます。実装担当の変異 M1（nonce を見ない）は (3) の最初の `unwrap_err` で、M2（記録を見ずに以前の結果を返す）は (2) の最初の `unwrap_err` で失敗するので、どちらも検出は妥当です。

### 5.2 S-8

試験（`gdb_measure_how_often_the_end_of_a_session_is_proved`）は、製品の所有者・ホスト・GDB を使い、5 条件（通常、子を残す、それぞれ全プロセッサに負荷、実行中の Stop）で、`Completion.reclaim == Reclaimed`（所有者自身の台帳の証明がすべての Job でそろい、`reclaimed.json` を公開した場合だけ）を数えます。ホストの `result` の `left.reclaimed` は所有者の証明と独立に数え、読めなかった回も別に数えます。時間は、プログラムの終了（`exited` を受けた時点）または Stop の依頼から、セッションの完了（削除を含む）までで、テスト側の DAP の往復も含みます。判定と測り方は妥当です。

このレビューでは、各条件 3 回（計 15 回）だけを再実行しました（全面的な再実行はしない指示による）。

| 条件 | 完全回収 | ホストの記録 | 終わりまで（最小・中央・最大） |
| --- | --- | --- | --- |
| 通常 | 3/3 | 3 回とも reclaimed | 65・66・68 ms |
| 子を作ってすぐハンドルを閉じる | 3/3 | 同上 | 62・63・63 ms |
| 通常、全プロセッサに負荷 | 3/3 | 同上 | 137・138・171 ms |
| 子を作る、全プロセッサに負荷 | 3/3 | 同上 | 216・242・258 ms |
| 実行中に atc から終了 | 3/3 | 同上 | 67・70・70 ms |

実装担当の 100 回（回収未確認 0、負荷のある通常の場合の最大 2.17 s）と合わせて、通常の利用で回収未確認が頻繁に起きることはなく、**公開の前の追加の改善は不要**と判断します。負荷のある状態の終わりは最大 2 s 程度で、Restart の交代の期限（`REPLACEMENT_LIMIT` の 5 s）の半分に届かないので、今は問題になりません。ただし Restart の交代そのものは負荷の下で測っていないので、WF で実際のエディタと一緒に測ってください（9 章）。

### 5.3 N-5

`gdb_measure_one_handle_for_the_input_and_the_output_of_the_host` は、双方向の名前付きパイプの同じハンドルをホストの標準入力と標準出力に渡します。このレビューでも、ホストは GDB を起動し（`process` の記録あり）、GDB は 20 s たっても `initialize` に答えず、atc からセッションを終えると、エディタ側にパイプの終わりが届き、完全回収になりました。安全に終わる・回収できることは確認できました。GDB が答えない原因は推定のままです。実際の VS Code が渡す標準入出力の構成は WF で確かめる事項として残します。

## 6. テストと検証

すべて PowerShell から、kill-on-close の Job に自分から入るスクリプトで、期限を付け、出力をファイルに書いて実行しました。終わった後に、テストの GDB・プログラム・`ping` が残っていないこと、一時ディレクトリが残っていないこと、実際の `%LOCALAPPDATA%\atc\debugger` にセッションがないことを確かめました。

| 検証 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `git diff --check` と新しいファイルの空白 | 成功 |
| `cargo build --locked --all-features` | 成功（実機のテストの前提） |
| デバッガの単体テスト（`cargo test --locked --all-features --bin atc debugger`） | 成功 290、失敗 0、無視 33 |
| 実機のテスト（`cargo test --locked --all-features --bin atc gdb_ -- --ignored --test-threads=1`、`ATC_TEST_GDB_ROUNDS=3`） | 17 件と子プロセス用の補助 1 件がすべて成功（181 s）。GDB 17.2・GCC 16.1.0（MSYS2 UCRT64） |
| `cargo check --locked --all-features` | 成功（警告なし） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 12 件は変更していないファイル（`commands/stress.rs`・`commands/watch_tui.rs`・`stress.rs`・`tui/view.rs`・`workspace.rs`）の既存のもの |
| `aarch64-apple-darwin` 向けの `cargo check`・`clippy`（`--all-targets --all-features`。C コンパイラの代わりを使う） | 成功。`check` の警告は macOS だけの既存の `settings_store.rs:223` だけ、`clippy` はそれと上の 12 件。デバッガのコードに警告はない |
| 全体のテスト（`cargo test --locked --all-features --no-fail-fast`） | 結合テストはすべて成功（`debugger_cli.rs` の Windows の拒否を含む）。単体テストは成功 2778、失敗 1、無視 49。失敗は WC-2 の `debugger::platform::windows::job::tests::a_host_that_is_ended_while_it_starts_processes_leaves_none_outside` で、原因はテストの補助の誤り（下）。単独で 3 回続けて成功 |
| GDB の `-x` が読めない場合の動作（4.2） | 警告だけで続く。後の `-ex` の印の確認で 9 で終わる |

全体のテストの 1 件の失敗について: WD はこのテストのファイルも、`job.rs`・`spawn.rs` も変えていません。テストは、ホストが終わった後に、親のプロセス番号がホストの番号と同じプロセスを「ホストが作った子」として集め（補助の `children`）、Job の外のものは自分で終わるのを 30 s 待ちます。失敗の報告にあったプロセス（番号 80984、開始 2026-12-15 13:29:31）は、調べると、同じ時刻に始まった Discord（この PC で利用者が使っているアプリ）でした。Windows が記録する親の番号は作成時の値のままです。Discord の記録上の親（番号 148244）は既に存在しないので、Discord を起動して終わったプロセスの番号を後の回のホストが受け継ぎ、無関係な Discord がホストの子に数えられたと判断しました。`children` が開始の時刻を比べない（親より前に始まったプロセスを除かない）テストの誤りで、製品の問題でも WD の回帰でもありません。修正（親の開始より前に始まったプロセスを除く）は WD の範囲の外なので、このレビューでは変えず、申し送りにしました（9 章）。

実機のテスト 17 件が製品の経路を使うことは、コードで確かめました。所有者はテストのプロセスの中で `start_with`（`select` だけを迂回し、それ以外は `start` と同じ経路）から動き、ホストはビルドした `atc.exe debugger adapter-host`（`LOCALAPPDATA` だけをテストの状態ディレクトリに向ける）、GDB は `check_environment` が見つけたもので、ホストが `gdb.json` から起動します。ソースより古い `atc.exe` では失敗します。エディタの役（DAP・通知）だけをテストが演じます。フックだけの 4 件（`Bare`）は、所有者の代わりをテストが務め、GDB をホストと同じ引数・環境・製品のフックで直接起動します。

重点の契約の対応:

| 契約 | テスト |
| --- | --- |
| ブレークポイント・ステップ・変数表示 | `gdb_a_run_stops_steps_shows_values_and_ends`、`gdb_breakpoints_before_and_at_main_…` |
| 正常終了・非ゼロ終了・Stop・Restart | 同上、`gdb_a_restart_…`（7）、`gdb_atc_ends_a_session_whose_program_runs`、`gdb_an_abort_and_an_access_violation_stop_and_end` |
| GDB・ホスト・所有者の消失 | `gdb_a_crash_of_gdb_or_its_host_and_a_hung_gdb_are_reclaimed`（`AdapterFailed`・`HostLost`）、`gdb_the_end_of_the_owner_ends_the_run_and_a_later_atc_removes_it` |
| GDB の無応答で有限に終わる | 同上（全スレッドを止めた GDB。`Requested`、約 5.1 s） |
| 子プロセスを残すプログラムの回収 | `gdb_a_child_that_the_program_leaves_ends_with_the_job`、S-8 |
| 終了理由と回収の結果の独立 | 上のすべてで、`reason` と `reclaim` を別々に確かめている（失敗の終わりでも完全回収） |

実装担当の変異 6 件は再実行していません（指示による）。テストを読んで、M3（包みが GDB を終わらせない）は `gdb_a_hook_that_cannot_be_installed_…` の終了コード 9 の比較で、M4（拒否でも続ける）は `failed` を待つ期限で、M5（ASCII を見ない）は `tool_path` の `NotAscii` の比較で、M6（変数を外さない）は `gdb_the_hook_records_…` の標準エラーの完全一致で検出されることを確かめました。

NOT RUN:

- 実際の VS Code・WE の拡張機能、実際の統合ターミナルを閉じる操作（WE・WF）。
- UNC のパスの実際の共有での拒否（単体テストだけ）。
- GDB 18.1・GCC 16.2（導入していない）。17.2 以外の版の実際の動作。
- Restart の交代を負荷の下で測ること（WF）。
- macOS のテストの実行と macOS 実機の回帰（後続）。
- 昇格した CI の runner での WD の実行（push の後の CI。完了は待たない）。管理者の権限での実行。
- OS の再起動・休止状態からの復帰。
- S-8 の 100 回と変異 6 件の全面的な再実行（指示による）。

## 7. macOS への影響

`cfg` による分離に加えて、共通の部分を読みました。macOS の動作は変わっていません。

- `owner.rs`: `start` は `select` の後に `start_with` を呼ぶだけで、`Store::open()` と同じ場所を `open_at` で開く。macOS の `check_environment(kind)` と警告の扱いは同じ。`ToolPaths` は macOS では `Resolved` のパスそのものなので、エディタの照合と要求の値は同じ。
- `prepare/cpp.rs`: `PROGRAM` は macOS では `main`、`for_tools` はパスをそのまま返すので、g++ の引数は以前と同じ。`tmp` を消す前に閉じる変更は、Unix では結果が同じ。PE の解析は Windows とテストだけ（テストは両 OS で動く）。
- `adapter.rs`: macOS の `system` は変わらない。

## 8. 必須の修正と任意の改善

**必須の修正: なし。**

| 番号 | 内容 | 影響と扱い |
| --- | --- | --- |
| R-1 | GDB は `-x` のファイルを読めないと警告だけで続け、フックなしでプログラムを動かし得る（4.2 の実測）。包みはこの場合を扱えない | 製品の経路では、ホストがファイルを作って読み取り共有だけで開いたまま GDB を起動するので起きない。多重の防御として、フックが設置の最後に印（例: `gdb` のモジュールの属性）を付け、`-x` の後の `-ex "python …"` がそれを確かめて、なければ `os._exit(9)` する（実測で 9 で終わる）。一般に公開する前（WE か WF）に入れてよい |
| R-2 | `gdb.json` はパスだけを記録し、中身の同一性は確かめない。セッションの間に GDB が更新されると（`pacman -Syu` など）、後の Restart で、確かめていない版が警告なしに動く | フックの確認と機能の要件（なければ設置の失敗で 9）は毎回働くので、安全性は変わらない。必要ならホストで版を確かめ直すか、サイズと更新時刻も記録する。WF で扱いを決める |
| R-3 | GDB の機能の確認（最大 20 s）は取消を受け付けない（`execute_in` に `is_cancelled` を渡していない） | 開始中の Ctrl+C が最大 20 s 遅れるだけ。`execute_with_cancel_in` に替えれば済む。WE 以降でよい |
| R-4 | ホストの「アダプタの cwd がセッションの中なら起動しない」検査は、`Program.directory`（ツール用のパス）と、`%LOCALAPPDATA%` から組み立てたセッションのパスを比べる。8.3 の名前・ジャンクション・大文字小文字の違いがあると、中でも一致しない | GDB の `bin` はセッションより前に見つけた `gdb.json` の値で、セッションの中にはなり得ないので、今は到達しない。同じ形（正規化したパス）で比べるのが望ましい |
| R-5 | フックが止めたプロセスを特定できず、`failed` も公開できない二重の失敗では、所有者は失敗を知らず、利用者が続行すると `main` より先へ進み得る。フックだけの実機テスト（`Bare`）は GDB を Job に入れずに起動し、テストが途中で失敗すると GDB とプログラムが残り得る | どちらも通常は起きない。前者は仕様 16.13 の制限に書き足した。後者は、実機のテストを専用の Job の中で実行する手順（16.8）で足りる |

## 9. WE・WF への申し送り

仕様 16.14 の表に加えて:

| 段階 | 事項 |
| --- | --- |
| WE | `gdb` の起動設定で、`launch` に `env` を渡さない（GDB は `env` があるとプログラムの環境を空にしてから設定するので、`PATH` の C++ ランタイムが外れる）。R-1 を公開の前に入れるかの判断。Q-3、異常終了の後の `disconnecting` の抑制（公開の必須条件）は変わらない |
| WF | 実際の VS Code が渡す標準入出力の構成（N-5）。S-8 を実際のエディタで、Restart の交代を負荷の下で（`REPLACEMENT_LIMIT` との余裕）。R-2 の扱い。Q-2。GDB 18.1・GCC 16.2（導入は別に承認）。再起動・休止状態（C-8、別に承認）。実際の統合ターミナル |
| 次の macOS の確認 | WD の共通の変更（`start_with`・`ToolPaths`・`prepare/cpp.rs`）を含めた macOS のテストの実行と実機の回帰 |
| テストの修正（段階を問わない） | `job/tests.rs` の `children` が、親のプロセス番号の受け継ぎで無関係なプロセスを子に数える（6 章）。親の開始より前に始まったプロセスを除けば直る。WC-2 からのテストの誤りで、製品は変わらない |
| 将来のアーキテクチャ改善 | 変えない（ロードマップの方針どおり、共通化は完成の後） |

公開の条件（`select` の有効化は WE・WF の後、`REMOVES_AFTER_RESTART = false`、WE の異常終了の後の `disconnecting` の抑制）は変えていません。

## 10. 文書

- `DBG1_WINDOWS_SPEC.md`: 冒頭・11 章の WD の行・16 章の状態を「R1 で承認、WD は完了」に改め、16.13 に二重の失敗の制限（R-5）と、`-x` を読めない場合の GDB の動作（R-1）を加えた。
- `DEVELOPMENT_ROADMAP.md`: 冒頭と DBG1-W の行を現在の状態（WC・WD は完了、WE 以降は未着手）に改め、WD の節をレビュー済みにして、R-1〜R-4 の申し送りを加えた。
- `INVARIANTS.md`: WD の項に、ホストがフックを開いたまま GDB を起動すること（包みの保証の前提）を加えた。
- 内部文書の索引: このレビューの記録を加え、仕様の状態を改めた。
- `ARCHITECTURE.md`: 実装担当の変更のままで、このレビューでは変えていない。

## 11. コミット

製品の必須の修正がないので、指示どおりに、実装担当の変更・このレビューの記録と文書の更新を 1 つのコミット（`feat: integrate GDB DAP for Windows debugger`）にし、通常の push を行います。CI の完了は待たず、ポーリングもしません。WE への着手、merge、force push、リリース、管理者の権限での実行、GDB・GCC の更新や導入、OS の再起動・設定の変更は行っていません。
