# Cross-Contest Watch 統合レビュー修正 R3

2026-12-02。比較元は `cff58cd0ca055392163f8598a38bd3508178f806`（R2 完了時点、ブランチ `master`、開始時の作業ツリーはクリーン）。環境は macOS 26.6.2（25G83）、arm64、Apple M2（8 コア、16 GiB）、Rust stable 1.97.1（`aarch64-apple-darwin`）、Python 3.14.6。メインの測定と全回帰には大小文字を区別しないローカル APFS を使用し、大小文字を区別する一時 APFS でも監視を検証した。macOS は notify 9.0.0（notify-types 2.3.1）、Windows・Linux はロック済みの notify 8.2.0。リリース保留を継続する。 [統合レビュー](windows-cross-contest-performance-integrated-review.md) [R1](windows-cross-contest-performance-review-r1.md) [R2](windows-cross-contest-performance-review-r2.md)

## 実装前の CI 調査

`Verify / macOS Apple Silicon` のステップ7 `Clippy`（`cargo clippy --locked --all-targets --all-features`）が終了コード101。runner は macOS 26 arm64、Rust 1.100 系。ステップ6 `Check` は `--all-targets` を含まず成功した。ステップ8 `Test` と後続の Build はスキップされた。同一 run の `Verify / Windows x86_64` は Clippy と Test を含めて成功した。 [macOS のジョブ](https://github.com/toppoun/atc-rs/actions/runs/46871348702/job/143427377283) [Windows のジョブ](https://github.com/toppoun/atc-rs/actions/runs/46871348702/job/143427377269)

| macOS でコンパイルできなかったテスト | 診断と導入コミット |
| --- | --- |
| `home_saves_are_absorbed_and_only_saves_after_reopen_run` | `periodic_pass` 2箇所、`latest` 1箇所。P3 `a1cb3ce` |
| `saves_run_in_reserved_order_and_a_failed_check_does_not_hold_later_saves` | `latest` 1箇所。P4B `dced97a` |
| `saves_of_one_contest_share_its_check_in_progress` | `latest` 2箇所。P4B |
| `a_verifier_that_ends_unexpectedly_rejects_its_saves_and_is_replaced` | `latest` 1箇所。P4B |
| `background_initialization_continues_while_a_check_is_held` | `latest` 1箇所。P4B |
| `r1_worker_replacement_applies_verdicts_sent_before_its_failure` | `latest` 1箇所。R1 `e5f2de2` |

すべて `src/commands/workspace_watch.rs` の `E0425`。P2 `3b11f19` が macOS を除外したテスト補助関数に、P3 以降が共通のテストからアクセスした。P0・P1 にはこの呼び出しがなく、P2 の呼び出し元も macOS 対象外だった。P4A・P4C・R2 で同じ不整合を引き継いだ。R2 の未変更ソースで `cargo check --offline --locked --all-features --all-targets` と `cargo test --offline --locked --all-features --no-fail-fast` を実行し、実機でも同じ9件で停止した。Release と、テストを除いた CI の Check はコンパイルできる。修正では補助関数を macOS でもコンパイルし、該当テストのアサーションを維持した。

次に、補助関数の条件だけを直し、監視実装が R2 のままのユニットテストを実行した。標準サンドボックスはループバックと実通知に関わるテストで失敗し、中断した。通常権限の結果は **2,252 成功、27 失敗、17 ignored**。内訳は、未登録の epoch に対して通知を処理できない実装、他 Contest の残り177件の基準指紋を Open で同期取得する実装、macOS で書き込みを伴わない通知を保存として注入したテスト、繰り返す Home 操作で以前のプローブを再利用したテストなど。最後の二つは、実際に別の書き込みを行い、待つプローブのパスを操作ごとに確定するように改めた。通知欠落・後着順を固定するテストでは実通知を遮断する。実通知を検証するテストは FSEvents を使い続ける。 [rc14 macOS・SavedView](rc14-macos-regression-and-saved-view.md) [既往の FSEvents 検証](cross-contest-watch-phase9c1-macos.md)

R3 の途中で `same_problem_arrival_during_cancellation_prevents_old_requeue` が一度失敗した。テストは別々のチャネルへの Run 3 の送信と Run 1 の完了送信を順に行う。実装はターン先頭で完了を先に処理できるため、Run 3 を取り込む前に Run 1 の再キュー通知が出る順序がある。該当テストと先に完了を見る経路は P0 より前からあり、R3 で触れていない。R2 側の当該テスト240回では再現せず、発生率は未確定。最終の並列全回帰は成功した。

## M4・M5 の実装

- 親アンカーの物理監視、Contest の索引、基準指紋、現在の epoch の論理登録を別々に扱う。Open は対象の残りの基準指紋を優先し、対象の論理登録を確認してから接続する。Home の受信済み通知を吸収した後も接続先の登録を確認する。サンプルの初回接続検証は R1 の契約どおり。
- FSEvents は同じボリューム上の子を親アンカーで覆う。論理登録は notify の `update_paths` を通じた子の非再帰登録。epoch の変化では旧登録を取り除き、notify がイベント ID の新しい cutoff と `user_data` を設定する。inbox と保存受付の両方で epoch を照合する。FSEvents の固定窓や収集順序、R1 の無効化版、Home の受付再開境界は従来の経路を使う。
- 未登録の背景対象は、索引と基準指紋を処理してから一括で登録する。同期登録の戻り値で成功集合を確定する。進捗には基準指紋と論理登録がそろった Contest を数え、初回試行が済めば進捗を終了する。失敗が残る間は警告を表示し、対象の Open は `WouldBlock` で失敗する。Home から失敗した場合は受付を再開しない。
- 部分失敗後は同じパス・実体・epoch の試行を1秒以上空け、失敗した対象を1件ずつ再試行する。登録を理由とする `topology_dirty` の連続設定は取り除いた。実体の変化を検出した場合は配置照合を要求する。失効した対象のバックオフは新世代に引き継がない。失敗した先頭の追加が稼働集合を変更していなければ既存ストリームを使う。稼働集合が不明な場合は再構築し、複数の追加が失敗しても直前の健全な集合を復元する。
- 配置照合で残りの基準指紋を一括取得する経路を取り除いた。背景は R2 の1ターン24単位・処理単位の間で約2 ms を使う。定期照合と通知欠落の回収も既存の分割で進む。選択した Contest の残りの同期指紋取得と同期サンプル検証、1 Contest の索引、個別ファイル I/O、全体の配置・マニフェスト照合、同期の OS 登録と join に一律の2 ms上限はない。 [監視ループ](../../src/commands/workspace_watch.rs) [macOS の登録制御](../../src/commands/workspace_watch/macos.rs) [バックエンド](../../src/watcher/macos_workspace.rs)

## macOS の回帰

| 経路 | 確認結果 |
| --- | --- |
| 選択中の準備完了と背景の分割 | 90問の対象を部分的に処理した時点で Open。表示に接続後すぐ保存し、実 FSEvents のコールバックが当該 epoch に入り、`Notification` で1回正式受付した。未選択の150問・300指紋は Open・配置照合をまたいで残り、次の分割で処理。定期照合での重複受付は0 |
| 部分失敗 | テスト用に2件を拒否し、通常進捗の終了、警告、再試行までの待機、失敗先での Open 拒否、Home の受付停止を確認。正常な Contest の実通知は正式受付した。一方の拒否を解除して回復、もう一方は失敗継続とした。失敗先を同じパスで置換して新しい epoch で登録した。バックエンドの既存テストでは実際にディレクトリを消して path error も確認した |
| R1 | 異常終了した検証ワーカー後の保存受付、固定窓内外と判定適用直前の無効化、受信済み Home 通知の吸収、接続時のサンプル再検証、失効済みの判定・通知の拒否を確認。未索引の保留通知は Windows・Linux 固有。macOS では論理登録の epoch と cutoff を使い、未索引の子の保存を保留列へ移さない |
| R2 | 予約の件数・推計容量、検証依頼と判定の上限、取消済み依頼の除去、RunWorker への送信容量、過負荷時の回収と Home での吸収、指紋待ちの世代失効を確認。macOS 専用の試験で、検証の停止期限を過ぎても監視枠が埋まり、旧検証の終了後に新しい FSEvents 監視を立ち上げられることを確認。Windows のハンドル解放試験は別。notify 9 は Drop で run loop を join し、通知ハンドラと検証処理の所有権は R2 の監視枠に残る |
| 実ファイル操作・表示 | 実 FSEvents を使う回帰で通常保存、Atomic Save、同じ内容の再保存、chmod のみ、削除と再作成、複数 Contest の保存、自動切り替え、Home、配置変更と監視停止を確認。手動切り替えの競合、通知欠落・後着重複、実行前無効化は同期点または注入を使う回帰で確認した。Refresh・Migrate・Recovery、symlink と特殊ファイルは合成 fixture・ループバックを使う全回帰で確認した |
| APFS | メイン APFS で大小文字を無視する alias の保存、大小文字を区別する一時 APFS で別ファイルの小文字名を除外し正規名を受け付けることを、デバイス ID が異なる二つのボリュームを含む Release TUI で確認。最終 Release で別ボリューム上の symlink と FIFO を保存候補から除外し、通常ファイルに戻した後の保存を受け付けた。大小文字を区別する側で監視モジュール62件も成功 |

macOS 向け追加3件は既定の並列で12回（36件）成功。検証停止の試験では25 ms のテスト用期限を使用し、OS スレッドの生成失敗や FSEvents API の長時間停止を誘発していない。 [追加した macOS テスト](../../src/commands/workspace_watch/tests/macos_regression.rs) [OS 別の手順](cross-contest-watch-validation.md)

## Release の比較計測

同一 Mac の 140×42 PTY、隔離した XDG 設定、240件の2問 Contest と90問・150問の各1件で測定。各問題にサンプル1件。既存 macOS PTY の画面・プロセス計測を再利用し、別の計測用 Release では [既存計測コード](../../tools/cross-contest-perf/README.md) のイベント記録に論理登録・正式受付を加えた。実 Workspace、Cookie、設定、Registry は使用していない。通常 Release と計測用 Release はそれぞれ前後3試行。同一 Mac・fixture の比較であり、Windows や rc14 の別規模の値との直接比較は行っていない。

| 指標（ms、中央値） | R2 | R3 |
| --- | ---: | ---: |
| 最初の画面表示 | 36.7 | 42.4 |
| 選択中の監視準備完了 | 220.0 | 37.9 |
| 全242件の論理登録完了 | 220.0 | 169.4 |
| Home から再 Open | 25.7 | 26.4 |
| 手動で別の小規模 Contest を表示 | 27.2 | 30.8 |
| 保存 → 正式受付 | 184.9 | 181.9 |
| 正式受付 → RunStarted | 0.091 | 0.121 |
| 90問を手動 Open | 127.2 | 144.5 |
| 150問を手動 Open | 247.6 | 281.6 |
| 90問の初回接続での同期検証 | 7.43 | 6.90 |
| 非同期検証中に別 Contest への入力確定 → 描画 | 28.3 | 27.6 |
| 背景初期化中の切り替えダイアログ表示 | 0.53 | 0.53 |
| 終了キー → プロセス終了 | 24.4 | 26.1 |

R2 の計測用 Release は3試行とも初回の画面接続で論理登録がなく、選択中の登録完了は全体登録まで遅れた。R3 は3試行とも接続時に登録済みだった。150問側を保存した後、その検証中に別 Contest への切り替えを確定した。検証自体の中央値は R2 17.39 ms、R3 12.76 ms。背景初期化中のダイアログは別の3試行で、初回描画直後に開き、双方の全試行で全体登録の完了より前に描画された。通常 Release の保存から自動表示は R2 206.0 ms・R3 217.1 ms。R3 の1試行は 689.1 ms で、内訳を取っていない。画面表示・手動 Open の中央値は今回の3試行では R3 が長い。実機の小標本のため原因と恒常的な差は未確定。

| 資源（各状態60秒、プロセス単位） | R2 | R3 |
| --- | --- | --- |
| Contest 表示中 | CPU 0.033%、RSS 13.33–19.77 MiB、7スレッド、17 fd | CPU 0.027%、RSS 17.59–21.27 MiB、7スレッド、17 fd |
| Home 滞在中 | CPU 0.020%、RSS 15.62–19.23 MiB、7スレッド、19 fd | CPU 0.027%、RSS 14.38–20.16 MiB、7スレッド、19 fd |
| Home 往復（各試行4回） | 7–8スレッド、19 fd | 7–8スレッド、19 fd |
| 登録完了時 | 242論理登録、親アンカー1 | 242論理登録、親アンカー1 |

アイドル観測は各バイナリ・各状態1窓。5秒間隔で採取し、15秒の照合周期を複数含む。往復で fd とスレッド数に累積増加は観測しなかった。親アンカー数は確認済みの登録集合を計数し、OS のストリーム開始回数は計数していない。 [先行の macOS Release 計測](cross-contest-watch-phase9a-macos.md)

## 全回帰と公開前の確認

| 実行 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check`、`git diff --check` | 成功 |
| `cargo check --offline --locked --all-features --all-targets` | 成功。既存の `settings_store` 1件 |
| `cargo clippy --offline --locked --all-targets --all-features` | 成功。通常14警告、テスト14警告。補助関数のみ直した R2 は通常14、テスト15。差は使われていなかったテスト補助関数1警告の解消 |
| `cargo test --offline --locked --all-features --no-fail-fast` | **2,368成功、0失敗、17 ignored**（ユニット2,285件、統合83件、既定の並列・8コア） |
| `cargo build --offline --locked --release` | 成功。`settings_store` と `folder_selection` の既存2警告 |

既存の ignored は子プロセス用補助15件（Unix 専用 detached pipe 2件を含む）、手動計測2件。Windows R2 の記録は2,423件・15 ignored。版が異なり、Windows のディレクトリ登録・ハンドル解放、未索引のネイティブ通知と Unix/macOS 固有の回帰の選択が異なる。件数差をそのまま未実行テストの件数とはみなさない。

- **Windows** は R2 の成功ログを確認した。R3 適用後は未実行。全ターゲット Clippy・全回帰に加えて、初回のディレクトリ登録、未索引通知の順序、Home の反復プローブ、部分失敗・停止後のハンドル解放を再検証する。
- **Linux** の実行環境は手元にない。inotify の登録と未索引通知の保留は Windows と同じ構造で、FSEvents 固有の登録・再試行は適用されない。Linux 実機で次を実行し、同一パスへの Contest 置換、未索引通知の世代帰属、無効化と正式受付、Home 再開境界、部分失敗、通知欠落、symlink・特殊ファイル、fd・スレッドの解放を確認する。 [Linux の確認手順](cross-contest-watch-validation.md#計測と-os-固有の確認)

```sh
cargo check --locked --all-features --all-targets
cargo clippy --locked --all-targets --all-features
cargo test --locked --all-features --no-fail-fast
cargo test --locked --all-features commands::workspace_watch
cargo test --locked --all-features watcher::tests
```

- **残る非保証範囲**。FSEvents の任意の配送遅延や欠落を防げず、照合が先に受け付けた書き込みでは自動表示されない。既存世代まで健康か確定できない OS エラーではバックエンド再構築と回収を行う。inode の再利用や発生率、実際の FSEvents の物理ルート上限、任意のネットワークボリューム、macOS CI の Rust 1.100 系は今回未検証。リリース前に R3 の macOS CI・Windows CI、Linux 実機の作業を行う。P4D・P5・P6、Source Snapshot、リリース操作は今回の範囲外。
