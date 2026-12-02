# Windows Cross-Contest Watch 性能改善 P4B

開発者向けの実装・検証記録です。2026-12-02、Windows 11 Home（build 26200）x86_64、Ryzen 7 9800X3D、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない Medium のトークン、rustc 1.97.1、Python 3.14.4。計測条件と手順は [P0・P1](windows-cross-contest-performance-p0-p1.md) の 2 章と同じです。

- 比較元: `de553af`（P4A を含む HEAD）
- 比較先: 比較元に P4B を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログと Workspace の複製は `target/perf-p4b/` にあります（Git 管理外）。計測順序は `target/perf-p4b/run_all.sh`

P4 は P4A（優先度付きの背景での初期化）、P4B（サンプル検査の監視スレッドからの分離）、P4C（表示準備の重複 I/O の削減）に分けました。本書は P4B だけを扱います。P4C には着手していません。

## 1. 結論

- **採用した設計**: 保存のための Contest 単位のサンプル検査を、Workspace の監視ごとに 1 本の検証スレッド（`atc-sample-verify`、最初の検査で起動）へ移した。監視スレッドは検査を待たず、検査の間もコマンド・通知・照合・背景の初期化・停止要求を処理する。表示への接続（Open・手動切り替え）の検査は P4A までと同じく監視スレッドで行う（P4C の対象）
- **受付順**: 検査が要る保存と、先に待つ保存がある間の保存は、監視スレッドの処理順に受付番号（既存の `SaveReceipt::sequence`）を予約して FIFO に並び、先頭から、その世代の検査に合格した時点で正式に受け付ける。合格済みの Contest の保存も先行の保存を追い越さないので、`Run` の送信順・`RunId`・自動表示の候補の順は P4A までと同じ。予約は公開しないが、手動切り替えと Home の再開の締め切りには予約の番号を使い、検査が後で終わった古い保存が手動切り替えの後の表示を上書きしない。新しい ID 型は追加していない
- **検査の共有と無効化**: 同じ世代の検査は同時に 1 件で、検査中の保存は同じ検査を待つ。判定は検査ごとの番号で照合し、世代の失効・トポロジー通知・Home 入り・表示への接続の検査で置き換わった検査の判定は捨てる（取消も送る）。不合格は保持しない（P1）。検査に失敗した保存だけを除き、後続は止めない
- **効果（実測、初めて読むサンプルの 150 問の Contest、計測版、中央値、5 回）**: 検査中の監視スレッドの最大のターンは **約 530〜600 ms → 5 ms 未満**。検査中の手動切り替えは **526 → 35 ms**、Home 復帰は **616 → 19 ms**、表示中の Contest の保存の処理（予約）は **612 → 174 ms**（固定窓 150 ms を含む）。検査そのもの（約 0.5〜0.6 s）と、大規模 Contest の保存から受付まで（約 0.73 s）は変わらない。後続の保存の受付は先行の検査を待つ（受付順の待ちで、監視スレッドの応答の遅れではない）
- **既存の性能**: 初回 Open 82.1 ms、再 Open 34.8 ms、全 Contest の監視準備 444.6 ms、通常の Contest への保存の受付は P4A と同じ程度（10.3）。スレッドは最初の検査の後に 1 本増える
- **既存契約の変更**: なし。予約と正式な受付の区別は内部の表現で、利用者に見える違いは「検査中も操作できる」「検査中の他の保存のテストは検査の後に保存順に始まる」こと（[Testing](../testing.md#cross-contest-watch) に追記）
- **回帰**: fmt・check（警告 0）・clippy（警告 13 件、比較元と同一）・全テスト（本体 2,307 件成功・15 件 ignored・失敗 0、統合テストもすべて成功）・リリースビルド・`git diff --check` が成功（12 章）。macOS・Linux は未検証
- **P4C へ進めるか**: 進めてよい。P4B の範囲で受付順・安全性の契約を弱める必要はなかった。表示への接続の検査は監視スレッドに残っており、大規模 Contest の Open・切り替えの表示準備と合わせて P4C で扱う（15 章）

## 2. 修正前の依存関係（P4A まで）

保存の通知から Sample Test の開始までを、処理するスレッドごとに分けました（コード）。

| 段階 | 処理 | スレッド |
| --- | --- | --- |
| OS 通知の到着 | notify のコールバックが `WorkspaceInbox` に記録する（未索引の Contest は `early` に保留） | notify のスレッド |
| デバウンス | 固定窓 150 ms。窓を過ぎた通知をバッチにする（`take_ready`） | 監視スレッド |
| 通知の処理 | `process` → パスごとに `source_event` | 監視スレッド |
| 指紋取得 | `source_stamp`。重複排除（`require_new_write`）、所有の再検証（`revalidate`、バッチ内で世代ごとに 1 回） | 監視スレッド |
| サンプル検査 | `admit_samples` → `verify_watch_samples`。合格を保持していない世代だけ。大規模 Contest で初めて読む場合 約 400 ms | **監視スレッド** |
| 受付番号の確定 | `status.accepted += 1` と `RunWorkerCommand::Run` の送信を同じロックの中で行う | 監視スレッド |
| SavedView への通知 | `latest_save`、`pending_notification` → バッチの終わりに `latest_notification` | 監視スレッド（`SavedViewSwitch` は UI スレッドで読む） |
| `RunScheduler` への投入 | `RunWorker` が `Run` を受け取って `request_arrived` | 実行ワーカー |
| 実行開始 | 物理 attempt（最大 1 件）、`RunStarted` | 実行ワーカー |

監視スレッドを占有していたのはサンプル検査です。検査の間は、同じバッチの残りのパス、次のバッチ、UI のコマンド（Open、Home 入り、Refresh の一時停止・再開）、P4A の背景の初期化、照合、停止要求の確認がすべて待ちました。

順序に関わる依存関係は次のとおりです。

- 受付番号は監視スレッドの処理順で付く。`RunScheduler` は届いた順に扱う（最新の要求が先頭、待機中は FIFO、同じ問題は置き換え）ので、`Run` の送信順が実行順を決める
- 手動切り替えの締め切り（`SavedViewSwitch` の `ManualCommit`）は UI スレッドで `accepted_sequence()` を読む。従来は、Open（`attach`）が監視スレッドの検査の終わりを待つので、Open より前に処理を始めた保存は必ず締め切りの内側に入っていた
- Home の締め切り・再開（P3）と、P4A の保留通知の受付順も、監視スレッドの処理順で決まる

## 3. 採用した方式

### 3.1 比較

| 案 | 監視スレッドの応答 | 受付順 | 資源 | 採否 |
| --- | --- | --- | --- | --- |
| (a) 専用の検証スレッド（Workspace の監視に 1 本） | 検査の間も処理を続ける | 処理順で番号を予約し、予約順に受け付ける | スレッド 1 本（最初の検査で起動） | **採用** |
| (b) 既存のワーカーの利用（`RunWorker`、表示準備のスレッド） | 続ける | (a) と同じ | 増えない | 不採用。`RunWorker` は物理 attempt の管理（最大 1 件、中断・join）を担い、検査で詰まると実行の取消や Home 入りの join が遅れる。表示準備のスレッドは表示の寿命で破棄される |
| (c) 監視スレッドでの時間分割（問題ごとに区切る） | 1 問ごとに区切れる | (a) と同じ問題が残る | 増えない | 不採用。1 回の検査を数百のターンに分ける状態管理が要り、単一の I/O の停止は分割できない。初めて読むファイルでは 1 問でも数 ms〜十数 ms かかる |
| (d) 問題ごとの並列検査・複数スレッド | 続ける | (a) と同じ | 増える | 不採用。受付順を保つ限り、後続の保存は先行の検査を待つので、並列化しても受付は早まらない |

### 3.2 責務の分離

| 責務 | 担当 | 備考 |
| --- | --- | --- |
| 通知・コマンド・照合・初期化・受付の判断 | 監視スレッド（`WatchIndex`） | 検査は待たない |
| Contest 単位のサンプル検査 | 検証スレッド（`atc-sample-verify`、`SampleVerifier`） | ファイルを読んで判定を返すだけ。索引・世代・受付の状態には触れない |
| 判定の適用（合格の保持、不合格の警告、待っている保存の受付・除外） | 監視スレッド（`apply_verdict`、`advance_admissions`） | 判定の世代と無効化を照合してから適用する |
| 表示への接続時の検査 | 監視スレッド（`admit_samples_now`） | P4A までと同じく同期的に行う（Open の応答に必要）。表示準備の重複 I/O は P4C の対象 |
| 物理実行の直前の検証 | 実行ワーカー | 変えていない |

検証スレッドは `WatchIndex` が持ち、最初に保存が検査を必要としたときに起動します。監視スレッドの終了時に停止します（8 章）。Workspace の監視と同じ寿命なので、Home 復帰・再 Open では作り直しません（Config の変更などで監視を作り直すときだけ作り直す）。

### 3.3 予約と正式な受付

| 概念 | 実体 | 公開 |
| --- | --- | --- |
| 順序の予約 | `source_event` が、既存ソースの保存に次の受付番号（`status.reserved`）を割り当て、`admissions`（FIFO）に入れる。指紋はこの時点で消費する | 公開しない。手動切り替えと Home の再開の締め切りの値（`accepted_sequence()`）にだけ含める |
| サンプル検査の成功 | 検証スレッドの判定が、その世代のまだ有効な検査に一致した | — |
| 正式な受付 | `admit`：ソースのリビジョンの選択、`RunId` の採番、`WorkspaceSource` の送信、`Run` の送信、`status.accepted += 1`、`SaveReceipt` の作成を、予約した番号で行う | ここから公開 |
| SavedView への公開 | `latest_save`、`pending_notification` → `latest_notification` | 正式な受付と同時 |
| `RunScheduler` への投入 | 実行ワーカーが `Run` を受け取ったとき | 正式な受付の直後 |

受付の速い経路は従来と同じです。待っている保存がなく、その世代の検査が合格済みなら、`source_event` の中で予約と受付を同時に行います（ロックの境界も従来と同じ）。待っている保存が 1 件でもあれば、合格済みの Contest の保存も列の後ろに並びます。

受付番号には既存の `SaveReceipt::sequence`（u64）をそのまま使い、新しい ID 型は追加していません。検査に失敗した保存の番号は使われずに欠番になります。番号の大小だけを比較に使い、連続性を前提にする処理はありません（コード）。`status.accepted` は受け付けた件数のままです。

### 3.4 待っている保存の状態遷移

| 状態 | 入る条件 | 出る条件 |
| --- | --- | --- |
| 予約済み・検査待ち | 世代が未検査か検査中、または先行の保存が待っている | 先頭に来て、その世代が合格済み → 受付。検査が失敗 → 除外。世代の失効・Home → 破棄 |
| 予約済み・先行待ち | 合格済みの Contest だが先行の保存が待っている | 先行がすべて受付・除外・破棄された → 受付 |
| 受付済み | `admit` | （従来どおり） |
| 除外 | 自分の世代の検査が失敗（不合格・検査不能・検証スレッドの異常終了） | 指紋は消費済み（従来の「拒否した書き込みは基準になる」と同じ）。番号は欠番 |
| 破棄 | 世代の失効（照合・Refresh・Migrate・移動・削除）、Home 入り、停止 | 実行も公開もしない |

各 Contest の検査の状態は `SampleCheck`（`Unverified`・`Verifying { token, cancel, through }`・`Verified`）です。`token` は検査ごとの番号、`cancel` は検証スレッドへの取消、`through` は検査を始めた時点の最後の予約の通し番号です。

### 3.5 監視スレッドの 1 ターン

P4A の `run_turn` の順序に、判定の適用と受付を 2 か所加えました（コード）。

1. コマンドを最大 1 件
2. **判定の適用と、先頭から受付できる保存の受付**（`advance_admissions`）
3. 保留中の通知がある未索引の Contest の索引（P4A）
4. 固定窓を過ぎた通知のバッチ（検査が要る保存は予約だけ）
5. 期限に達した配置・マニフェストの照合
6. 背景の初期化の 1 単位（P4A）
7. 指紋照合の 1 単位
8. **判定の適用と受付**（2 と同じ）

判定が届くと、検証スレッドがコマンドのチャネルに `Wake` を 1 件だけ入れ（入っていれば入れない）、20 ms の待ち受けを起こします。チャネルが満杯で入れられなかった場合も、次のターン（最大 20 ms 後）で判定を受け取ります。待っている保存があること自体では busy loop になりません。

## 4. 受付順の契約

### 4.1 順序を保てる根拠

- 予約は監視スレッドの処理順に行う。P4A までの受付番号の付け方（処理順）と同じ点で番号が決まる（コード）
- 受付は `admissions` の先頭からだけ行い、先頭が検査中なら止まる。合格済みの Contest の保存も、待っている保存があれば列に並ぶ（コード、`saves_run_in_reserved_order_and_a_failed_check_does_not_hold_later_saves`、`a_held_sample_check_leaves_the_watch_thread_free_for_commands_and_saves`）
- このため `Run` の送信順、`RunId` の採番順、`WorkspaceSource` のリビジョン、`latest_notification` の更新順は、予約順と一致する。依頼の例（鉄則の A が 400 ms、ABC の D が 3 ms）では、ABC の D の判定が先に出ても、受付は鉄則の A の後になる
- 検証スレッドは 1 本で、検査は投入順に終わる。後の Contest の判定が先に出るのは、その Contest が表示への接続などで既に合格済みの場合だけ

### 4.2 失敗した保存の除外

- 検査の不合格・検査不能では、その世代で `through` までに予約した保存を列から除き、警告を出す（P1 と同じ文言）。後続の保存は止まらない
- 不合格は保持しない（P1）。検査の開始より後に予約した同じ Contest の保存は、新しい検査を受ける
- 検証スレッドが判定を返さずに終わった場合（パニック）、検査中のすべての世代を「検査不能」として扱い（`cannot verify samples (contest-level sample check thread ended)`）、次の検査で新しいスレッドを起動する（`a_verifier_that_ends_unexpectedly_rejects_its_saves_and_is_replaced`）

### 4.3 OS 通知の到着順と受付順

受付順は OS 通知の到着順ではなく、監視スレッドの処理順です（P4A まで同じ）。P4A の保留通知（`early`）は索引の時点で処理し、その時点で予約します。保留の確認とバッチの取得の間に届いた通知が次のターンに回る P4A の非保証（P4A 6.1）は変わりません。

## 5. 自動切り替えと手動切り替え

| 契約 | 扱い | 根拠 |
| --- | --- | --- |
| 最新の正当な通常保存への自動切り替え | `latest_notification` は受付の時点で更新する。予約は公開しない | `a_held_sample_check_…`、`saves_run_in_reserved_order_…` |
| 検証に失敗した保存で切り替えない | 除外した保存は `SaveReceipt` を作らない | `saves_run_in_reserved_order_…` |
| 回収では切り替えない | 回収の保存も同じ列に並び、受付時の `origin` は `Reconciliation` のまま | `recovered_saves_wait_in_order_and_do_not_switch_the_view` |
| 手動切り替えの優先 | 締め切りの値を予約の番号（`reserved`）にした。手動切り替えの確定より前に予約した保存は、検査が後で終わっても候補にならない | `a_manual_switch_fences_saves_reserved_before_it` |
| 古い世代・セッションの拒否 | 受付の直前に、ソースと Contest の epoch、`RunContext` の失効を確認する。Home 入りで列を破棄する | `a_verdict_for_an_invalidated_or_retired_check_is_not_applied`、`home_discards_…` |
| 後着通知の重複排除 | 予約の時点で指紋を消費し、`require_new_write` を従来の受付と同じ値にする | `recovered_saves_…`（後の照合で重ねて受け付けない）、`home_discards_…` |

**手動切り替えの論理的な順序**: P4A までは、検査中の保存がある間の Open は監視スレッドで検査の後に処理されたので、その保存は締め切りの内側にありました。予約の番号を締め切りに使うことで、検査の完了を待たずに同じ結果になります（予約は Open のコマンドより前の処理で行われる）。Open の後、`ManualCommit` が締め切りを読むまでの間に予約された保存が締め切りの内側に入るのは、P4A までと同じ実時間の境界です。

**既存契約の変更**: ありません。予約した保存が受付までに時間がかかることで、利用者から見て「保存から表示の切り替えまで」が検査の時間だけ遅れる点は、P4A までと同じです（P4A までは監視スレッドの中で遅れた）。

## 6. 検査結果の共有と無効化

| 場合 | 扱い（コード） | テスト |
| --- | --- | --- |
| 検査中の同じ Contest への再保存、別問題への保存 | 同じ検査を待つ。検査は 1 回 | `saves_of_one_contest_share_its_check_in_progress` |
| 合格の後の保存 | 待っている保存がなければ、速い経路で受付 | 同上 |
| Refresh（一時停止）・Migrate・マニフェストの変更・Contest の移動・削除・Contest ディレクトリの置換 | 世代の失効（`retire_many`）で、検査を取り消し、その世代の待っている保存を列から除く。新しい世代は未検査 | `a_verdict_for_an_invalidated_or_retired_check_is_not_applied` |
| `tests` の置換・削除、Rescan（トポロジー通知） | 全 Contest の合格を破棄し、検査中の判定を無効にする（取消）。待っている保存のある Contest は検査をやり直す | 同上 |
| 表示への接続（監視スレッドでの検査） | 検査中の判定を無効にして同期的に検査する。合格なら待っている保存はそれで受付、失敗なら検査をやり直す | `a_manual_switch_fences_saves_reserved_before_it` |
| Home 入り | 全世代の合格を破棄し、検査を取り消し、待っている保存を吸収する | `home_discards_…` |
| サンプルファイルだけの外部の変更 | 通知されない（P1 の非保証と同じ）。合格は残り、実行時の問題単位の検査が担う | 既存の `a_sample_changed_after_verification_fails_its_run_instead_of_passing` |
| Recovery 状態への遷移 | 照合の診断で世代が失効する（従来どおり）。失効した世代の保存は受け付けない | 既存のテスト |
| 世代失効 | 判定は `token` で照合し、検査中の状態が置き換わっていれば捨てる | `a_verdict_for_…` |

判定は「その `token` の検査がまだその Contest の状態として残っている」場合だけ適用します。Contest の epoch・`RunScope` が変わると状態ごと置き換わる（新しい世代は `Unverified` から始まる）ので、古い成功判定で新しい世代を合格にすることはありません。検査と実行の間の変更は、従来どおり実行時の問題単位の検査と物理実行の直前の検証が担います。

検査自体は従来どおり、登録時のディレクトリ実体を no-follow で開き直して一致を確かめてから行います。検査の関数は問題ごとに取消を確認するように分けましたが（`verify_watch_samples` の `cancelled`）、各問題の判定と拒否条件、判定の順序は変えていません。

## 7. 保存内容の扱い

- **指紋と実行するソース**: 指紋は予約の時点の内容です。実行するソースは従来どおり実行時に読みます（Source Snapshot は対象外）。検査の間に同じソースが再保存されると、先の保存の実行も新しい内容を読みます。これは P4A までの「受付から実行開始までの間の再保存」と同じ性質で、検査の時間だけその間隔が延びます
- **検査中の再保存**: 新しい書き込みは新しい予約になります。受付の後は `RunScheduler` の既存の規則（同じ問題の要求は最新に置き換わる）が適用されます
- **削除・再作成・Atomic Save**: 削除はソースの取り下げ（番号なし）として同じ列に並びます。Atomic Save は rename の通知の後の指紋で扱います（従来どおり）
- **後着通知**: 予約で指紋を消費するので、照合で回収した書き込みと同じ実体・内容・書込時刻の後着通知は、従来どおり重ねて受け付けません

## 8. P3・P4A との整合性、キャンセルと停止

| 操作（検査中） | 扱い（コード） | テスト |
| --- | --- | --- |
| Home 復帰 | 受付記録を消し、待っている保存を吸収し（指紋は消費済み、後着通知は重複として捨てる）、全世代の検査を取り消す。再開の締め切りは予約の番号 | `home_discards_saves_waiting_for_a_check_and_the_reopen_never_runs_them` |
| Home からの再 Open | 新しいセッションでは検査をやり直す。古い判定は `token` が一致しないので捨てる | 同上 |
| Workspace 離脱・アプリケーション終了・Config の変更による作り直し | 監視スレッドの終了時に、全世代の失効（検査の取消）、検証スレッドの停止（問題の境界で取消、最大 5 秒待つ）、登録の解除の順に行う | `stop_while_a_check_is_held_cancels_it_and_returns` |
| Refresh・Migrate、Contest の移動・削除 | 6 章 | `a_verdict_for_…` |
| 監視スレッドの異常終了 | `WatchIndex` の破棄で `SampleVerifier` の `Drop` が取消を設定し、依頼の送信側を閉じる。検証スレッドは次の問題の境界で検査をやめて終わる（join はしない） | コード |
| 検証スレッドの異常終了 | 4.2 | `a_verifier_that_ends_…` |
| P4A の背景の初期化 | 検査の間も 1 ターンごとに進む | `background_initialization_continues_while_a_check_is_held` |

**停止の時間**: 検証スレッドは問題ごとに取消を確認するので、通常は数 ms で止まります。単一のファイル I/O（ネットワークドライブの停止など）は途中で止められません。5 秒（`VERIFIER_STOP_LIMIT`）を過ぎた場合は待つのをやめ、監視の停止をエラーにします（P3 のハンドル解放の確認と同じ扱い。解放を成功として扱わない）。スレッドは I/O が戻った後に自分で終わります。このとき、監視の停止全体は最悪で約 10 秒（検証スレッド 5 秒とハンドル解放 5 秒）かかります。

**P3 のハンドル解放のタイムアウトと補助スレッドの累積**: 同じ Config での Home 復帰・再 Open は監視を作り直さない（`prepare_home_entry` の再利用条件）ので、検証スレッドも解放の補助スレッドも増えません。作り直し（Config の変更、監視スレッドの終了）や終了では、検証スレッドは取消で止まり、join してから戻ります。待つのをやめて切り離すのは、単一の I/O が 5 秒以上止まった場合だけで、利用者の作り直しの回数が上限です（P4A 2 章の解放の補助スレッドと同じ性質）。P4B とは別の問題は見つかりませんでした。

## 9. キューと資源の上限

- **スレッド**: 検証スレッドは Workspace の監視ごとに最大 1 本。最初に検査が必要になったときに起動し、異常終了した場合だけ次の検査で起動し直す
- **検査の依頼**: Contest の世代ごとに同時に 1 件（`Verifying` の間は依頼しない）。依頼のチャネルの長さは、検査中の Contest の数（Contest 数）以下
- **待っている保存**（`admissions`）: 1 件は数十バイト（パス、epoch、番号）。件数は「検査の時間に処理したバッチ × バッチのパス数」で、固定窓（150 ms）と通知の集約の上限（4,096 パス）で抑えられる。世代の失効・Home・停止で消える
- **判定**: 検査ごとに 1 件。`Wake` はチャネルに最大 1 件

## 10. 性能

比較元 `p4b_before.exe`（`de553af` を `git archive` で取り出して別の target でビルドし、名前だけ変えた）と比較先 `atc.exe`、計測版 `p4b_before_probe.exe`・`p4b_after_probe.exe`（[instrument.py](../../tools/cross-contest-perf/instrument.py)）を、同じ複製で交互に計測しました（実測）。Workspace は次の 3 つです。

- **合成・新規**: P3 10.2 と同じ合成の大規模 Contest（`tessoku-book` 150 問・`typical90` 90 問、各問題 3 サンプル、全問題に Python のソース）と小さい Contest 2 つ。**実行ごとに新しく複製**し、サンプルを初めて読む状態にした
- **合成・ウォーム**: 同じ Workspace の複製を繰り返し使う
- **実 Workspace の複製**（176 Contest、P4A と同じ）。実際の `tessoku-book`（151 問）と `typical90`（90 問）

P4B の計測には新しい `bench.py verify` を使いました。小さい Contest（表示中）を開き、全 Contest の監視準備の完了を待ってから、非表示の大規模 Contest のソースを保存し、その保存の Contest 単位のサンプル検査が始まった時点（計測版のイベント `sample-check-begin`）で 1 つの操作を行います。監視スレッドの占有は、5 ms 以上かかったターンの所要時間（計測版のイベント `turn-us-*`）の、検査中の最大値です。

計測後に、トポロジー通知での検査のやり直しの位置を照合の後に移す変更と rustfmt を加えました（計測した経路は通らない）。回帰（12 章）は最終版で行いました。

### 10.1 大規模 Contest の検査中の応答（合成・新規、計測版、中央値、各 5 回）

| 指標 | P4A | P4B |
| --- | ---: | ---: |
| 150 問の Contest 単位のサンプル検査（初めて読むサンプル） | 589.7 / 528.6 ms（保存 / 切り替え） | 569.5 / 525.8 ms |
| 検査中の監視スレッドの最大のターン（保存 / 切り替え / Home） | 595.0 / 533.6 / 571.6 ms | **0 / 0 / 18.4 ms**（5 ms 以上のターンなし。Home は Home 入り自体） |
| 検査中の手動切り替え（Enter から描画） | 526.1 ms | **34.9 ms** |
| 検査中の Home 復帰 | 616.2 ms | **19.4 ms** |
| その後の再 Open | 32.4 ms | 32.6 ms |
| 検査中の表示中 Contest の保存: 保存から通知の処理（P4B は予約）まで | 611.9 ms | **174.1 ms** |
| 同: 保存から正式な受付まで（先行の保存を待つ） | 611.9 ms | 563.2 ms |
| 大規模 Contest の保存: 保存から予約まで | — | 172.6 ms |
| 同: 予約から正式な受付まで | — | 569.9 ms |
| 同: 保存から受付まで | 765.0 ms | 729.9 ms |
| 同: 受付から Sample Test の開始まで | 0.2 ms | 0.3 ms |

- 検査の時間は変わりません（同じ検査を別のスレッドで行う）。P4B で無くしたのは、その間の監視スレッドの停止です。P4A では検査の全体が 1 ターンになり、切り替え・Home 復帰・他の保存の処理がその終わりを待ちました
- 表示中の Contest の保存は、P4B では 150 ms の固定窓の直後に予約され（監視スレッドの応答）、受付は先行の大規模 Contest の保存の後になります（受付順の待ち）。両者は別のものとして記録しました。受付が P4A より早いのは、P4A ではこの保存の通知のバッチが検査の後のターンまで取れなかったため（推測）
- 大規模 Contest の保存の受付までの時間は、固定窓（150 ms）と検査が大半で、P4A と同じ程度です。P3 10.2 の「約 578 ms（うち検査 約 400 ms）」と同じ条件の値で、今回は検査が長めでした（複製ごとの Defender の検査のばらつきと推測）
- Home 復帰の 18.4 ms のターンは Home 入りの処理（全世代の失効・join・登録）で、検査とは別です（P4A 7.1 の Home 復帰と同じ程度）。待っていた大規模 Contest の保存は吸収され、受け付けられませんでした（5 回とも `accepted` なし）

### 10.2 ウォーム（計測版、中央値）

| 指標 | P4A | P4B | 回数 |
| --- | ---: | ---: | --- |
| 合成 150 問の検査 | 69.2 ms | 70.0 ms | 5 |
| 同、検査中の監視スレッドの最大のターン | 74.3 ms | **0 ms** | 5 |
| 同、検査中の手動切り替え | 67.7 ms | **37.0 ms** | 5 |
| 同、検査中の表示中 Contest の保存の処理 / 受付 | 165.5 / 165.5 ms | 161.6 / 161.6 ms | 5 |
| 同、大規模 Contest の保存から受付 | 232.3 ms | 246.1 ms | 5 |
| 実 `tessoku-book`（151 問）の検査 | 48.2 ms | 46.2 ms | 3（比較元の 1 回目は 656.7 ms。複製後の最初の読み込みと推測） |
| 同、検査中の最大のターン | 53.9 ms | **0 ms** | 3 |
| 同、検査中の手動切り替え | 50.1 ms | 39.2 ms | 3 |
| 同、保存から受付 | 232.8 ms | 219.9 ms | 3 |
| 実 `typical90`（90 問）の検査 / 最大のターン | 51.6 / 57.4 ms | 54.8 / **0 ms** | 3 |

ウォームでは検査が数十 ms なので、表示中 Contest の保存（固定窓 150 ms の後に処理）は検査の終わった後に届き、P4A と P4B の差はありません。合成の大規模 Contest の保存から受付までの +14 ms は、5 回の範囲（P4A 223〜251、P4B 230〜268 ms）が重なっており、検証スレッドへの受け渡しと `Wake` の分を区別できませんでした（推測）。

### 10.3 通常の Contest と既存の性能（リリース版または計測版、ウォーム、実 Workspace の複製、中央値）

| 指標 | P4A | P4B | 回数 |
| --- | ---: | ---: | --- |
| 初回 Open（ON） | 89.5 ms | 82.1 ms | `open` 5 |
| 手動切り替え（ON） | 35.4 ms | 35.5 ms | 5 |
| Home 復帰（ON） | 21.9 ms | 9.6 ms | 5 |
| Home からの再 Open（ON） | 37.6 ms | 34.8 ms | 5 |
| OFF の初回 Open / 再 Open | 35.0 / 34.6 ms | 37.9 / 33.2 ms | 5 |
| 初回 Open（`init`） / 全 Contest の監視準備完了 | 79.4 / 445.6 ms | 76.3 / 444.6 ms | `init` 5 |
| 終了（Home から、`init`） | 39.3 ms | 39.2 ms | 5 |
| Home からの再 Open（`cycles`、5 周の各周の中央値） | 34.0〜39.6 ms | 33.7〜34.4 ms | 3 |
| 非表示 Contest への最初の保存: 受付まで（固定窓を含む、計測版） | 183.2 ms | 179.2 ms | `runtime` 3（9 保存） |
| 同じ Contest への 2 回目 | 169.3 ms | 168.9 ms | 3 |
| 表示中の Contest への保存 | 165.1 ms（159〜178） | 177.2 ms（162〜187） | 6 保存 |
| 受付から Sample Test の開始 | 0.3 ms | 0.2〜0.3 ms | すべて |

- P4A の初回 Open（72.7 ms、P4A 7.1）と再 Open（34.8 ms）の水準を維持しました。今回の比較元・比較先の初回 Open がどちらも P4A の記録より長いのは、計測の日時・順序の違いと考えます（推測。両者は交互に計測）
- 表示中の Contest への保存は中央値で +12 ms ですが、範囲が重なっています。この保存は両方とも速い経路（合格済み、待つ保存なし）で、P4B の差はターンごとの空の `advance_admissions`（判定のチャネルの `try_recv` と列の確認）だけです。監視スレッドが 20 ms ごとにバッチを取る粒度（`POLL`）の範囲のばらつきと考えます（推測）
- 非表示 Contest への最初の保存（小さい Contest の検査を検証スレッドで行う）は悪化していません

### 10.4 資源（中央値）

| 指標 | P4A | P4B |
| --- | ---: | ---: |
| スレッド（最初の検査の後） | 8〜11 | +1（検証スレッド。`verify` の各条件で 8→9、11→12 など） |
| スレッド（検査が起きていない Contest 表示中、`cycles`・`init`） | 8 | 8 |
| Home 中のスレッド（`cycles`） | 4 | 4（検証スレッドは最初の検査まで起動しない） |
| Private Bytes（`cycles` の Contest 表示中 / Home 中） | 11.3 / 11.9〜12.4 MiB | 11.3 / 11.9〜12.4 MiB |
| ハンドル（同） | 471 / 470〜472 | 471 / 470 |
| Contest 表示中のアイドル CPU（`cycles`、10 秒） | 4.5% | 4.5% |
| Home 中の CPU（`cycles`） | 0.6〜5.1% | 0.8〜4.0% |

`cycles` の終了（Home から `q`）は 40.5 → 22.2 ms でしたが、3 回だけで `init` の終了（39.3 → 39.2 ms）では差がないので、ばらつきと考えます（推測）。

### 10.5 目標との対応

| 目標 | 結果 |
| --- | --- |
| 大規模 Contest の検査中も UI 要求を処理し続ける | 達成。検査中の手動切り替え 526 → 35 ms、Home 復帰 616 → 19 ms（初めて読むサンプル、150 問） |
| 検査待ちによる監視スレッドの長時間占有を解消する | 達成。検査中に 5 ms 以上のターンなし（P4A は検査の全体 約 530〜600 ms が 1 ターン） |
| 通常 Contest の保存処理を著しく悪化させない | 達成。準備済み・非表示の Contest への保存は同じ程度（10.3） |
| P4A の初回 Open と P3 の再 Open の性能を維持する | 達成（初回 Open 82.1 ms、再 Open 34.8 ms） |

## 11. 回帰テスト

### 11.1 追加したテスト

同期には、検証スレッドの検査の直前に呼ぶテスト用のフック（`VerificationHook`）を使います。フックは Contest ごとに検査を止め（`CheckGate::hold`）、取消を観測し、パニックを起こせます。固定の sleep には頼っていません（状態を待つ間の短い間隔だけ）。

| テスト | 確認すること |
| --- | --- |
| `a_held_sample_check_leaves_the_watch_thread_free_for_commands_and_saves` | 本番の監視スレッドで、150 問の Contest の検査を止めたまま、別スレッドからの Open・Refresh の一時停止・再開・再 Open が応答する。検査中は受付も公開もせず、予約の番号だけ進む。後の合格済み Contest の保存は列で待ち、検査の後に予約順に受け付ける。最後の保存が自動表示の候補 |
| `saves_run_in_reserved_order_and_a_failed_check_does_not_hold_later_saves` | 不合格の保存は列から除かれ警告になり、後続は止まらない。合格済みの Contest の保存も先行の検査中の保存を追い越さない。欠番。修復後の保存は検査をやり直して実行 |
| `saves_of_one_contest_share_its_check_in_progress` | 同じ Contest の 3 件の保存（別問題・検査中の再保存）で検査は 1 回。合格後の保存は速い経路 |
| `a_verdict_for_an_invalidated_or_retired_check_is_not_applied` | トポロジー通知で検査を取り消してやり直す。Refresh の一時停止で待っている保存を捨てる。Migrate（マニフェストの変更）で世代が失効し、待っている保存は実行しない。新しい世代は未検査 |
| `a_manual_switch_fences_saves_reserved_before_it` | 検査中の保存がある状態で別の Contest を開き、その後に締め切りを読むと、検査が後で終わっても候補にならない。締め切りの後の保存は候補になる |
| `recovered_saves_wait_in_order_and_do_not_switch_the_view` | 回収した書き込みも列に並び、受付後も候補にならない。後の照合で重ねて受け付けない（Windows・Linux） |
| `home_discards_saves_waiting_for_a_check_and_the_reopen_never_runs_them` | 検査中の Home 入りで待っている保存を吸収し、検査を取り消す。再開の締め切りは予約の番号。後着通知は重複として捨て、再 Open 後の新しい保存は新しい検査で実行 |
| `stop_while_a_check_is_held_cancels_it_and_returns` | 本番の監視スレッドで、検査を止めたまま停止すると、取消で検査が終わり、停止が戻る。Contest ディレクトリを rename できる |
| `a_verifier_that_ends_unexpectedly_rejects_its_saves_and_is_replaced` | 検証スレッドのパニックで、待っている保存を検査不能として除き、後続は受け付ける。次の保存で新しいスレッドが検査する |
| `background_initialization_continues_while_a_check_is_held` | 検査中も P4A の背景の初期化が最後まで進む。初期化中に索引した Contest の保存は先行の保存の後に受け付ける |

### 11.2 既存のテストへの合わせ込み

保存の受付が非同期になったので、`WatchIndex` を直接使うテストの補助（`notify`、`admit_received`、`drain_directory`、`periodic_pass`、`step`、`a_problem_still_runs_…` の保存）と、本番の監視スレッドを使う補助（`notify_for_test`、`SourceBatch` を送る 4 か所）は、待っている保存がなくなるまで本番の検証スレッドの判定を待ちます（`settle_admissions`、`settle_admissions_for_test`）。検査そのものは本番の経路（検証スレッド）を通ります。アサーションは変えていません。待たない版（`notify_unsettled`、`step_unsettled`、`notify_unsettled_for_test`）を新しいテストで使います。

### 11.3 依頼の項目との対応

| 項目 | テスト |
| --- | --- |
| 大規模 Contest の検査中も監視スレッドが UI 要求を処理する | `a_held_sample_check_leaves_…`（150 問、本番のスレッド） |
| 別 Contest の保存通知を処理できる | 同上（予約までは即時） |
| 後続の検査が先に終わっても実行順が逆転しない | `saves_run_in_reserved_order_…`、`a_held_sample_check_leaves_…` |
| 先行の検査が失敗しても後続が実行される | `saves_run_in_reserved_order_…`、`a_verifier_that_ends_…` |
| 同じ Contest の複数保存で不要な重複検査をしない | `saves_of_one_contest_share_…` |
| 検査中の再保存で既存のキュー規則を維持する | 同上（2 件の要求を順に送る。置き換えは `RunScheduler` の既存のテスト） |
| 古い検査結果を拒否する | `a_verdict_for_an_invalidated_or_retired_check_is_not_applied` |
| Refresh・Migrate による無効化 | 同上 |
| 検査中の手動切り替え | `a_manual_switch_fences_saves_reserved_before_it`、`a_held_sample_check_leaves_…` |
| 通常通知と回収の表示切り替えの違い | `recovered_saves_wait_in_order_and_do_not_switch_the_view` |
| 検査中の Home 復帰と再 Open | `home_discards_saves_waiting_for_a_check_and_the_reopen_never_runs_them` |
| 検査中の停止 | `stop_while_a_check_is_held_cancels_it_and_returns` |
| 検証ワーカーの異常終了 | `a_verifier_that_ends_unexpectedly_rejects_its_saves_and_is_replaced` |
| 初期化中の保存と検査の競合 | `background_initialization_continues_while_a_check_is_held` |
| 物理的な実行が重複しない | 実行ワーカーは変えていない。既存の `workspace_request_flood_keeps_one_physical_attempt`、`native_saves_preempt_and_requeue_the_original_sample_run_then_join_on_stop` |
| Cross-Contest OFF と Standalone Watch | 経路は変えていない（`WorkspaceWatcher` を作らない）。既存の `cross_contest_config_applies_at_entry_from_home_and_keeps_the_active_watcher` ほかと計測（OFF の Open・再 Open） |

## 12. 全回帰（Windows、PowerShell）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告 0 件 |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（重複を除く 5 種類）。比較元 `de553af` の `git archive` で実行した clippy と種類・件数が一致（新しい警告なし） |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,307 件成功・15 件 ignored・失敗 0（P4A から 10 件増）。統合テストもすべて成功 |
| `cargo build --locked --release` | 成功 |
| `git diff --check` | 成功 |

全回帰の記録は 2 回あります。

- 1 回目（PowerShell）: 本体 2,306 件成功・失敗 1 件。失敗は `tui::authentication_modal::tests::worker_panics_and_sender_loss_leave_no_permanent_busy_state`（`authentication worker did not complete`。待ちの期限切れ）。P4B が変更していない認証モーダルのテストで、単独では 5 回連続で成功し、2 回目の全体の実行でも成功した。全テストの並列実行の負荷による既存の不安定さと考える（推測）
- 2 回目（PowerShell）: 上の表のとおりすべて成功
- 監視・TUI のテスト（`commands::workspace_watch`、`commands::watch_tui`、`watcher::`）200 件は、全回帰の後に 5 回連続で成功した

PowerShell の前に Git Bash から 1 回実行した全テストでは、C++ の Debug ビルド、コンソールの Ctrl+C、`verdict_exit_cli` の C++ のテストなどが失敗しました。依頼どおり PowerShell で実行し直すと成功するので、Git Bash の環境（コンソールと PATH）によるものと考えます（推測）。同じ実行で `discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` が Contest の削除で共有違反（OS エラー 32）により失敗しました。P4A の 11.1 に記録した既存の不安定さと同じ症状で、PowerShell の 2 回と監視のテストの 5 回では成功しました。P4B の検証スレッドは検査の後にハンドルを閉じてから判定を返し（受付はその後）、このテストの失敗の時点では受付が済んでいたので、検証スレッドのハンドルではないと考えます（推測。Sample Test の実行や Defender による一時的な使用の可能性）

作業中、監視・TUI のテストを全体で実行した 1 回目に `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window` が `reopen took the inbox`（再 Open の後に受付箱に通知が残った）で失敗しました。単独で 3 回、全体で 9 回は成功しています。実際の Windows の通知の配送の遅れに依存するテストで、検証スレッドは通知の受信に関わらないので、既存の不安定さと考えます（推測。比較元での再現率は確認していない）

## 13. macOS・Linux への影響

- 変更は OS に依存しない部分（`WatchIndex` の受付、`verify_watch_samples` の取消、検証スレッド）だけです。macOS の FSEvents の登録順序（P4A 6.2）、Linux の inotify の経路は変えていません
- 追加したテストのうち、`recovered_saves_wait_in_order_and_do_not_switch_the_view` は通知の欠落を `lose_directory_notifications`（Windows・Linux だけ）で作るので macOS では実行しません。ほかは全 OS が対象です
- **未検証**: macOS・Linux での型検査とテストの実行。macOS では少なくとも `commands::workspace_watch`、`commands::watch_tui` を実行し、[検証手順](cross-contest-watch-validation.md) の保存の受付と大規模 Contest への保存を確認する必要があります

## 14. 残存する非保証範囲

- 単一のファイル I/O の停止は検査の途中で取り消せない。監視スレッドは待たないが、待っている保存は検査の終わりまで受け付けない。停止時は 5 秒で待つのをやめ、停止をエラーにする（8 章）
- 先行の保存の検査が長いと、後続の保存（合格済みの Contest を含む）の受付も同じだけ遅れる。受付順を保つための待ちで、監視スレッドの応答の遅れではない
- 表示への接続（Open・手動切り替え）の検査は監視スレッドで同期的に行う。大規模 Contest への切り替えの間は、その検査の分だけ他の通知・コマンドが待つ（P4C の対象）
- 予約の時点で指紋を消費するので、予約した保存が Home・世代の失効で破棄されると、その書き込みは実行されない（Home の吸収、世代の失効と同じ範囲）
- P2・P3・P4A の非保証（Ready 前・未索引の Contest での通知の欠落、Home 中の書き込みの遅延通知、保留の確認とバッチの取得の間に届いた通知）は変わらない

## 15. P4C への引き継ぎ

- **表示への接続の検査**: Open・手動切り替えの Contest 単位の検査（`admit_samples_now`）は監視スレッドで同期的に行う。大規模 Contest への切り替えの間は、その検査の分（ウォームで約 50〜70 ms、初めて読む場合は数百 ms）だけ他の通知・コマンドが待つ。表示の準備（`inspect_contest_target`、`load_watch_data`）と同じサンプルを読んでいるので、P4C で表示の準備の結果を使う場合は、同じ世代・ディレクトリ実体・マニフェストに限ること（P4A 9 章と同じ）
- 検証スレッドの判定と表示の準備の結果は別のもの。検証スレッドの合格は `WatchedContest::samples`（`SampleCheck::Verified`）に保持されるので、P4C で接続時の検査を省く場合は、この合格の再利用が第一候補になる（同じ世代の中だけ有効、トポロジー通知と Home で破棄される）
- 大規模 Contest の保存から受付まで（初めて読むサンプルで約 0.73 s）は、検査の時間そのもの。速くするには検査の I/O を減らす必要があり、P1 の Contest 単位の検査の契約に関わる
- 計測には `bench.py verify` を使える（`--during switch` で接続時の検査を含む切り替えの時間、`--template` で初めて読む状態）

## 16. 未検証事項

- macOS・Linux での型検査とテストの実行（13 章）
- 単一のファイル I/O が長く止まる環境（ネットワークドライブなど）での停止の期限切れ（8 章）。テストでは取消で止まる場合だけを確かめた
- 検証スレッドの起動の失敗（`spawn` のエラー）。コードでは待っている保存を検査不能として除くが、テストで起こしていない
- 実際の TUI での、検査中の自動切り替えの表示（`SavedViewSwitch` の状態行）。受付順と締め切りは `SaveReceipts` の値で確かめ、TUI の描画は `bench.py verify` の手動切り替えと Home だけで確かめた
- 計測は 3〜5 回。初めて読む状態の計測は合成の Workspace だけ（実 Workspace の初めて読む状態は計測していない）
- `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window` と `discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` の比較元での再現率（12 章）
