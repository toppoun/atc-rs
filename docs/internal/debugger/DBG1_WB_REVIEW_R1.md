# DBG1-WB: 独立レビュー R1 の記録と対応

開発者向け。2026-12-12 に、DBG1-WB（共通の状態管理）の未コミットの実装（基準は `feat/interactive-debugger` の `0accad9`）に対して行った独立レビュー R1 の指摘と、その対応の記録です。現在の動作は [DBG1_SPEC.md](DBG1_SPEC.md) と [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 14 章が正本です。

**WB の正式な完了はまだ承認されていません。** 対応の確認、コミット、両 OS の CI、macOS 実機の検証（7 章）が残っています。

> 追記（2026-12-13）: 上と 8 章は R1 の対応の時点の記述です。その後、残っていた検証を終え、WB の正式な完了が承認されました。最新の結果は [DBG1_WB_MACOS_RESULTS.md](DBG1_WB_MACOS_RESULTS.md) にあります。

根拠は **[実測]**（動かして確認）、**[コード]**（読解）、**[契約テスト]**（追加・既存のテストが確かめている）で区別します。

指摘の番号は、独立レビュー R2 の後に訂正しました。L-5 は「文書の古い記述」で、`NoticeReader` の件は番号のない追加指摘です。R2 の結果と、R2 で見つかった N-1 の対応は [DBG1_WB_REVIEW_R2.md](DBG1_WB_REVIEW_R2.md) にあります。

## 1. R1 の結論

| 判断 | 結果 |
| --- | --- |
| Critical・High | なし |
| 共通の状態管理の設計 | 条件付きで承認 |
| 必須の修正 | M-1 |
| 今回の対応を推奨 | L-1（小さな変更で直せる場合） |
| あわせて対応 | L-5（文書の古い記述） |
| 持ち越し | L-2（WE）、L-3・L-4（WC）、番号のない追加指摘（`NoticeReader`。WC） |

R1 の時点の検証の結果は次のとおりでした。

| 対象 | 結果 |
| --- | --- |
| Windows の Rust 全体 | 成功 2650、失敗 0、無視 16 |
| デバッガ関連・状態遷移（`session`） | 64 件・32 件成功 |
| 拡張機能（Windows） | 25 件中 3 件成功、22 件失敗。WB で加えた 3 件は Windows で動かない準備処理で失敗し、テストの本体は実行されていない |

## 2. 指摘

| 番号 | 指摘 | 対応 |
| --- | --- | --- |
| M-1 | `NewAdapter` で、次のアダプタのホストが登録する前に届いた `disconnecting`・`restartRequested` が捨てられる | 修正（3 章） |
| L-1 | Restart の予告の後も、置き換えられる世代が扱われ続ける。予告の後のガードの消失でセッションが失敗になる。許可待ち（Created）のまま予告されると、古い世代の期限で起動の失敗になる。保留中（Held）の要求には失効だけが出て、拒否が返らない | 修正（4 章） |
| L-2 | 拡張機能の `createDebugAdapterDescriptor` が例外を投げた後に、登録とタイマーが残る | WE に持ち越し |
| L-3 | `EndEvidence` の説明と、終了理由の判定の仕様が一致しない | WC に持ち越し |
| L-4 | アダプタの番号（`AdapterInstanceId`）の欠番の扱い | WC に持ち越し |
| L-5 | 文書の古い記述（DBG1-W は未着手、LLDB の最終確認が残る、GDB DAP は暫定採用、公開とロックの回帰テスト名が現行コードと一致しない） | 修正（ロードマップ、OVERVIEW.md、ARCHITECTURE_OPTIONS.md、[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 6.5、内部資料の索引を更新） |
| 番号なし | `NoticeReader` が、一時的に読めない通知も消してしまう | WC に持ち越し |

### 2.1 M-1 の再現（R1 の調査用テスト）

| 名前 | 状況 | 結果（修正前） |
| --- | --- | --- |
| P1 | アダプタ 2 の登録前に `disconnecting` が届く | 失われる。登録後も予告がないものとして扱い、`exited(0)` を通常の終了コードとして表示する。切断の期限も設定しない |
| P1' | 登録が先で、その後に `disconnecting` が届く | 予告として扱い、10 s 後に終了処理へ進む（期待どおり） |
| P2 | アダプタ 2 の登録前に `restartRequested` が届く | 失われる。アダプタ 2 の終了が Restart の未確認になり、アダプタ 3 を受け付けない |

## 3. M-1 の対応

予告された Restart の次のアダプタについての通知を、そのアダプタを受け付けるまで保持します（`Session::early`）[コード・契約テスト]。

| 段階 | 契約 |
| --- | --- |
| 保持 | Restart が予告されたアダプタの次の番号（`start` が 1 つ次）についての `disconnecting`・`restartRequested` だけを、読んだ時刻とともに保持する。種類ごとに 1 件までで、重ねて届いても最初の時刻のまま。保持できるのは最大 2 件 |
| 区別 | それ以外の番号（古いアダプタ、さらに先の番号、0）の通知は保持しない。登録前の `exited` も保持しない（そのアダプタのプログラムは、ホストが見える前には動けない） |
| 反映 | そのアダプタを受け付けた時点で、読んだ順に反映する。切断の期限は通知の時刻 + 10 s、Restart の期限は通知の時刻 + 20 s。登録の時刻では数えない。既に過ぎていれば、次の確認ですぐに終了処理へ進む |
| 破棄 | 終了処理に入った時点（期限切れ・終了依頼を含む）とセッションの終了で捨てる |
| 受付 | 保持した通知があっても、予告のないアダプタを受け付けない。受け付けの条件（予告済み、番号が 1 つ次、終了処理中でない）は変えない |
| 変えないこと | 登録前の `disconnecting` だけでセッションを終えない。`ended`・`startFailed` は、従来どおりそのアダプタが来なかったことを示す。既に分かっている起動の失敗・アダプタの異常終了は、後から届いた予告で消さない |

あわせて次を直しました。

- 所有者は、同じ確認で次のアダプタの登録と終了が見えた場合も、保持中の通知を予告として終わり方の判定に渡す（`Session::is_dismissed_early`）[コード]。
- 現在のアダプタへの `restartRequested` が重ねて届くと、Restart の期限が延びていた。最初の予告の時刻のままにした（R1 の指摘の外で、回帰テストを書く中で見つけた）[契約テスト]。

`WithinAdapter`（macOS の lldb-dap）は、Restart でアダプタを置き換えないので、保持の対象になりません。保持する経路にも入らないことを、テストで確かめています。

## 4. L-1 の対応

`NewAdapter` では、Restart の予告の時点で、置き換えられるアダプタの現在の世代を失効させます（`Session::withdraw`）[コード・契約テスト]。

| 世代の段階 | 予告の時点で返すもの |
| --- | --- |
| 保留中（Held。新しいアダプタが前のアダプタの回収を待っている） | 要求への拒否（`Refuse`）を 1 回 |
| 作成待ち・許可待ち（Prepared・Created） | 不許可（`Deny`）を 1 回 |
| 実行中（Active） | なし（エディタが終わらせる） |

- 以後、その世代の期限・ガードの消失・起動の失敗は数えません。失効した保留中の要求は、後で回収を確認しても準備しません。拒否も不許可も重ねて出しません。
- 保留中の要求に拒否を返すので、古いホストは回答を待ち続けません。
- **物理的な回収は別のままです。** 次の世代は、置き換えたアダプタについて「動いているものがない」と確かめるまで保留し、確かめられなければ起動の失敗にします。予告より前に分かった起動の失敗・アダプタの異常終了は、その時点で終了処理に入っているので、予告では消えません。

この結果、世代の失効の時点が「アダプタの終了」から「Restart の予告」に移りました。WB で加えた `NewAdapter` のテストのうち 6 件は、失効の時点を確かめていたので、期待値を予告の時点に移しました（`restart` の補助関数と、`a_restart_with_a_new_adapter_keeps_the_session`、`a_restart_does_not_depend_on_the_order_in_which_it_is_noticed`、`a_failure_that_is_known_is_not_hidden_by_what_the_editor_announces_later`。補助関数を使う `a_new_adapter_does_not_inherit_the_deadline_of_the_old_one`・`one_adapter_runs_one_program_if_the_editor_replaces_it`・`restarts_can_follow_one_another_and_leave_no_deadline`）。確かめる条件は弱めていません。

## 5. 回帰テスト

`src/debugger/session.rs` に 12 件を加えました。実際のアダプタ・エディタは使いません。

| テスト | 確かめること | 修正前 |
| --- | --- | --- |
| `a_stop_before_the_next_adapter_is_seen_is_kept_for_it`（P1） | 登録前の Stop が、登録後に予告として扱われる。その後の `exited(0)` は「セッションと一緒に終わった」になる。期限は通知の時刻から 10 s | 失敗 |
| `a_stop_after_the_next_adapter_is_seen_applies_to_it`（P1'） | 登録後の Stop の扱い（比較の基準） | 成功 |
| `a_restart_before_the_next_adapter_is_seen_is_kept_for_it`（P2） | 登録前の Restart の予告で、アダプタ 2 の終了が Restart の一部になり、アダプタ 3 を受け付ける | 失敗 |
| `a_notice_has_the_same_effect_before_and_after_its_adapter_is_seen` | Stop・Restart の予告が、登録の前でも後でも同じ動作になる | 失敗 |
| `a_kept_notice_whose_deadline_has_passed_takes_effect_at_once` | 期限が過ぎてから登録されると、すぐに終了処理へ進む | 失敗 |
| `notices_about_other_adapters_are_not_kept_for_the_next_one` | 古いアダプタ・無関係な番号の通知を、次のアダプタに当てない | 失敗（無関係な番号の `ended` でセッションが終わっていた） |
| `repeated_stops_and_restarts_do_not_move_their_deadlines` | 保持中・登録後とも、重ねて届いた Stop・Restart で期限が延びない | 失敗 |
| `restarts_that_come_before_their_adapters_are_seen_follow_one_another` | 登録前の予告による Restart が続いても、すべてのアダプタの回収を確かめてから次を動かす | 失敗 |
| `an_end_while_notices_are_kept_is_carried_out_without_them` | 保持中の終了依頼を実行し、保持した通知を後のアダプタに当てない | 成功 |
| `a_stop_and_an_exit_before_the_adapter_is_seen_never_show_a_normal_end` | 登録前に Stop と `exited` が続いても、通常の終了コードを表示しない | 失敗 |
| `a_restart_takes_back_what_the_run_it_replaces_was_given`（L-1） | Held・Prepared・Created の世代に拒否・不許可を 1 回だけ返す。失効した世代の期限・ガードの消失・起動の失敗を数えない。前のアダプタの回収を確かめられなければ起動の失敗 | 失敗 |
| `what_is_kept_for_the_next_adapter_is_bounded_and_dropped_at_the_end` | 保持は 2 件まで、終了処理で捨てる、`WithinAdapter` では保持しない | 修正の後に追加（内部の値を見るため） |

「修正前」は、修正を入れる前のコードにテストだけを加えて実行した結果です [実測]。成功した 2 件は、比較の基準（P1'）と、修正前から正しかった動作を保つためのものです。

## 6. 検証

修正の後に Windows で実行しました（Rust は PowerShell から）[実測]。

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --check`、`cargo check`、`git diff --check` | 成功 |
| `cargo clippy`（Windows、macOS 向けの型検査） | 成功。警告は変更していないファイルの既存のものだけ |
| `cargo test --locked --all-features` | 成功 2662、失敗 0、無視 16。デバッガ関連 76 件、状態遷移 44 件 |
| 拡張機能（Windows） | 25 件中 3 件成功、22 件失敗（R1 の時点と同じ。今回は拡張機能を変えていない） |

macOS 向けは、Windows から `aarch64-apple-darwin` を指定した型検査（`cargo check`・`cargo clippy`）だけです。macOS でのテストの実行ではありません。

## 7. 後続フェーズへの申し送り

| 段階 | 事項 |
| --- | --- |
| WC | L-3: `judge_end` を実装する前に、`EndEvidence` と終了理由の判定の契約をそろえる。正常な Stop に伴う終了コードと、確かめられた異常終了を区別する。L-4: アダプタの番号の欠番の扱い。番号のない追加指摘（`NoticeReader`）: 一時的に読めない通知と、不正な形式の通知を区別する方針を決める。Windows 固有の資源管理と終わり方の判定 |
| WE | L-2: `createDebugAdapterDescriptor` の例外の後に残る登録とタイマー。`onError`・`onExit` の後の `disconnecting` を送らないこと。Windows で失敗する拡張機能のテスト（[DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 8.2） |
| 変更なし | R3-1〜R3-4 の期限（[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)） |

macOS 実機では、次を確かめる予定です。

- Rust 全体のテスト。とくに `owner_tests.rs` で WB に加えた 3 件と、Unix だけの `store.rs` の 4 件。
- 拡張機能の 25 件。
- ゾンビを残さない `check.py`・`vscode.py`。
- 書式の版 2 と拡張機能 0.0.2 の組み合わせ。実 VS Code で `start=1` の通知が届くこと。
- Restart・Stop・終了コードの表示。
- ビルド中の所有者の消失と、セッションの公開。

## 8. 実施していないもの（NOT RUN）

- macOS でのテストの実行と、実機の `check.py`・`vscode.py`（7 章）。
- Windows での拡張機能のテストの本体のうち、Windows で動かない準備処理を使う 22 件。リポジトリの外の写しに回避策を当てた実行は、製品コードの成功とはみなしません。
- 両 OS の CI。
- R1 の対応の確認（再レビュー）。
