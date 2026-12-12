# DBG1-M: macOS の最小縦切りの検証記録

開発者向け。2026-12-12 に `feat/interactive-debugger`（`023eb5b` に DBG1-M の未コミットの変更を加えた作業ツリー）で行った検証の記録です。仕様は [DBG1_SPEC.md](DBG1_SPEC.md) にあります。2 章の結果は、同日の独立レビュー R1・R2 の指摘（[DBG1_REVIEW_R1.md](DBG1_REVIEW_R1.md)、[DBG1_REVIEW_R2.md](DBG1_REVIEW_R2.md)）を直した後のコードで実行したものです。それより前のコードでだけ実行した検証は、2.3 に分けました。最終の独立レビュー R3 は製品コードを変えておらず、その検証は 2.4 に分けました。この作業ツリーを、文書の更新だけを加えて DBG1-M としてコミットしています。PoC ではなく、製品コード（`atc` のバイナリと `extensions/vscode`）を通した結果です。

## 1. 環境

| 項目 | 内容 |
| --- | --- |
| OS | macOS 26.6.2、Apple silicon。Developer mode は有効 |
| デバッガ | Command Line Tools の `lldb-dap`（lldb-1703、埋め込みの Python は 3.9） |
| コンパイラ | 既定の `g++`（Apple Clang）。Homebrew の g++-16 は 1 回だけ確認 |
| VS Code | 1.142.0。検証ごとに新しいプロファイル・拡張機能ディレクトリ |
| Rust・Node.js | 1.97.1・22.17.0 |

検証の道具は [tools/debugger-check/](../../../tools/debugger-check/README.md) です。検証ごとに Contest・状態・設定・プロファイルを新しく作り、終わると消します。すべての待ちに時間制限があり、動いているプロセスかセッションのファイルが残ると失敗にします。ゾンビは別に数え、検証ごとに決めた数（通常は 0）と違えば失敗にします。利用者の VS Code・設定・拡張機能・atc の状態は使いません。

## 2. 結果

| 対象 | 結果 |
| --- | --- |
| `check.py`（実 CLI・ホスト・フック・ガード・lldb-dap。エディタは代役） | ゾンビを残さない 43 件すべて成功。残す 5 件は **NOT RUN**（2.3） |
| `vscode.py`（上と同じ構成に、実 VS Code と拡張機能） | ゾンビを残さない 13 件すべて成功。残す 1 件は **NOT RUN**（2.3） |
| Rust の単体・契約テスト（デバッガ関連 116 件と `tests/debugger_cli.rs` 5 件を含む全体） | 成功 2652、失敗 0。無視 18 件は以前からのもの |
| 拡張機能のテスト（`node --test`） | 22 件すべて成功 |
| `cargo fmt --check`、`cargo check`、`cargo clippy`、`git diff --check` | 成功。警告は変更していないファイルの既存のものだけ |
| Windows での実行、Windows 向けのビルド | **NOT RUN**（6 章） |

### 2.1 完了条件

根拠に挙げるのは、最終のコードで実行して成功した検証だけです。

| 条件 | 根拠（`check.py`・`vscode.py` の検証名） |
| --- | --- |
| CLI から Contest・問題・ソース・Sample を指定 | `primary_source`、`numbered_and_named_sources`、`linked_contest_directory`、`wrong_targets` |
| 通常の実行とは別のデバッグ用バイナリ | `a_normal_test_can_run_meanwhile`、`a_build_without_debug_information` |
| VS Code の標準 UI でデバッグ | `debug_in_the_window`（停止、現在行、ステップ 3 種、Locals、`vector`・2 次元 `vector`・`map`・`set` の展開。画面の DOM で確認。画像は 3 章） |
| Sample が stdin に入る。EOF | `primary_source`（最後まで読んで終わるプログラム） |
| 可視の別ターミナルが不要 | `debug_in_the_window`（ターミナル 0 個、`runInTerminal` の要求なし） |
| stdout・stderr を別々に取得。停止中も見える | `primary_source`、`debug_in_the_window` |
| Restart で同じ Sample を再供給。再ビルドしない | `restart_gives_the_same_input_to_the_same_binary`（ソースと Sample を壊した後も同じ結果）、`restart_in_the_window` |
| Restart の前後の出力が混ざらない | `restart_while_running`（出力し続けている最中の Restart）、`restart_in_the_window` |
| CLI・所有者・エディタの終了 | `interrupt_while_stopped`、`atc_is_killed`、`stop_in_the_window`、`the_extension_host_is_killed`、`the_window_is_closed`、`vscode_is_killed` |
| エディタが終了に応じなくても強制終了 | `a_second_interrupt_does_not_wait`（4 s 未満）、`termination_of_atc_by_signal`、`an_adapter_that_stays_after_the_editor_disconnected`（10 s で打ち切り、失敗にしない） |
| `lldb-dap`・`debugserver` 自身が応答しなくても強制終了 | **最終のコードでは未確認**（2.3）。強制終了の経路は上の行と同じ [コード] |
| 終了理由と回収の結果の区別 | `an_adapter_that_ends_before_it_starts_anything`（失敗・完全回収）、`a_host_that_hangs_is_reported_as_unconfirmed`（依頼による終了・回収未確認）、`the_reason_of_the_end_and_what_is_left_do_not_change_each_other`（契約テスト。警告付き回収を含む組み合わせ） |
| 同時に 1 セッション | `a_second_session`、`a_session_waits_for_the_end_of_the_one_before`、`no_session_starts_while_descendants_of_an_earlier_one_run`、`files_that_disappear_prove_nothing`、`a_session_waits_until_the_former_owner_needs_its_files_no_more` |
| 既存機能の回帰なし | 全体のテスト、`a_normal_test_can_run_meanwhile` |

### 2.2 異常系

無応答は、ホスト・ガード・atc・起動前の `lldb-dap` への `SIGSTOP` で決まった位置に作りました。デバッグ中の `lldb-dap`・`debugserver` を止める検証は 2.3 です。

| 状況 | 結果 |
| --- | --- |
| 問題・ソース・Sample がない、C++ 以外、Stress Helper、パスの指定 | ビルド前に理由付きで失敗。状態ディレクトリも作らない |
| コンパイルエラー、Ctrl+C でコンパイルを取消 | 診断を表示。コンパイラの子まで終了し、何も残らない |
| 開発ツールなし（`DEVELOPER_DIR` で再現） | 理由と導入方法を表示。ビルドしない |
| 拡張機能の未導入・未起動・別の Workspace・版の不一致 | 4 つを別のメッセージで区別 |
| 拡張機能の無応答、受け付けた後の停止 | 15 s・30 s で打ち切り |
| VS Code が `atc` を見つけられない、ソースに未保存の変更がある | 拡張機能の理由が CLI に出る |
| FIFO を通常ファイルに置き換え | フックが起動前に検出。プログラムは動かない |
| 片方の stdout・stderr だけ接続 | 所有者が起動を許可しない（契約テスト） |
| 以前の成功ファイルが残っている | nonce が合わず使われない。起動は失敗として終わる |
| 起動途中に atc が無応答 | フックが 10 s であきらめ、プログラムは作られない |
| Restart の途中の終了 | 新しい世代は動かない |
| 出力の上限超過、無限出力、読まれない端末 | 8 MiB で切り、読み続ける。プログラムは止まらない |
| atc・ホスト・ガードの片方の `SIGKILL` | 子・孫まで終了。ホスト・ガードは失敗として理由を表示 |
| デバッグ中の `lldb-dap`・`debugserver` の `SIGKILL` | 最終のコードでは **NOT RUN**（2.3）。判定は契約テスト（`a_program_that_the_debugger_lost_is_a_failure` など）で確認 |
| ガードの両方の `SIGKILL` の後、プログラムが子孫を残して終了 | 回収未確認。残ったプロセスの番号を表示。それらが終わるまで次の開始を拒否。通常の `atc test` は動く |
| 実行中にセッションのディレクトリを削除（ホストは停止） | 回収未確認。次の開始も拒否し、OS の再起動を案内 |
| atc がロックを放した後、回収の完了に気づく前に次を開始 | 次のセッションが待つ。以前の atc のファイルは消えない |
| ガードが起動しない、少し遅れて失敗する | 失敗。「started」も終了コードも表示しない |
| 起動前の `lldb-dap` の終了、VS Code の環境だけに開発ツールがない | 失敗。理由を表示 |
| 起動の 6 つの段階それぞれでの強制終了 | 完全回収。プログラムの出力なし |
| 同時に 2 つ目を開始 | 拒否 |
| 前のセッションのホストが止まっている間の開始 | 10 s 待って理由付きで拒否。通常の `atc test` は動く。ホストが再開すれば開始できる |
| ビルド中に atc を `SIGKILL`、すぐ次を開始 | 始められる。コンパイラが使うファイルは残り、終わった後の開始時に消える |
| ビルド後・受付後のソースの保存 | 拒否 |
| `store.lock` を別のプロセスが持ったまま | 5 s で失敗。待機中の Ctrl+C も効く |

### 2.3 ゾンビを残す検証（最終のコードでは NOT RUN）

`lldb-dap` か `debugserver` を止める・落とす検証は、1 件ごとにゾンビを 1 個残します（4 章）。この Mac に多数のゾンビが残っているため、R2 の対応の後は 1 件も実行していません。以前のコードでの記録は次のとおりで、最終のコードの成功とはみなしません。

| 検証 | R1 の対応前 | R1 の対応後 | R2 の対応後（最終） |
| --- | --- | --- | --- |
| `the_adapter_is_killed`、`the_debug_server_is_killed` | 成功（ゾンビを数えない期待値） | 成功。警告付き回収 | NOT RUN |
| `an_adapter_that_does_not_answer` | 成功（同上） | 1 回。終了は確認できたが、ゾンビの数の期待値が 0 のままで失敗。1 に直した後は未実行 | NOT RUN |
| `stop_in_the_editor_without_an_answer` | 成功（同上） | NOT RUN。R2 は、このときのコードでは失敗する見込みとした（R2-2） | NOT RUN |
| `a_debug_server_that_does_not_answer`、`vscode.py` の `stop_in_the_window_without_an_answer` | 成功（同上） | NOT RUN | NOT RUN |

- `stop_in_the_editor_without_an_answer` と同じ経路（終了依頼の後、アダプタが残り、atc が強制終了する）は、ゾンビを残さない `an_adapter_that_stays_after_the_editor_disconnected` で確かめました。違いは `lldb-dap` が停止しているかどうかだけです。
- 既定では実行しません。`--all` か名前の指定で実行します。期待値のゾンビ 1 個は、4 章の実測に基づきます。

ゾンビの数は、R1 の対応の間に 53 個から 60 個、R2 のレビューの間に 61 個、R2 の対応の間に 62 個になりました。最後の 1 個は、修正前の動作を確かめるために R2 の時点のバイナリで検証を失敗させた後始末によるものです。最終のコードの検証では増えていません。

### 2.4 独立レビュー R3 の検証

2 章と同じコードで、レビュー担当が独立に実行した結果です（[DBG1_REVIEW_R3.md](DBG1_REVIEW_R3.md) 5 章）。

| 対象 | 結果 |
| --- | --- |
| Rust 全体 | 成功 2652、失敗 0、無視 18（以前からのもの） |
| 拡張機能のテスト | 22 件成功 |
| `check.py` | 関連する 24 件が成功。残りは実行していない |
| `vscode.py` | 関連する 8 件が成功。残りは実行していない |
| `cargo fmt --check`、`cargo check`、`cargo clippy`、`git diff --check` | 成功 |
| ゾンビを残す 6 件、Windows、Developer mode が無効な実機 | **NOT RUN** |

ゾンビは増えていません。

## 3. 実際の画面

`vscode.py --images` で画像を取れます（リポジトリには保存していません）。画像は R1 の対応前に目で確認したもので、その後は画面の DOM を検証が毎回照合しています。確認したのは、停止行の強調、`A.cpp` の行 26、Locals の展開、標準のデバッグツールバー、パネルとターミナルが開かないことです。ブレークポイントの一覧には、停止しているのに中空の円（未検証）が出ます。Apple 版 lldb-dap が起動直後に `verified: false` を送るためで、DBG0-M で確認済みの表示だけの問題です（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 7 章の表）。

## 4. 調査時から変わった前提

**強制終了したデバッグ対象のゾンビは、回収されません。** DBG0-M の記録（[MACOS_POC_RESULTS.md](MACOS_POC_RESULTS.md) 9.4）は「親が回収するまで」としていましたが、そのときのゾンビ 18 個が約 12 時間後も残っていました。OS の再起動まで残ると見ています [推定]。

ブレークポイントで止まったプログラム（状態 `SX`）で測った結果です [macOS実機]。

| 終わらせ方 | 結果 |
| --- | --- |
| `lldb-dap` に `SIGKILL`・`SIGTERM` | `debugserver` が約 2 s 後に自分で終わり、プログラムはゾンビ（親は 1）のまま |
| `debugserver` に `SIGKILL`・`SIGTERM`・`SIGINT` | すぐに同じ状態になる |
| `debugserver` に `SIGHUP` | 何も起きない |
| `lldb-dap` の中から `SBProcess.Kill()` | `debugserver` がプログラムを回収し、何も残らない |

これを受けて、仕様を 2 か所変えました。

1. ホストは `lldb-dap` を `SIGKILL` する前に、起動フックのスレッドにパイプで終了を伝え、LLDB にプログラムを終了させる（[DBG1_SPEC.md](DBG1_SPEC.md) 8 章）。Ctrl+C、SIGTERM、atc・ホスト・VS Code の強制終了ではゾンビが残らなくなった。`lldb-dap` か `debugserver` 自身が止まっている・落ちた場合は 1 個残る。
2. 「プロセスグループが空」ではなく「動いているプロセスがない」を回収の条件にした（同 9 章）。ゾンビだけのグループへの `kill(-pgid, 0)` は `EPERM` になる。ゾンビが残った場合は「警告付き回収」として数を表示する。

**`lldb-dap` の終わり方は、正常と異常の区別に使えます。** [macOS実機]

| 状況 | `lldb-dap` の終わり方 |
| --- | --- |
| Stop、プログラムの終了後の `disconnect` | 終了コード 0 |
| エディタが何も言わずにパイプを閉じた（Extension Host の異常終了、ウィンドウを閉じた） | `SIGABRT` |
| 起動に失敗した後、またはプログラムを作る前の `disconnect` | 自分では終わらない。VS Code がホストへ `SIGTERM` を送る |
| デバッグ中に `debugserver` が落ちた | 終了コード 0。プログラムの終了コードとして `-1` を報告する |

**`flock` を待つプロセスは、ロックが放されても気づかないことがあります。** [macOS実機] 同じロックを複数のプロセスが待つと、解放時に起こされるのは先頭の 1 つだけで、残りはその 1 つが取って放すのを待ちます。先頭が `SIGSTOP` で止まっていると、誰も気づけません。ホストとガードは所有者のロックを待っているので、ホストが止まるとガードがプログラムを終了させられませんでした。待ち続けるのをやめ、50 ms ごとに確かめる形に変えました。

ほかに確かめたこと:

- 所有者の生存確認は、拡張機能（Node.js に `flock` がない）から `atc debugger check` を呼ぶ形で成立した。
- 起動フックは `launchCommands` の 1 行（`script import ...; runpy.run_path(...)`）で渡せた。LLDB の初期化ファイルもコマンドの登録も要らない。
- フックのための環境変数は、デバッグ対象に渡らない。

## 5. 実装中に見つけて直した問題

| 問題 | 対処 |
| --- | --- |
| ゾンビだけが残ったグループを「回収未確認」と報告していた | 4 章の 2 |
| 起動の記録を書けずにフックが終了させたプログラムを、確認できないものとして扱っていた | `failed.json` にも PID と開始時刻を書く |
| 未保存の変更があると、画面の行とバイナリの行がずれる | 拡張機能が受け付けず、理由を返す |
| ホストが止まっていると、所有者が消えてもガードが動かない（R1 の M7 の原因の 1 つ） | 4 章の `flock` |
| ホストが落ちた直後に、巻き添えで終わったプログラムの終了コードを表示することがあった（競合） | ホストの消失を、エディタの通知より先に処理する |
| `debugserver` が落ちると、終了コード -1 の正常終了として表示していた | プログラムとの接続を失ったアダプタの異常終了として扱う |

R1・R2 の指摘で直したものは [DBG1_REVIEW_R1.md](DBG1_REVIEW_R1.md) と [DBG1_REVIEW_R2.md](DBG1_REVIEW_R2.md) にあります。

## 6. 制限と未確認

保証しない範囲は [DBG1_SPEC.md](DBG1_SPEC.md) 9.3 にあります。そのほかは次のとおりです。

- **Windows は NOT RUN**。共通部分の条件付きコンパイルだけを、作業ツリーの写しで `target_os = "macos"` を別の値に置き換えて確かめた（`cargo check --all-targets` とデバッガ関連のテスト 52 件が成功）。Windows のコンパイラ・実機では確かめていない。CI の Windows ジョブの結果を、マージの前に見る必要がある。
- Developer mode が無効な状態、Command Line Tools が入っていない実機、初回の権限ダイアログは未確認。無効の検出と警告、60 s の打ち切りは実装した。権限ダイアログの間に終了を求めると、OS の再起動までデバッガを使えなくなると見ている [推定]（[R3-1](DBG1_REVIEW_R3.md)）。
- 複数のウィンドウの排他は、拡張機能のテスト（受付を 3 つ動かす）で確かめた。実 VS Code の複数ウィンドウは DBG0-M の PoC でだけ確かめている。
- VS Code を Finder から開き、`XDG_STATE_HOME` をシェルの設定だけで変えている場合、拡張機能と atc の状態ディレクトリが食い違い、「拡張機能が動いていない」と表示され得る。
- g++-16（libstdc++）は、`vector` の表示、Restart、回収を 1 回確かめただけ。
- 実機の検証は CI で動かしていない（Developer mode と VS Code が必要）。
- 未構築のコンテナの表示、変数の値の差の表示は DBG0-M の記録のまま変えていない。

## 7. 利用と再現の手順

リポジトリのルートで実行します。`atc` が VS Code の `PATH` にない場合は、ユーザー設定の `atc.executablePath` に絶対パスを書きます。

```sh
cargo build --locked
code --extensionDevelopmentPath="$PWD/extensions/vscode" <Contest または Workspace のフォルダ>
# エディタでブレークポイントを置いてから、Contest のディレクトリで:
<リポジトリ>/target/debug/atc debugger start A --sample 1
<リポジトリ>/target/debug/atc debugger start D --source D.retry.cpp --sample 2
```

```sh
python3 -B tools/debugger-check/check.py
python3 -B tools/debugger-check/vscode.py --images <画像を置くディレクトリ>
(cd extensions/vscode && node --test)
```

ゾンビを残す検証は `--all` を付けたときだけ実行します（2.3）。

## 8. 後続フェーズへの申し送り

DBG1-W:

1. `platform/windows` に、`platform.rs` の冒頭に書いた 4 つ（ロック、受け口、ホスト、プロセスの同定）を実装する。契約は `owner_tests.rs` と同じ内容で確かめる。プロセスの照会が「存在しない」と「分からない」を区別すること、ホストの結果が終わり方（`end`）と残ったもの（`left`）を分けることも契約に含む。
2. Windows の GDB DAP は Restart でアダプタを作り直す。次の前提を、アダプタの種類による違いとして見直す。
   - `session.rs`: 2 つ目のアダプタを受け付けない。アダプタの終了をセッションの終了とする。切断から 10 s の期限は、新しいアダプタが現れても消えない。アダプタの終わり方から終了理由を決める（8.2）。
   - 世代番号を「Restart の回数 + 1」で求める（エディタの通知の対応づけ）。世代の要求元は起動フックではなくホストか拡張機能になる。
   - `receiver.js`: デバッグセッションの終了時に、そのセッションの登録を消す。
   - ガードの準備完了を起動の許可の条件にしている。Windows では Job Object への割り当ての完了に当たる。
3. `store.rs` の権限の検査は Unix だけ。Windows のアクセス制御を決める。`partial/` への rename と削除は、ほかのプロセスが中のファイルを開いていると失敗し得る（失敗は警告付き回収になり、次の開始時にやり直す）。`bridge::FileReference` の dev・ino も置き換える。
4. 拡張機能の `lib/protocol.js` は `O_NOFOLLOW` と `uid` を使う。`extension.js` は macOS 以外では何もしない。
5. 終了の順番を先に測る。4 章と同じ種類の問題（先に終わらせるプロセスで結果が変わる、アダプタの終了コードの意味、ロックの待ち方）がないか確かめる。`build.lock` は「子が継承したロックは、全員が終わるまで残る」という `flock` の性質を使っている。`LockFileEx` では別の方法が要る。契約は「ビルドに関わるプロセスがすべて終わるまで、ほかの atc が使用中だと分かる」こと（Job Object が候補 [推定]）。
6. R2 で加わった点。どれも Windows の実機では確かめていない。
   - VS Code は `disconnect` に応答がないと約 2 s で打ち切る。macOS では、アダプタ（ホスト）へ `SIGTERM` を送る。Windows では、アダプタのプロセスツリーを強制終了する [コード: R2 がインストール済みの VS Code を読解]。ホストが結果を書けず、通常の Stop が「ホストの消失」になり得る [推定]。ホストの記録に頼らずに、正常な終了と回収を確かめる方法が要る。
   - ホストの作業ディレクトリはセッションのディレクトリ（`extensions/vscode/lib/receiver.js` の `describe`）[コード]。Windows では、ホストが動いている間は `partial/` への rename も削除もできない見込み [推定]。作業ディレクトリを変えるか、ホストの終了を待ってから消す。`files.lock` と `owner.lock` もディレクトリの中にあるので、自分のロックを閉じてから消す順序を保つ。
   - GDB DAP の終了コードの意味（正常、異常、プログラムとの接続の喪失）と、終了の順番を実機で確かめる。macOS の「終了コード 0 は正常」「-1 は接続の喪失」（4 章）は `lldb-dap` だけの事実。
   - 「実行の停止を確認できなければ次を始めない」（[DBG1_SPEC.md](DBG1_SPEC.md) 6.2）を、Job Object の照会で満たせるか確かめる。終わったプログラムが残した子孫を、番号の再利用の影響なしに見つけられることが条件。
7. R3 で加わった点。共通部分のエラーメッセージに macOS 固有の表現が直接書かれているので、OS ごとに分ける [コード]: `types.rs` の `HOW_TO_RECOVER`（「restart macOS」）、`owner.rs` の拒否とゾンビの警告、`commands/debugger.rs` の結果の表示。ゾンビの警告のように、Windows に当たるものがない文もある。
8. 最初のコミットの CI で加わった点。エディタなどがセッションのディレクトリに書き込んでいる間の削除について、Windows 固有の回帰テストを加える。
   - Windows では、中のファイルが開かれている間、ディレクトリの rename が `PermissionDenied`（OS error 5）で失敗する [CI の Windows で確認]。`store.rs` の `writers_that_still_know_the_old_path_do_not_stop_a_removal` はこの rename の成功を前提にしていて失敗したので、Unix だけで実行するようにした。製品コードは変えていない。Windows のデバッガは未実装なので、利用者への影響はない。
   - 決めてから確かめること: 書き込みが続く間の `discard` の結果（再試行するか、失敗として報告するか）。失敗した場合も、セッションが不完全なまま「消えた」と扱われず、書き込みが終わった後の開始時に片づくこと。

DBG2:

1. `SessionHandle` の Command・Event・出力の取得を Debugger Service の公開操作に整理する。
2. 終了理由（`EndReason`）と回収の結果（`Reclaim`）は独立した値なので、TUI でも別々に表示する。
3. 回収未確認のセッションは次の開始を止める（[DBG1_SPEC.md](DBG1_SPEC.md) 6.2）。一覧・再確認・削除の操作と、確認の上で始める操作はまだない。今は OS の再起動が必要になることがある。知らない版の残骸は、再起動しても自動では消えない。
4. `ARCHITECTURE_OPTIONS.md` の旧い設計と 11・12 章の統合が残っている。
5. R3 の指摘（[DBG1_REVIEW_R3.md](DBG1_REVIEW_R3.md) 4 章）: R3-1 の修正（ここで直すことを推奨。期限は DBG3）、R3-2 の `lost.json` を置く時点の改善、R3-3 の `files.lock` の保持期間を確かめる回帰テスト。

DBG3:

1. **R3-1 の修正と検証を、正式配布の前に終える（必須）。**

DBG6:

1. ゾンビを残す 6 件（2.3）を、OS を再起動できるときに通しで確かめる。
2. Developer mode が無効な実機で、警告、権限ダイアログ、ダイアログの間の終了を確かめる。R3-1 の修正と検証は、これを待たずに DBG3 までに行う。
