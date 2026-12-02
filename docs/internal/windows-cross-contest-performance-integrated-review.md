# Windows Cross-Contest Watch 性能改善 P0〜P4C 統合レビュー

2026-12-02。開発者向けの独立レビュー記録。対象は `b1ed8cdcde4788a5d7e05caec5f8c5dce2843411`。Windows の全回帰は成功した。**リリースは保留**。検証ワーカーの異常終了後の受付停止、旧登録の通知による新世代の実行、サンプル無効化と受付の順序、Home の受付再開境界を修正してから再判定する。Critical 0 件、High 4 件、Medium 5 件、Low 2 件。ユーザーデータの破壊や、破損した対象問題のサンプルで合格を記録する経路は確認しなかった。

## 1. 対象コミット

Git の親子関係と各コミットの差分で特定した。表の左側は比較元で、レビュー範囲に含まれるコミットは右側。P0 と P1 は同じコミットに入っている。P0 の比較測定は `72c9a4c`、先行調査は `cfbe638` を参照しており、P0・P1 を取り込む直前の Git 上の親は `3f53512`（`v0.1.0-rc.14`）。開始時の作業ツリーはクリーンだった。

| Phase | 親 | 実装コミット | 対象 |
| --- | --- | --- | --- |
| P0・P1 | `3f53512` | `444808f9c70096e9de0b51e1596993547904ffac` | 計測ハーネス、Contest 単位のサンプル検証の遅延 |
| P2 | `444808f` | `3b11f1975d3f5b755738fa0460531793d7002b60` | Windows・Linux の登録と基準指紋の順序、起動時の再照合の削減 |
| P3 | `3b11f19` | `a1cb3ce5fefb2012ba45ec55323ffb42af3e286e` | 監視基盤の Home 越しの再利用、実行世代の終了、Windows のハンドル解放 |
| P4A | `a1cb3ce` | `de553afa4d07fe02cc45675d8eb65ab6a933f586` | 背景の索引・基準指紋、Open の優先化、未索引通知の保留 |
| P4B | `de553af` | `dced97a1c1257250b7e88092c67d1ab00b55a669` | 非同期の Contest 検証、保存の順序予約 |
| P4C | `dced97a` | `b1ed8cdcde4788a5d7e05caec5f8c5dce2843411` | 表示準備の検査記録の再利用 |

設計記録と実装を照合し、実行・表示・FS の境界を追った。以下の「再現」は Windows の調査用コピーで既存の経路に条件を与え、記載した結果を観測したもの。「コードで確認」は実行順または寿命から導けるもの。macOS 固有の結果と障害の発生頻度は実機未確認。調査用 Rust テストは `target/integrated-review/` のみに置いた。 [構造](ARCHITECTURE.md#workspace-監視の内部経路) [動作契約](INVARIANTS.md#5-watch--tui-consistency) [性能調査](windows-cross-contest-performance-study.md) [OS 別検証](cross-contest-watch-validation.md)

## 2. 発見事項

| 重要度 | ID | 問題 | 導入 | リリース前 |
| --- | --- | --- | --- | --- |
| High | H1 | 検証ワーカー交換で、旧ワーカーの検査待ちが FIFO の先頭に残る | P4B | 修正 |
| High | H2 | 未索引時の旧登録の通知に、新しいディレクトリの epoch を付ける | P4A | 修正 |
| High | H3 | 既に届いた無効化通知より前に、検証の合格で保存を受け付ける | P4B、P4C でも同じ順序に依存 | 修正 |
| High | H4 | Home 中に届いた通知を、再 Open 後の保存として実行できる | P3、P4A が窓を拡大 | 修正 |
| Medium | M1 | 未検証の世代に、接続前に古くなったサンプル検査を適用する | P4C | 修正、または接続時の再利用を見送る |
| Medium | M2 | 保存待ちと取消済み検証ジョブに容量の上限がない | P4B | 修正 |
| Medium | M3 | 停止失敗後の作り直しで、終了未確認のスレッドが累積し得る | P3・P4B | 修正 |
| Medium | M4 | macOS で表示済み Contest の論理登録が遅れる。部分失敗で即時再試行する | P4A | 修正と実機確認 |
| Medium | M5 | 通知優先の索引、macOS の照合、受付列の排出が時間分割の外にある | P4A・P4B | H2・M2・M4 と合わせて対処 |
| Low | L1 | 自動切り替えで使わない検査記録を画面が保持する | P4C | 次の修正に含められる |
| Low | L2 | テスト手順と実装の記述に現行と異なる箇所がある | P2〜P4C | 関連修正時に更新 |
| Informational | — | 通知が欠ける初期化区間と Home 越しの配送の限界、Stress 読み込みの改善候補 | 既知の非保証と後続案 | 3・6 節を参照 |

### H1 検証ワーカーの異常終了後に全体の保存受付が止まる

**再現。** Contest A の検証を既存の `VerificationHook` でパニックさせ、判定チャネルの切断を確認してから、監視側が切断を処理する前に未検証の Contest B の保存を処理した。B は新しいスレッドで合格するが、A は `Verifying` のままで、二件とも受付数は 0。実際の監視では、一つの `process` のソース列、または一つの回収スライスの途中でもこの順序が成立する。 [依頼と置き換え](../../src/commands/workspace_watch.rs#L1499) [判定の受信と先頭待ち](../../src/commands/workspace_watch.rs#L1588) [既存の異常終了テスト](../../src/commands/workspace_watch.rs#L6036)

`submit` が切断を返す経路は古い `SampleVerifier` と判定受信側を先に捨てる。旧トークンを処理する `Taken::Ended` は、その後の正常な受信側から来ない。消えた判定には旧ワーカーが既に送信した判定も含まれ得る。未検証の別 Contest を使う点が既存テストとの差で、既存テストの後続 Contest は合格済みなのでワーカーを交換しない。ワーカーの切断処理を一本化し、交換前に旧ワーカーに属する全トークンを失敗として確定、または予約順を保って再依頼する。生成失敗にも同じ処理を使う。

### H2 未索引の旧通知が新しい登録世代の保存になる

**再現。** `abc480` が未索引の間に旧ディレクトリの `A.py` の通知を `early` に記録。ディレクトリを退避し、同じパスに別実体の健全な Contest とソースを作る。索引より先に `reconcile` が新しい経路を認識すると、`set_interests` は親パスの文字列が一致するので旧通知を保持する。`index_sources` が新しい epoch を付け、Windows の調査用テストでは新しいソースの保存として一件受け付けた。通知は差し替え前に受信済みで、新しい登録の保存は注入していない。受信が `index_notified` のスナップショット取得後、同じターンの配置照合までに起きる順序でも成立する。 [保留と昇格](../../src/watcher.rs#L186) [関心の更新](../../src/watcher.rs#L259) [経路の置き換え](../../src/commands/workspace_watch.rs#L1896) [未索引の優先処理](../../src/commands/workspace_watch.rs#L2127)

Windows・Linux の未索引期間に限定される。実行側の所有確認は新しい Contest に対して成功でき、古い通知に基づき新しいソースが実行・自動表示される。保留時点から物理登録を識別する ID を持たせ、経路・実体再登録で保留を失効させる。同一パスの再登録時の関心の切り替えと、後着コールバックの扱いもテストする。索引済みの古い epoch を捨てる既存テストでは扱えない。

### H3 無効化の通知が監視側に届いていても合格で受付できる

**再現。** P4B の検証が正常な 2 問分を読み、判定を送ったことを `Wake` で確認する。`tests` を空のディレクトリに差し替え、固定窓の期限を過ぎたトポロジー通知を inbox に置く。次の `run_turn` で、先に `advance_admissions` が保存を数えて `Run` を送り、その後に同じターンの `process` が合格を消した。保存対象を健全な問題に限定し、別の問題だけが壊れた置換なら、対象問題の再検証は通る。既存のトークン照合は、`process` が**既に適用した**無効化には有効。 [ターンの順序](../../src/commands/workspace_watch.rs#L846) [無効化](../../src/commands/workspace_watch.rs#L1158) [判定と受付](../../src/commands/workspace_watch.rs#L1588)

P4C の有効時刻も同じ境界に依存する。`record` が時刻を記録していても `samples_invalidated_at` に反映するのは `process`。稼働中の `Command::Open` は通常バッチを取る前に処理される。固定窓内の `Rescan` が Evidence の走査より後に到着しても、`tests` 実体とマニフェストが同じなら接続と直後の予約の受付が先に進み得る。Home 中の接続も冒頭の取り出し後に届く通知を比較しない。さらに P4B の遅延受付は `is_stale` と epoch を見るだけで、予約後の外部 Migrate で現在のマニフェストが変わっても照合の前なら古い受付を記録できる。物理実行と自動表示は所有再確認で拒否するが、受付、ソース選択の更新、ほかの実行への先取りはその前に起き得る。 [時刻の記録](../../src/watcher.rs#L104) [接続](../../src/commands/workspace_watch.rs#L989) [実行前再検証](../../src/commands/attempt_executor.rs#L265) [自動表示の確定](../../src/commands/watch_tui/saved_view.rs#L98)

固定窓でのソース集約を維持しつつ、無効化の version を inbox への記録と同時に進め、判定適用・Evidence の採用・正式受付の境界から参照する。少なくとも判定適用と正式受付を期限済みバッチに先行させず、固定窓内の競合も別にテストする。遅延受付で世代の所有・マニフェストを確かめる。`tests` が変わった後の判定を見分ける実体検査は、通知未達の補助にもなる。

### H4 Home の受付再開前に受信済みの保存が実行される

**再現。** Home で未索引の A を再 Open。`attach` 冒頭の `take_received` の後、A の基準指紋を読む既存の `StartupPoint::Baseline` で、すでに索引済みの B を保存し、B の通知を inbox に記録する。その場では `suspended` のまま。再 Open が返った後、B が一件受け付けられた。P3 にも、冒頭で通知を取り出してから同期の接続検査を終えるまでの同じ窓がある。P4A の対象優先の索引と全基準指紋取得、P4C の同期フォールバックはこの窓に入る。 [再 Open](../../src/commands/workspace_watch.rs#L989) [基準指紋を優先する接続](../../src/commands/workspace_watch.rs#L1090) [Home の既存テスト](../../src/commands/workspace_watch.rs#L4771)

画面が Home の間は実行せず、再 Open 後に実行・自動表示する。OS からの通知が**再開後**に遅れて届く既知の非保証とは別で、アプリには既に届いている。接続の成功を確認してから、保留を含む inbox の受付境界を一度確定し、その境界までを Home のまま吸収してから再開する。初回の `index_notified` と `take_received` 間に到着する `early` も同じ境界で扱う。固定の待ち時間や全ソースの読み直しに頼る必要はない。

### M1 P4C が初回の Contest 検証時点を前に移した

**再現。** 初回 Open の準備で正常なサンプルから Evidence を取得。Watcher が起動する前に `tests/A/sample-1.in` を同じ場所で不正 UTF-8 に変える。ディレクトリ・マニフェストは触らない。Evidence を渡した最初の接続は成功し、別の未検証の監視に Evidence を渡さずに同じ接続を行う対照は `InvalidData` で拒否した。同じ窓の中で消去、対の破壊、リンクへの置換でもトップレベルの `tests` の実体は維持できる。対象問題の実行は最新サンプルで異常を検出するが、別の健全な問題の保存は合格を共有して実行し得る。表示で数えたサンプル数もその間は古くなる。 [Evidence の実体照合](../../src/workspace.rs#L1918) [表示データへの再利用](../../src/commands/watch_tui.rs#L2765) [合格の昇格](../../src/commands/workspace_watch.rs#L684)

P1 でも Contest 単位の走査に原子性はなく、合格後の `tests/<問題>/` の変更を監視しない。今回の差は、**世代が一度も合格していない接続の前**に起きた変更で、P4B の同期再検証なら捕捉できたケースが増えたこと。P4B の保存側にも検証終了から正式受付までの窓はある。P4C がその窓を表示準備、Stress・User Input 読み込み、初回の探索、索引、接続まで広げたことは独立に評価が必要。

まず初回合格の同期再確認を復元するか、検証と接続を近づけて変更の証拠を確認できるまで Evidence の受付昇格を無効にする。表示内の重複走査の削減は別に維持できる。再利用を続ける設計なら、既知の無効化 H3 と、問題ディレクトリ・サンプルの内容を検査した根拠の生存確認が必要。ディレクトリ属性だけでは同じファイルへの上書きを検出できず、時刻の復元にも弱い。Windows で長く保持するディレクトリハンドルは Rename を妨げ得るため、ハンドル保持だけで解決しない。

### M2 検証待ちの保存と取消済みジョブに上限がない

**コードで確認。** 先頭の検査でファイル I/O が止まると、合格済み Contest の同じファイルの反復保存でも、各バッチで `admissions.push_back` に到達する。4,096 は単一の集約窓のパス数の上限で、予約件数の上限ではない。さらに `invalidate_samples` は旧ジョブに取消フラグを立てるだけ。トポロジー通知で何度も `restart_sample_checks` を実行でき、単一世代でも取消済み `Job` が無制限の `mpsc::channel` に残り、古い `Arc<RunContext>` を保持する。判定チャネルも無制限。判定が追い付いても、先頭の検査が外れると一ターンで全件を送るので、監視要求の遅延や `RunWorker` のコマンドチャネルへの集中が起きる。 [予約](../../src/commands/workspace_watch.rs#L1377) [再依頼](../../src/commands/workspace_watch.rs#L1569) [チャネルと取消](../../src/commands/workspace_watch/verifier.rs#L48) [P4B の上限説明](windows-cross-contest-performance-p4b.md#9-キューと資源の上限)

ジョブは世代・検証版をキーとして未処理のものを置換できる有界な構造にし、待ち保存の件数とバイト数にも上限を置く。反復保存の集約や過負荷時の回収を導入する場合は、捨てた受付番号・通常通知による自動表示・同じ内容の再保存の扱いを定義する。監視側を満杯のチャネルでブロックすると P4B の応答性を失う。止まった検査を模擬した飽和テストで、Home・失効・再開と他 Contest の動作を測る。

### M3 5 秒の期限切れはスレッドの終了を保証しない

**検証ワーカーは再現、Windows の OS ハンドル待ちはコードで確認。** テスト用フックを取消を見ずに待つようにし、`SampleVerifier::stop` に 25 ms を与えると `TimedOut` が返り、フックを解放するまで処理は生存した。本番の定数は 5 秒。`WorkspaceFileWatcher::close` も `atc-watch-release` の終了を待つチャネルを期限で手放す。notify 8.2.0 の Windows 実装の `unwatch` はサーバーに要求を送るだけで、停止は `CancelIo`、`CloseHandle`、場合により期限なしの完了待ち。`configure` の応答は以前の解除要求を通過した証拠で、`Drop` の停止要求の完了や notify スレッドの join を意味しない。通常完了時の祖先 Rename は Windows 回帰で成功した。実際のカーネル I/O で 5 秒を超える条件と、長時間停止後のハンドル数は未計測。 [クローズ](../../src/watcher.rs#L363) [検証の停止](../../src/commands/workspace_watch/verifier.rs#L123) [Windows 確認テスト](../../src/commands/workspace_watch.rs#L4912) [notify の呼び出し順の記録](windows-cross-contest-performance-p3.md#123-windows-のハンドル解放の確認最終確認notify-820-のソース)

`WorkspaceRuns` は `take()` で監視を外し、エラーで終わった Open の次に新しい監視を作れる。既に終了した監視の停止エラーは再 Open で捨てる経路がある。同じ Config の健全な Home 往復は基盤を一つ再利用する。期限切れの後、作り直し → 再度の停止失敗を反復すると、旧検証スレッドや `atc-watch-release` と notify サーバーを追跡しないため、並存数に上限がない。スレッド生成失敗や監視のパニックも通常の解放確認を通れない。監視停止の主エラーにより後続の停止エラーが隠れることもある。未終了の停止ハンドルを Workspace の再起動判定に残し、終了未確認の同種ワーカーを無制限に起動しない。通常の再利用経路と、期限切れ後の再 Open の両方をテストする。 [停止・作り直し](../../src/commands/watch_tui.rs#L614) [監視スレッドの終了処理](../../src/commands/workspace_watch.rs#L295)

### M4 macOS の登録・準備完了の境界が一致しない

**コードで確認。** FSEvents はアンカーを先に登録し、Contest の論理登録には epoch に対応する `user_data` を付ける。別の Contest を開くコマンドが、背景ですでに索引されたが基準指紋取得が終わっていない Contest に来ると、`take_baselines_of` は実行されるが `indexed` は `false` なので登録のための `reconcile` は行われない。他の初期化が残っていれば、その Contest の画面が出ても通常通知は epoch を満たさず、登録まで自動表示候補にならない。後続の回収が内容差を拾える場合はある。初回進捗を消す判断も基準指紋までで、バックエンドの登録成功より先。 [Open の macOS 分岐](../../src/commands/workspace_watch.rs#L1090) [進捗と登録要求](../../src/commands/workspace_watch.rs#L2166) [epoch の判定](../../src/watcher.rs#L140) [登録差分](../../src/watcher/macos_workspace.rs#L12)

登録が部分的に恒久失敗し、該当 Contest の `sources` が残ると、`finish_initialization_if_done` はターンごとに `topology_dirty` を立て直す。次のターンで全体 `reconcile` を実行しても `installed` は欠けたままになり得るため、20 ms の待ちや定期照合の間隔を挟まず反復する。回収窓の再作成も起き得る。開いた対象の論理登録を成功確認した上で準備済みとし、登録失敗を進捗・バックオフに反映する。FSEvents の論理登録と、親アンカーに物理ストリームが存在することは別々に測る。

### M5 時間分割を通らない初期化と受付処理がある

**コードで確認。** 通常の `advance_initialization` は 1 Contest の索引または 1 ソースの読み込みを終えてから 2 ms の予算を見る。`index_notified` は保留のある全ディレクトリを予算なしで索引する。最大 4,096 パスの `early` には正規ソース以外も入り得る。索引中の callback は次のターンに残る一方、すでに索引済みの後着 callback が先にバッチに入る。P4A が記録した順序の例外は、別の保留 Contest を索引している場合にその I/O の全時間まで広がり得る。P4B は処理順を保存するため、この順序逆転を補正しない。macOS の同期 `reconcile` は `take_baselines()` で残りの指紋をすべて読む。Windows の notify の動的登録も応答を同期に待ち、停止処理専用の 5 秒はここに適用されない。 [優先索引と予算](../../src/commands/workspace_watch.rs#L2127) [macOS の全基準指紋](../../src/commands/workspace_watch.rs#L1953) [P4A の順序の限界](windows-cross-contest-performance-p4a.md#61-windowslinux)

Open 対象の同期スキャンと長い単一 I/O 自体は現行設計の制約。通常ターンでの優先索引・受付排出には、作業量の上限と、保留に残る先着イベントを追い越さない規則を組み合わせる。`unstamped` の項目は `retire_many` で削除されず、取り出しまで古いパスが残る。索引を繰り返すと同じパスを積めるため、現行ソース数だけでは上限を説明できない。`pending` は一回の探索で得た Contest 数に比例し、過去の探索結果を連結しない。 [索引の失効](../../src/commands/workspace_watch.rs#L1761) [基準指紋待ちへの追加](../../src/commands/workspace_watch.rs#L2034)

### L1 自動切り替えは Evidence を使わず画面に保持する

**コードで確認。** 通常開始は `input.samples.take()` する。`SavedViewSwitch` は受付済みの世代へ `start_saved_view` で購読するので `Command::Open` を通さず、Evidence 入りの `PreparedContestEntry` を `with_view_workers` に渡す。画面はサンプル件数等を移動した後も `input.samples` を保持する。従ってマニフェスト（上限 16 MiB）と収録した問題の複製が、表示を替えるまで余分に生きる。一画面につき有限。自動切り替えの入力では Evidence を画面に渡す前に消費・破棄する。 [通常開始](../../src/commands/watch_tui.rs#L2381) [自動切り替えの開始](../../src/commands/watch_tui.rs#L2517) [表示入力の移動](../../src/commands/watch_tui.rs#L2642)

### L2 検証手順と保証の記述

**コードで確認。** OS 別検証の「Home の往復で監視登録とワーカーが解放」「Windows の Ready 前の初期指紋照合」は現在の P2・P3 と合わない。`ARCHITECTURE` の接続と `verify_watch_samples` の説明は Evidence が使えない場合の同期フォールバックと、なお合格済みなら再実行しない経路を併記すると明確になる。`INVARIANTS` の受信済み無効化、旧登録、Home、異常終了後の受付、および P4B・P4C の資源寿命は H1〜M4 と L1 の修正に合わせて更新する。 [OS 別検証の確認項目](cross-contest-watch-validation.md#確認項目) [監視フロー](ARCHITECTURE.md#workspace-監視の内部経路) [動作契約](INVARIANTS.md#5-watch--tui-consistency)

## 3. P0〜P4C の設計と維持される契約

### P0 と P2 の観測境界

P0 の ConPTY は実バイナリを操作し、`instrument.py` はソースのコピーだけに計測箇所を挿入する。Open の描画、初期化ステータスの終了、予約、正式受付、`RunStarted` は別の観測点。`RunStarted` はサンプル読み込み完了や解答プロセス開始より前。`max_turn_ms` は 5 ms 以上を記録する計測で、0 は該当イベントがないことを表す。短い CPU の窓は 15 秒周期の照合を含むかで差が出る。`init` の画面上の完了とバックエンドの登録成功も、部分失敗時は別に確認する必要がある。 [ハーネス](../../tools/cross-contest-perf/README.md) [計測の挿入箇所](../../tools/cross-contest-perf/instrument.py)

Windows・Linux の P2/P4A は探索 → 関心設定 → ディレクトリ登録 → 各ソースの基準指紋。通常通知は初期基準と同じ内容でも受付対象。未索引通知をいったん保留し索引に失敗した Contest の通知を捨てるため、壊れた所有・経路で無理に実行しない。基準指紋より前の通知が欠けた書き込みは開始状態。P4A でこの非保証期間は Workspace の Ready 後にも Contest・ソースごとに残る。基準取得後は 1 秒ごとのマニフェスト属性確認と 15 秒周期の配置・所有・指紋照合がある。指紋比較の到達前に元へ戻った書き込みや内容差のない保存と、通知欠落の時系列は復元しない。回収は通常通知を待ち、同じ実体・内容・時刻の後着を重ねて実行しない。通常通知の固定窓をまたぐ重複は従来からあり、P4B の予約時の指紋消費はその一般的な解消策ではない。 [初期登録と再照合](../../src/commands/workspace_watch.rs#L1807) [分割照合](../../src/commands/workspace_watch.rs#L1206) [基準と保存](../../src/commands/workspace_watch.rs#L1258) [P2 の非保証](windows-cross-contest-performance-p2.md)

通常バックグラウンドは Open を待たずに進む。Open のターンでは対象を優先し、残りの指紋を取ってから接続する。未索引候補の所有・ルートが変わると診断で旧実体を拒否し、次回照合でやり直す。初期化中の Home も索引を継続し、停止時には進行中の処理から戻ったところで中断する。H2・H4・M4・M5 は、この構成で例外的に境界をまたぐ経路。 [登録時の診断](../../src/workspace/diagnosis.rs#L149) [索引失敗と背景処理](../../src/commands/workspace_watch.rs#L2103)

### P1・P4B・P4C の検証範囲

- **登録と実行の所有確認。** Workspace を探索し、ルート・Contest ディレクトリの実体、所有経路、Recovery、マニフェスト、`tests` 項目を確認する。監視のマニフェストは最大 16 MiB。保存予約時と物理 attempt 前には経路と現在のスナップショットを照合する。Sample Test は対象問題だけを読み、マニフェストの所有・index・task、現在の Recovery、件数・連番・入力出力の対・UTF-8・no-follow を検査し、サンプルの再読みと比較、スナップショットの再検証を行う。Evidence はサンプル本文や判定結果を実行に渡さない。 [監視の診断](../../src/workspace/diagnosis.rs#L149) [実行前の照合](../../src/commands/attempt_executor.rs#L265) [問題単位のサンプル読み込み](../../src/workspace.rs#L2089)
- **判定の等価性。** 静止した、登録済みマニフェストと同じ問題一覧に対する構造・内容の合否は一致する。両者が `visit_problem_sample_pairs` と `validate_regular_utf8_at` を使用し、`tests`・問題ディレクトリなしは期待 0 件なら通す。unsafe entry は no-follow で拒否する。`verify_watch_samples` は実行世代のディレクトリ実体を必須とし、取消と詳細な `RepairReason` を返す。`check_contest_samples` は `validate_contest_paths` を行い、不正データを `Broken` にまとめて、スナップショット取得に失敗すると Evidence なしで分類を続ける。全診断の未所有 `tests` 項目チェックや Recovery の分類とは範囲が異なる。二つの関数に欠落・件数・エラー分類のループがあるので、共通の走査と分類の変換に寄せる余地がある。 [監視の検証](../../src/workspace/diagnosis.rs#L234) [サンプルの分類](../../src/workspace/diagnosis.rs#L382) [表示準備の検証](../../src/workspace.rs#L1984)
- **Evidence の実物と時間。** `began` は Contest ディレクトリを開いてから、マニフェストのスナップショットとサンプルを読む前。保存するのは、ディレクトリ実体、完了済み Recovery の名前集合、マニフェストのバイト列とファイル ID、問題一覧、`tests` ディレクトリ ID または不在、開始時刻。サンプルごとの実体・属性や問題ディレクトリの一覧は保存しない。単一ファイルの読取中のサイズ、時刻や実体の観測と開き直しは行うが、全ファイルがある一時点で同時に健全だったことを示さない。`open` の現行所有・Recovery・マニフェスト照合と `tests_unchanged` は別の操作で、その間にも置換は可能。表示側の件数の再利用は問題一覧だけを照合する。 [Evidence](../../src/workspace.rs#L1918) [ファイル読取の境界](../../src/safe_file.rs#L457) [マニフェスト比較](../../src/workspace.rs#L2126) [表示件数](../../src/commands/watch_tui.rs#L2765)
- **無効化の根拠。** 通知を受信した時刻は変更がそれ以前に起きたことを示す。処理時刻を使うよりも、Home 中の古い通知とその後の準備を正しく順序付けられる。受信後に走査が始まれば、その通知の原因となった変化以後の状態を読むという一方向の条件。遅延・欠落、走査中に先に読んだ問題の変更、バッチ未処理の通知には十分でない。Home 入りの時刻で以前の Evidence は弾くが、Evidence 自体は `RunScope`・epoch に結び付かない。同じ Recovery・マニフェスト実体・問題・`tests` 実体が再登場すれば、同一性の比較だけでは途中の失効を表せない。管理された Refresh・Migrate によるマニフェストの実体置換や Recovery の変化は通常この比較で検出する。 [時刻と再利用条件](../../src/workspace.rs#L1934) [Home と無効化](../../src/commands/workspace_watch.rs#L1024)
- **Unix の inode 再利用。** `(dev, ino)` だけで寿命を比較する。走査のディレクトリハンドルは接続まで保持しないので、`tests` の削除後、同じデバイス上の別ディレクトリが inode を再利用し、通知が未達なら比較に通る余地がある。マニフェストも同じバイト列と再利用 ID の場合は区別できない。Windows は volume serial と file index で比較する。Windows の正常な置換検出のテストは旧 `tests` を退避して残すので、ID 再利用の検査ではない。これは設計上の限界で、APFS・Linux での再現率は未計測。 [実体 ID の定義](../../src/workspace.rs#L2585) [OS ごとの実体取得](../../src/workspace.rs#L2675) [置換テスト](../../src/commands/workspace_watch.rs#L3755)

### P3 の状態遷移と P4B の保存順

| 状態・操作 | 確認した動作 |
| --- | --- |
| 初回 Open | `WorkspaceRuns` が Config で ON/OFF を確定。ON は Workspace の RunWorker と Watcher を作り、対象の索引・基準・接続を待つ。初回の監視開始後は他 Contest の通常通知も受付可能。Open 失敗では `enter_home` で吸収・停止する。失敗判断までの間に既に始まった試行は中断する |
| 手動切り替え | `ManualCommit` が予約済み番号までを表示の候補から外す。検査中の予約を実行列から取り消す操作ではない。通常の ON の遷移は購読だけを外し、RunScope、キュー、結果を使い続ける。まだ固定窓にあって予約前の通知は締め切りに含まれない |
| 自動切り替え | 正式受付後、通常通知だけを候補にする。先行候補の準備中に新たに正式受付されれば再照合で先行候補を落とす。新しい予約が検査中なら、公開済みの古い候補が先に見えることはある。User Input 編集・モーダル等では確定を保留する。回収や再キューは表示を動かさず、準備失敗で以前の候補に戻らない |
| Home 復帰・滞在 | `suspend` が受付停止、予約吸収、候補消去、全 `RunScope` を失効、実行中 attempt を中断・join、待機と結果を消去。新しい `RunScope` が索引・epoch・基準指紋を引き継ぐ。`renewed` の所有束縛は使用時に再確認し、旧 `RunContext` や旧 RunId の遅延結果から新しい世代を復元しない。Home の回収は基準指紋だけ更新し、外部変更の探索と残った初期化を続ける |
| 再 Open・Config 変更 | ON で `[runner]` が同じ、関係するスレッドが生存していれば再利用。OFF・Runner 設定変更・故障時は基盤を作り直す。保存番号の境界より後だけが新しい候補。遅延・欠落通知の非保証に加え、H4 は実際の受信境界とのずれ |
| Refresh・Migrate | TUI Refresh は `pause` で対象を失効し予約を除去、実行を join してから適用し、`resume` で新しい登録を作る。別 Contest は継続。Migrate と別プロセスの Refresh は同じ pause を共有しない。所有・Recovery・マニフェスト変更を通知、照合、物理実行の直前に検出する。照合前の旧世代の正式受付・通常通知は H2・H3 の境界が残る |
| Workspace 離脱・切り替え・終了 | 現 UI の Workspace Home に Global Home へ戻る操作や、稼働中の Workspace を別ルートに入れ替える操作はない。`q` は終了。Global Home から開いた場合も同じ終了経路で受付を閉じる。別 Workspace は別 `WorkspaceRuntime`、登録と RunScope を共有しない。終了時は RunWorker の停止を先に要求し、監視、実行、画面、提出追跡の終了を待ち、端末を復元する。タイムアウトと同期 I/O は M3・M5 の扱い |

[Workspace の開始・停止](../../src/commands/watch_tui.rs#L550) [Home とコマンド](../../src/commands/watch_tui.rs#L1360) [Refresh](../../src/commands/watch_tui.rs#L1687) [手動切り替えの締め切り](../../src/tui/mod.rs#L3790) [SavedView](../../src/commands/watch_tui/saved_view.rs#L49) [Home からの出口](../../src/tui/home.rs#L282)

受付番号は保存の存在を予約した時点、`RunId` は正式受付時に世代内で採番する。削除の予約は受付番号を消費せず、正式処理でソースを外す。同じ Contest の検証は通常経路で共有し、合格した先頭から FIFO。失敗ではその検査を開始した時点までの同世代の予約だけを除き、後から予約されたものを再検証する。H1 の停止を除けば後続は進む。`RunScheduler` は同じ対象の待ち要求を置き換え、最新要求を先頭とし、別対象の保全すべき Sample は FIFO。先取りした有効な Sample は物理試行を join してから同じ `RunId` で再キューする。従って保存受付順は、互いに独立した物理開始・完了の厳密な FIFO とは異なる。 [保存待ちと番号](../../src/commands/workspace_watch.rs#L1409) [検証失敗](../../src/commands/workspace_watch.rs#L1682) [実行の置き換え](../../src/commands/run_scheduler.rs#L104) [物理試行の join](../../src/commands/watch_worker.rs#L691)

## 4. リソースと異常終了

| 資源 | 通常時と上限 | 障害・長時間 I/O |
| --- | --- | --- |
| `RunWorker` | Workspace ごとに 1 本、物理 attempt は最大 1 件。失効で要求・保留・状態を除去する | コマンド・取消・完了のチャネルは無制限。ワーカーは異常を報告し停止状態にする。join 自体は期限なし。任意のブロック中の FS I/O が取消で解ける保証はない |
| `WorkspaceWatcher` | Workspace ごとに 1 本。コマンドは容量 8、検証の `Wake` は最大 1。先の終了を待って通常は作り直す | `request` の返答とスレッドの join に期限なし。探索、登録、指紋、同期フォールバック、終了時の実行の失効・join も待つ。二つの 5 秒の待機はクリーンアップの別段階 |
| `SampleVerifier` | 最初の保存時に起動。正常なら Home 中も 1 本を再利用。明示停止で取消、送信側を閉じ、終了を join | 生成失敗は当該トークンのエラーと警告へ変換。OS のスレッド生成失敗は未注入。異常終了の通常検出経路と競合 H1、無制限の列 M2、期限切れ M3 がある |
| notify と Windows 解放補助 | 登録を保持するため Home にも notify が残る。Windows では監視中のディレクトリの祖先を Rename できない。Contest 自体、`tests` とマニフェストの操作は通常どおり可能 | 解放確認は M3。Linux inotify の `unwatch` は同期で Rename を妨げない。macOS は FSEvents の Drop が runloop の停止と join を行い、Windows のハンドル確認を使わない |
| 通知・初期化 | `paths` と `early` はそれぞれ 4,096 パス、同パスの最終通知を保持。あふれは Rescan。`pending` は発見した経路数 | カーネル・バックエンドの配送欠落はあり得る。`unstamped` の旧項目と優先索引中の待ちは M5。保留パス数の上限は予約列の上限を意味しない |
| `RunResultStore` | ON で完了状態は 64 task・推計 64 MiB、User Input は task ごとに最新 8 件。大きな詳細を外し、必要なら完了状態も捨てる | 待機・実行中の状態は完了上限の対象外。購読は世代で照合。OFF と Standalone は現在の世代の結果を維持する。H1・M2 の列にこの上限は適用されない |
| 表示準備 | `SavedViewSwitch` は同時に 1 件。候補交代時は古い結果を捨てる。別ライフサイクルの提出追跡に操作を送らない | `Drop` で準備スレッドを期限なしで join。準備中の Stress ロック・FS の停止が Home 遷移や終了を待たせ得る。Home へ画面遷移する前に待つ既存の制約。L1 は終了後の Evidence の余分な保持 |

[監視のチャネルと停止](../../src/commands/workspace_watch.rs#L272) [実行ワーカー](../../src/commands/watch_worker.rs#L149) [結果保持](../../src/tui/run_results.rs#L13) [画面準備の Drop](../../src/commands/watch_tui/saved_view.rs#L166) [Home の呼び出し順](../../src/commands/watch_tui.rs#L1548)

## 5. 回帰テストの品質

| Phase | 確認した強み | 残る範囲 |
| --- | --- | --- |
| P0・P1 | ConPTY の計測と、本番の診断・AttemptExecutor を通るテストを分けている。破損、修復後の保存、no-follow、合格後に壊れた対象問題の実行時失敗を検査 | 合格後の別問題の破損で健全な問題が実行されるテストは、比較元 `72c9a4c` にも同じテストを入れて確認した記録がある。初回合格前の変更を見逃す M1 の対照にはならない |
| P2 | 登録応答直後・指紋の直前・指紋取得後のフックで、通知ありと意図的な欠落を分ける。`startup_notification_of_a_replaced_generation_is_rejected` は索引済みパスの旧 epoch を検査する | 欠落の注入は OS の配送飽和の再現ではない。未索引 path の帰属 H2 は別の経路 |
| P3 | `WorkspaceRuns` と実 Watcher、実ファイル操作で Home、遅延通知、RunScope の更新、active attempt の join、Windows の祖先 Rename を検査 | Native 通知テストは「一つ受信」と「同じ書き込みの全通知完了」が別。再 Open 中に届く H4 と、解放の5秒期限は既存テストで扱っていない |
| P4A | 未索引、基準指紋待ち、優先 Open、初期化の途中の Home・停止を、フックと実ファイルで検査 | `complete_initialization` で準備を確定する補助や、`step` の明示的なターン進行は検査位置を安定させるが、実運用のターン間の競合や Windows と異なる FSEvents の `user_data` 付与を代替しない。索引し直す前後、保留を確認してからバッチを取るまで、通知が大量に来る場合の時間予算が不足 |
| P4B | `CheckGate` の条件変数、Wake と channel で中断、失敗、順序、手動フェンス、Home、pause/resume を検査。別の実 Watcher テストでは将来の保存が待つこととコマンドの応答を同時に検査 | 既存の補助が `settle_admissions*` で同期化すると、通常の保存と通知無効化を同じターンで争わせない。パニック試験の後続は合格済みのため H1 を踏まない。取消を無視する停止、生成失敗、容量超過の試験が不足 |
| P4C | 実際のサンプル走査とファイル置換、マニフェスト差し替え、Home の境界、接続時の読取回数を検査 | `the_view_sample_check_accepts_exactly_what_the_contest_level_check_accepts` の参照側は `diagnose` で、`verify_watch_samples` を直接比較しない。静止した小さなケースであり、リンク生成ができない環境では当該枝をスキップする。時刻テストは `process` 済みの通知を使い、inbox に残った通知を検査しない。破損は接続成功後に挿入するため M1 の窓を検出しない |

既存のアサーションに一律に緩和を加えた形跡は確認しなかった。タイミングに依存する部分は、固定 `sleep` で順序を仮定するより、フック・チャネル・短い間隔での条件待ちを使っている。`a_held_sample_check_leaves_the_watch_thread_free_for_commands_and_saves` の `isolate_from_backend` や `Command::SourceBatch` はランダムな配送を除く一方、ネイティブ配送と固定窓の競合を通らない。逆に `actual_saves_drive_workspace_view_transitions_and_restore_the_original_generation`、Windows の Junction・祖先 Rename、`native_saves_preempt_and_requeue_the_original_sample_run_then_join_on_stop` は実際の I/O を通る。この両方が必要。 [監視の回帰](../../src/commands/workspace_watch.rs#L2713) [表示切り替えの回帰](../../src/commands/watch_tui/saved_view.rs#L260) [P4C 判定の比較](../../src/workspace/tests/diagnosis.rs#L408)

### 不安定なテストと今回の再現

| テスト・条件 | 根拠と扱い |
| --- | --- |
| `native_callbacks_received_before_reopen_are_absorbed_whatever_their_window` | P4C 記録では `dced97a` と比較先の単独実行で各 1/20。後着 callback により `reopen took the inbox` が崩れる症状は P4C の前後で比較済み。H4 は callback を再開前に注入した別の再現。今回の通常権限の全回帰では成功 |
| `discovers_new_and_moves_existing_contests_and_retires_deleted_scopes` | P4A の共有違反は比較元 `a1cb3ce` の同じ行で 2/8、最終版で 12 回成功との記録。P4B の Git Bash 実行には削除時のエラー 32 もあるが、別の位置であり同じ保持元かは未確定。Defender は仮説 |
| `worker_panics_and_sender_loss_leave_no_permanent_busy_state` | P4B の全回帰で待ち期限切れを一度記録。再実行と単独試験は成功。比較元での再現や原因は未確認。認証コードにこの範囲の差分はないが、再実行成功だけで既存の不安定さとは断定しない |
| Git Bash の C++・Ctrl+C | P4B の PowerShell 再実行で成功。コンソール・PATH の差は仮説。今回の判定は PowerShell を採用 |
| 制限権限の PowerShell の一時ファイルと HTTP | 再走時に整合性ラベル付き一時ファイルを既存の Windows 置換ガードが拒否し、ローカル HTTP テストが 60 秒以上進まない観測があった。制限下の再走を中止し、通常権限で全回帰を実施した。個々の失敗の全数比較や、ローカル HTTP の停滞原因の独立再現は行っていない |

[P4A の失敗記録](windows-cross-contest-performance-p4a.md#111-追加変更したテスト) [P4B の全回帰](windows-cross-contest-performance-p4b.md#12-全回帰windowspowershell) [P4C の前後比較](windows-cross-contest-performance-p4c.md#10-全回帰windowspowershell)

隔離コピー上の追加確認は 6 件。H1、H2、H3、H4、M1 と M3 の短縮した検証停止の期限を確認した。H2・H3・H4 は調査専用の inbox 注入で対象の順序を固定し、実ファイルの操作、実際の `attach`、照合、`run_turn`、受付経路を使った。native callback の重複や先に設定された固定窓で初期のプローブを誤らせたので、それらを制御して採り直した。Windows OS が実際にこの順序をどれだけ発生させるかは測っていない。プローブのログは Git 管理外の `target/integrated-review/probes-3.log`。

## 6. Stress 読み込みと P4D の設計評価

手動の Open・切り替えは、UI の `resolve_contest_open` → `PreparedWatchInput::resolve_for_switch` → `load_watch_input_checked` → `load_watch_data` と進む。UI がこの段階で使う正常時の結果は `destination`。確定後の準備スレッドも `prepare_workspace_contest_entry_with` → `PreparedWatchInput::load_checked` → `load_watch_input_checked` → `load_watch_data` を通る。自動切り替えは `SavedViewSwitch::prepare` から後者だけを通る（表示が同じ世代なら準備を省く）。起動時の直接 Contest 経路や Refresh 後の表示再構築も `PreparedWatchInput::load` から一度読み込む。 [UI 確定](../../src/commands/watch_tui.rs#L933) [準備後のロード](../../src/commands/watch_tui.rs#L2045) [表示用ロード](../../src/commands/watch_tui.rs#L2735) [自動準備](../../src/commands/watch_tui/saved_view.rs#L191)

各 `load_watch_data` で全 `N` 問に `load_saved_case_for_problem` を呼ぶ。成功経路の Contest マニフェストは問題ごとに **3 回読み、1 回解析**。Stress の保存先が存在しない場合もこの経路を通る。

| 読み込み | 条件と役割 |
| --- | --- |
| `ContestTaskSnapshot::capture` の `read` | Contest 実体・Recovery・マニフェストの内容とファイル ID を取得し、その解析結果から Contest ID と現在の problem index／task ID の組を確認 |
| `capture` 内の `revalidate` | 現在のパスを開き直し、解析して対象を確定する間に実体・Recovery・マニフェストが変わった場合に、Stress に触る前に拒否 |
| `load_bound_saved_case` 末尾の `revalidate` | 保存ケースの照合・読取の後に同じ束縛を確認。ケースがない場合やローカルなエラーの経路でも行い、Contest の変化は準備全体のエラーにする |

1 回の表示準備は Stress 側で `3N` 読み込み・`N` 解析。手動 Open の二段階は `6N`・`2N`（150 問で **900 読み込み、300 解析**）。通常の健康な対象ではこれに各段階の `inspect_contest_metadata`、`check_contest_samples` の Evidence 用の `ContestTaskSnapshot::read`、`load_watch_input_checked` の `load_metadata` が各 1 回加わる。手動 Open の UI＋準備なら `6N + 6` の Contest マニフェスト読み込みに相当する。これは論理読み込み数で、個々の `open` や Recovery のディレクトリ走査、Stress の `meta.toml`、監視側の探索・接続・実行の読み込みを含まない。 [スナップショット](../../src/workspace.rs#L2132) [Stress 呼び出しと再照合](../../src/stress.rs#L1399) [表示準備の Evidence](../../src/workspace.rs#L1984)

Stress 側は問題ごとの共有ロックを使い、ステージング・回復記録の所有を調べ、所有不明は全体のエラーにする。登録名の大小文字の重複を拒否し、世代ディレクトリを no-follow で開き、許可された通常ファイルだけを読み、保存済み `meta.toml` の Contest ID・問題、現行形式なら task ID も照合する。旧形式の期待出力なしのケースを通常 Sample にしない。Windows はファイルのハンドルが世代ディレクトリの Rename を妨げるため、スナップショットを読み終わってから共有ロックを外す。既存の `.atc/stress` にロックファイルがなければ共有読み込み側も no-clobber で作り得る。読取の並列化、ロックの共通化、Stress なしの早期 return は、ロック・Recovery・エラーの範囲が保たれる根拠を個別に要する。 [Stress の動作契約](INVARIANTS.md#3-stress-case-ownership) [世代・ロック・読み込み](../../src/stress.rs#L1495) [ケースの所有](../../src/stress.rs#L1930) [ロックの生成](../../src/stress.rs#L2053)

**P4D は独立した改善として価値あり。** 一段階の表示準備に限り、所有を照合済みの Contest スナップショットと一度解析した問題対応を共有する。最初の候補は `capture_contest(destination, expected)` 相当で開始時の所有束縛を確立し、既存の問題別ロック・Stress の世代読み込みと事後 `revalidate` を残す設計。`load_saved_case_for_task` は実行側ですでに束縛済みのスナップショットを受け取る。共有化のみでおおむね `N + 2` 読み込みと 1 解析にできる。スナップショットを最初に読み、最後だけ照合して `O(1)` にする案は、途中の各問題の失効を見て処理を止める契約を変える。外部置換後のロック生成、途中で元に戻る変更、問題ローカルなエラーと全体エラーを確認してから検討する。準備段階をまたぐキャッシュや、実行パス全体への展開は不要。 [既存の共有可能な経路](../../src/stress.rs#L1417) [Contest 単位の capture](../../src/workspace.rs#L2162) [実行側の使用例](../../src/commands/test.rs#L343)

もう一つの候補は UI の確定で表示データを捨てる二重処理を縮小すること。UI が使う正常・欠落・修復・拒否の分類に限定し、準備側で所有と現在の表示データを確認する。現在は未所有の Stress staging なども確定時の拒否に関わるので、エラー表示の時点と再試行の扱いを検証する。通常 Contest（数問）は改善幅が小さく、大規模では Stress 部分だけで既存計測の合成 150 問で約 270 ms、実 151 問で約 352 ms。すべてがマニフェスト再読に帰せるわけではない。問題数と保存ケース有無で読み込み回数・実時間を分けて測る。難易度は、スナップショット共有は中、事後照合や UI 境界まで動かす場合は中〜高。今回のリリース保留原因とは独立しており、実装は次の作業に分ける。 [P4C の I/O 内訳](windows-cross-contest-performance-p4c.md#83-内訳計測版合成-150-問の初回-openウォーム中央値3-回)

## 7. 最終性能評価

P0・P1 は全サンプルの先読みに由来する I/O を登録から外し、通常のウォーム Open を 1,147 → 582 ms に短縮した記録。P2 の同条件の比較は 558 → 364 ms、ソースの指紋取得 2,352 → 1,176 回。P3 の再 Open は 381.7 → 34.4 ms。P4A は初回表示を早める一方、同じ規模の全 Contest の準備が 592.6 → 642.2 ms の比較もあり、背景に移した処理は引き続き必要。P4B は検証中の他の保存の**予約**と UI を速くした。初回アクセスの 150 問では切り替え 526 → 35 ms、Home 復帰 616 → 19 ms の比較がある。先行の検査完了を待つ**正式受付**は同じようには短縮しない。各 P の計測は条件と回数が異なるので連続した一系列のベンチマークとして扱わない。 [P0・P1](windows-cross-contest-performance-p0-p1.md) [P2](windows-cross-contest-performance-p2.md) [P3](windows-cross-contest-performance-p3.md) [P4A](windows-cross-contest-performance-p4a.md) [P4B](windows-cross-contest-performance-p4b.md)

### 既存の P4C・P4B 計測から採用した指標

| 指標 | 記録上の条件と結果 |
| --- | --- |
| 通常初回 Open／手動切り替え／Home 再 Open | 実 Workspace の複製、ウォームのリリース版 5 回。P4C 73.4／33.3／33.9 ms。目安の 100／50／50 ms を満たした条件 |
| 大規模 Contest | 実 `tessoku-book` 151 問の初回 Open は P4B 645.9 → P4C 529.8 ms、再 Open 552.0 → 445.7 ms。`typical90` への手動切り替えは 397.6 → 307.5 ms。合成 150 問のウォーム Open は 581.4 → 439.8 ms、新規複製は 728.3 → 560.9 ms |
| 大規模 Contest への自動切り替え | 150 問ウォーム計測版、保存から表示まで 580.1 → 546.9 ms、受付まで 233.1 → 240.8 ms。実 151 問は表示 544.8 → 481.4 ms、受付 211.0 → 220.5 ms。初めて読む合成環境は P4C で表示約 1,040 ms、受付約 754 ms |
| 大規模の検証中の監視応答 | P4B の非同期保存検査では、ウォーム 150 問の検査約 70 ms の間に 5 ms 以上の監視ターンの記録なし。P4C の手動表示準備中の最大ターンは約 65 → 5.3 ms、別 Contest の保存受付 170.8 → 173.3 ms。別シナリオであり、同期フォールバックや飽和時の上限は示さない |
| Home の CPU・メモリと繰り返し | P4C の 10 秒窓の Home CPU 0.6〜6.0%（1 論理 CPU 基準）、Private Bytes 12.4 MiB、ハンドル約 470、スレッド 4。初回の保存検証がない `cycles` の計測。P3 の 30 周ではハンドル・スレッドは一定、Private Bytes が +1.1 MiB。停止失敗の反復とキュー飽和の検証にはならない |
| Workspace 離脱・終了 | P4C の Home からの `q` は 35.3 ms。P3 の ConPTY では終了直後の Workspace ルート・配置先祖先の Rename が成功。現 UI の別ルートへの遷移は独立して計っていない |

[P4C の性能表](windows-cross-contest-performance-p4c.md#8-性能) [P4B の検証中の応答](windows-cross-contest-performance-p4b.md) [P3 の資源・終了の記録](windows-cross-contest-performance-p3.md)

### 最終版で補足した計測

Windows PowerShell で合成 176 Contest、各 8 問・各 1 サンプル・各 1 Python ソース（計 1,408 問）を作成。`init` を最終のリリース版、`runtime` を同じソースの計測版で各 3 プロセス。APPDATA・LOCALAPPDATA は試行ごとの作業領域に隔離した。実 Workspace の原本、Global Config、Cookie、Registry を使用した測定はしていない。個別結果は `target/integrated-review/results.jsonl`。

| シナリオ | 結果 |
| --- | --- |
| `init` の初回描画 | 中央値 147.4 ms、140.5〜154.0 ms。3 回とも描画時に初期化中の表示あり |
| `init` の全 Contest 準備表示 | 中央値 811.5 ms、781.2〜2,945.2 ms。初回試行に長い値が出た原因は未分離。登録の部分失敗時に画面の値だけで準備完了を断定できない |
| `init` の Home から終了 | 中央値 39.5 ms、26.9〜39.7 ms |
| 初めて保存した非表示 Contest（9 件） | 保存から受付 184.6 ms、`RunStarted` 185.0 ms |
| 同じ非表示 Contest の再保存（3 件） | 166.9 ms、167.3 ms |
| 初回 Open で表示した Contest への保存（6 件） | 168.9 ms、169.3 ms |

いずれも中央値。今回の合成 Open は 100 ms を超えた。既存の実 Workspace 複製の測定値と条件が異なるため、通常利用の全ケースで目標達成とも、P4C の退行とも判定できない。保存指標は 150 ms の固定窓を含み、各保存の受付から `RunStarted` の差の中央値は 0.33〜0.40 ms。通常の資源の反復、大規模 Contest の鮮度比較、実 Workspace 複製での比較は既存の測定を採用。長時間 I/O、異常再起動、Mac/Linux の性能、および M1 の対策後に残る速度は未計測。

## 8. Windows 全回帰と未検証事項

Windows x86_64 MSVC、rustc 1.97.1、通常権限の PowerShell。全テスト時の APPDATA・LOCALAPPDATA は作業領域に指定。テストのログは `target/integrated-review/windows-test-native.log`。

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。incremental キャッシュの hard link 失敗とコピーへのフォールバックの警告 1 件 |
| `cargo clippy --locked --all-targets --all-features` | 成功。bin・bin test とも各 13 件、共有 10 件。`3f53512` のアーカイブ上の Clippy と警告箇所・種類を比較し、新規のコード警告なし。比較元でキャッシュの hard link 警告も出た |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,314 件成功、15 件 ignored、失敗 0。統合 13 ターゲット、92 件成功、失敗 0。単体テスト内の子プロセスは本体件数に加算しない |
| `cargo build --locked --release` | 成功。既存の `FolderSelection::OpenExplorer` の未使用フィールドの警告 1 件。該当ソースに対象差分なし |
| `git diff --check` | 成功。比較範囲 `3f53512..b1ed8cd` と文書の作業差分を確認 |

### macOS 実機で確認する事項

- `cargo check --locked --all-features --all-targets` と全テストを実機で実施。Windows からの `aarch64-apple-darwin` 向け `cargo check --locked --all-features --all-targets --target aarch64-apple-darwin --offline` は `aws-lc-sys` の C コンパイルで止まり、`-arch` と `-mmacosx-version-min` に対応するツールチェーンがないため Rust の全体型検査まで進めなかった。
- APFS で、既に索引済み・基準待ちの Contest を他の初期化中に開き、表示直後の保存がその epoch の通常通知として届くことを確認する。FSEvents 登録の部分拒否、復旧、イベント ID cutoff、同一ボリュームのアンカーと論理登録、別ボリュームを含む動的登録を区別し、連続再試行と CPU を計測する。
- Atomic Save、chmod のみ、同じ内容で mtime が変わる保存、後着イベントの重複、Home 再開中の入力と通知、欠落通知の回収を検査。APFS の大小文字条件を分け、`tests` の置換、inode 再利用を模擬した同一性衝突、リンク、Recovery、Refresh・Migrate を組み合わせる。
- Home のアイドルと Workspace 終了は 45〜60 秒以上の観測窓も取り、FSEvents の runloop、各ワーカー、fd の増減を測る。Windows の解放期限とは別に、ストリームの更新中と Drop の join を確認する。 [OS 別検証](cross-contest-watch-validation.md#計測と-os-固有の確認)

### Linux で未検証の事項

Linux のターゲットはインストールされておらず、この環境での WSL の確認もアクセス拒否だった。コンパイルと実行は未検証。inotify の登録→基準指紋、部分登録、`max_user_watches`・`max_queued_events` に達した場合の動作、H2 の同一パス置換、FIFO 等の非通常ファイルと symlink の拒否、Home をまたぐ fd・スレッド数を確認する。

## 9. リリース判定と次の作業

1. **リリース前に H1〜H4 を修正する。** 異常終了直後の未検証 B、未索引で受信済みの旧通知、判定と期限済み・未期限のトポロジー通知、再 Open の途中で受信済みの Home 保存を、本番のターンを通る決定的な回帰にする。
2. **サンプルの初回合格の条件を確定する。** M1 の安全な条件が固まるまでは、同期の接続検証に戻す選択肢がある。保存側の H3 は別に修正する。M2・M3 は待ち列と未確認停止に明示的な上限を設け、M4・M5 は macOS の表示時点・部分失敗とターンの予算を検証する。修正後に Windows の全回帰、macOS 実機の回帰、Linux の型検査・通知回帰を実施し、影響する計測だけを再取得する。
3. **P4D は後続の独立実装に値する。P5・P6 は現時点のリリース条件にしない。** P5 は定常 Home と表示中を分け、複数の15秒周期で CPU・ディスク・保存回収時間を採った上で優先度を決める。属性で読み込みを省く場合は、同じサイズ・時刻を復元した書き込みの検出契約が変わる。P6 の並列化・永続キャッシュは、順序、無効化、取消と容量の課題を先に直し、全準備時間が実機でなお問題になる場合に検討する。 [段階計画](windows-cross-contest-performance-study.md#11-段階的な実装計画案)

## 10. R1 の対応状況

| 指摘 | 状況 |
| --- | --- |
| H1 | 修正済み。旧検証ワーカーの送信済み判定を回収し、未確定トークンを処理してから交換する |
| H2 | 修正済み。保留にディレクトリ実体を保持し、別実体への昇格を拒否する。配送元を区別できない Windows・Linux の後着コールバックは非保証 |
| H3 | 修正済み。通知受信時の無効化と正式受付を同じロックで順序付ける。現行の束縛と `tests` 実体も照合する |
| H4 | 修正済み。接続を検証した後に inbox を切り出し、境界までの通常通知と保留を Home 中に吸収する |
| M1・L1 | 修正済み。初回接続で同期検証し、接続用 Evidence と画面の保持を削除した |
| M2・M3・M5 | R2 の対象 |
| M4 | R3 の対象 |
| L2 | R1 の変更範囲の構造・動作契約・OS 別検証手順を更新済み。R2・R3 の契約は各修正で更新する |

R1 の原因、回帰、性能比較、未検証事項は修正記録を参照。上の指摘と計測は P4C 完了時点の記録。 [R1 修正記録](windows-cross-contest-performance-review-r1.md)

## 11. R2 の対応状況

| 指摘 | 状況 |
| --- | --- |
| M2 | 対応済み。正式受付前の予約、検証依頼・判定と、実行ワーカーの自動保存コマンドを有界化。あふれた保存は最終状態の照合に回す |
| M3 | 対応済み。検証、解放補助スレッド、notify の終了未確認状態をプロセス内で追跡し、重複した再構築を防ぐ |
| M5 | Windows・Linux 共通の優先索引、受付排出、古い基準指紋待ちを修正。macOS 固有の全基準指紋処理は R3 |
| L2 | R2 に関係する容量・時間予算・停止と回復の記述を更新 |
| M4 | R3 の対象 |

上の指摘と元の再現記録は P4C 完了時点の記録。 [R2 修正記録](windows-cross-contest-performance-review-r2.md)

## 12. R3 の対応状況

| 指摘 | 対応 |
| --- | --- |
| M4 | macOS の Open と Home 再開で、選択した Contest の基準指紋と当該 epoch の論理登録を確認する。部分失敗は警告を出し、無待機の全体照合を避けて個別に再試行する |
| M5 | macOS の配置照合から、残り全ソースの同期的な基準指紋読み込みを除いた。開く Contest の同期読み込み・サンプル検証、配置照合、OS 登録は残る |
| L2 | 準備完了・警告・再試行・停止の仕様と OS 別検証手順を更新した |
| macOS CI | Clippy のテストビルドに失敗する P3 以降の条件コンパイル不整合を修正した。R2 の失敗ログではテストステップはスキップされていた |

実機での再現、回帰、計測、未検証項目は [R3 の検証記録](cross-contest-performance-review-r3.md) を参照。リリース保留を継続する。
