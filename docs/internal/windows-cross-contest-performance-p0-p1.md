# Windows Cross-Contest Watch 性能改善 P0・P1

開発者向けの実装・検証記録です。2026-12-01、Windows 11 Home（build 26200）x86_64、Ryzen 7 9800X3D、ローカル NTFS（D:）、Microsoft Defender のリアルタイム保護が有効（設定は変更していない）、管理者でない Medium のトークン、rustc 1.97.1、Python 3.14.4。

- 比較元: `72c9a4c`（HEAD。製品コードは [性能調査](windows-cross-contest-performance-study.md) の対象 `cfbe638` と同じで、差分は文書だけ）
- 比較先: 比較元に P1 を加えた作業ツリー（未コミット）
- 根拠の区別: **実測**は今回の実行結果、**コード**はソースの記述、**推測**は未確認の解釈
- 計測ログと Workspace の複製は `target/perf-p0p1/` にあります（Git 管理外）

## 1. 結論

- **P0**: 既存のハーネスを [tools/cross-contest-perf](../../tools/cross-contest-perf/README.md) に整理し、APPDATA・LOCALAPPDATA の隔離、新規とウォームの区別、計測版の生成を手順化した。修正前の値は性能調査を再現した（ウォーム Open 1,147 ms、新規 14.4〜14.7 秒、通常ファイルのオープン 20,731 回）
- **P1**: Workspace 監視の登録からサンプルファイルの検査を外し、その Contest を表示に接続するときと、保存を実行として受け付ける前に、同じ検査を Contest 単位で行うようにした。1 問でも異常な Contest を実行しない範囲（Contest 単位）、拒否条件、所有・実体・Recovery・世代の確認は従来どおり
- **効果（実測、リリース版）**: Cross-Contest ON の Contest Open はウォームで 1,147 → 582 ms、新規で 14.4〜14.7 秒 → 2.6〜3.0 秒。Home からの再 Open は 1,118 → 613 ms。通常ファイルのオープンは 20,731 → 5,871 回
- **初回実行のコスト**: 非表示 Contest への最初の保存で 1 Contest 分の検査が加わる。ウォームで 2.6〜3.6 ms、新規で 32〜37 ms。保存から実行受付までは 150 ms のデバウンスが大半で、ウォームでは差が計測のばらつきに埋もれた。新規では最初の保存の受付が約 22 ms 遅くなった
- **回帰**: fmt・check・clippy・全テスト・リリースビルド・`git diff --check` がすべて成功。新しい警告はない（7 章）
- **P2 へ進めるか**: 進めてよい。残る待ちの大半は基準指紋と Ready 前の照合で全ソースを 2 回読む処理（ウォームで約 400 ms、新規で約 2 秒）と、UI が全初期化を待つ構造で、P2・P4 の対象そのもの

## 2. P0: 計測基盤

### 2.1 既存の計測基盤の確認と整理

性能調査のハーネスは `target/phase8b/`（ConPTY）、`target/phase8b1/`（計測版の生成）、`target/perf-study/`（実 Workspace の複製）に分かれ、すべて Git 管理外でした。`cargo clean` で消え、P2〜P4 で同じ条件を再現できなくなるため、次のように整理して [tools/cross-contest-perf](../../tools/cross-contest-perf/README.md) に置きました（Python 標準ライブラリだけ。製品のビルドには含まれない）。

| ファイル | 元 | 変更 |
| --- | --- | --- |
| `console.py` | `phase8b/console_probe.py` の ConPTY・画面モデル・プロセス計数、`phase8b1/benchmark.py` のスレッド数 | 抜き出しのみ |
| `probe.rs` | `phase8b/probe.rs` | 試作用の切り替えを除き、イベントに実時刻を付ける（Phase 8B-1 で機械的に行っていた置換を反映） |
| `instrument.py` | `phase8b1/instrument.py` | 入出力を引数で指定。P1 以降にだけある関数を任意項目にした。サンプルの UTF-8 検証（`sample_utf8_validate`）、遅延したサンプル検査（`deferred_sample_check`）、Sample Test 開始（`run-started`）、サンプル読込完了（`samples-loaded`）を追加 |
| `bench.py` | `perf-study/real_bench.py`、`runtime_real.py`、`phase8b/matrix.py` | 1 つのスクリプトに統合。`copy`・`open`・`runtime`・`summary` |

ハーネスの使い方は [README](../../tools/cross-contest-perf/README.md) に記載しました。生成した Workspace・計測ログ・計測版のソースは `target/perf-p0p1/` に置き、Git 管理しません。

### 2.2 計測条件

| 項目 | 内容 |
| --- | --- |
| Workspace | 利用者の Workspace を `bench.py copy` で読み取りだけで複製（`.git` を除く）。176 Contest、1,464 問、Contest 直下のソース 1,261 本、`tests` のファイル 7,664 本。複製後に原本に新しい書き込みがないことを `find -newer` で確認した。この複製を元にさらに複製して計測に使い、原本は開かない |
| 隔離 | 試行ごとに `APPDATA`（Global Config・Cookie）と `LOCALAPPDATA`（Registry）を `target/perf-p0p1/env/` の新しいディレクトリに向ける。Config は `watch.cross_contest` と `runner.python` だけ。Registry は空で、利用者の Cookie・設定・Registry は読まない |
| ビルド | すべてリリース版。比較元 `p1_before.exe`（`git archive` の複製を名前だけ変えてビルド）、比較先 `atc.exe`。処理別の時間と回数は、両方の木に同じ `instrument.py` を適用した `p1_before_probe.exe`・`p1_after_probe.exe` |
| ウォーム | 一度開いた複製を繰り返し開く。各ビルドで 1 回ずつ開いてから計測した |
| 初回アクセス（新規） | 試行ごとに新しい複製を作り、その直後に開く。新しく作られたファイルを初めて開く状態（性能調査の 4.3） |
| 計測点 | Contest モーダルの Enter から対象画面の描画まで（Open、手動切り替え、再 Open）、`:Back to Workspace Home` から Home の描画まで。保存は計測版のイベントの実時刻と保存開始の差 |
| Contest | 表示 `abc083`、切り替え先 `abc084`、非表示の保存先 `abc466`・`abc467`・`abc468`。保存はこれらの複製の `A.py` を `print(input())` に置き換え、利用者のコードは実行しない |
| 回数 | ウォームのリリース版は ON・OFF 各 5 回、計測版は ON 各 3 回。新規は ON 各 3 回、OFF 各 1 回、計測版 ON 各 1 回。実行時の計測は ON 各 3 回、OFF 各 1 回、新規の複製で ON 各 2 回 |

### 2.3 再現手順

```sh
git archive <比較元> | tar -x -C target/perf-p0p1/src-before
python -I tools/cross-contest-perf/instrument.py --source target/perf-p0p1/src-before --out target/perf-p0p1/before-probe --name p1_before_probe
python -I tools/cross-contest-perf/instrument.py --source . --out target/perf-p0p1/after-probe --name p1_after_probe
cargo build --locked --release --manifest-path target/perf-p0p1/before-probe/Cargo.toml --target-dir target
cargo build --locked --release --manifest-path target/perf-p0p1/after-probe/Cargo.toml --target-dir target
cargo build --locked --release
python -I tools/cross-contest-perf/bench.py copy --source <Workspace> --dest target/perf-p0p1/ws/template
python -I tools/cross-contest-perf/bench.py copy --source target/perf-p0p1/ws/template --dest target/perf-p0p1/ws/warm
python -I tools/cross-contest-perf/bench.py open --binary target/release/atc.exe --root target/perf-p0p1/ws/warm --runs 5 --label after-release --out target/perf-p0p1/results.jsonl
python -I tools/cross-contest-perf/bench.py runtime --binary target/release/p1_after_probe.exe --root target/perf-p0p1/ws/warm --runs 3 --modes on --label after-runtime --out target/perf-p0p1/results.jsonl
python -I tools/cross-contest-perf/bench.py summary target/perf-p0p1/results.jsonl
```

比較元のリリース版は、`git archive` の複製の `Cargo.toml` で `[[bin]]` の名前を変えてビルドしました。新規状態は `bench.py copy` で試行ごとに新しい複製を作ってから `--cache fresh` で計測します。今回の計測順序は `target/perf-p0p1/run_all.sh` にあります。

## 3. 修正前の基準値（P0）

リリース版 `p1_before.exe` と計測版 `p1_before_probe.exe`（どちらも比較元）の値です。ウォームのリリース版 ON は、最初の 5 回（複製と Defender の検査の直後で 1,243〜1,751 ms とばらついた）ではなく、比較先と交互に計測し直した 5 回の値を使います。性能調査の値（ウォーム 1,069.5 ms、新規 14,072〜15,009 ms）とほぼ同じ傾向を再現しました（実測）。

### 3.1 画面遷移（中央値、括弧内は範囲）

| 指標 | OFF | ON |
| --- | ---: | ---: |
| Workspace Home 表示（プロセス起動から） | 47 ms | 42 ms |
| Contest Open、ウォーム | 34.9 ms | **1,147 ms**（1,135〜1,247） |
| Contest Open、新規 | 45.0 ms（1 回） | **14,681 ms**（14,395〜14,739） |
| 全 Contest の監視準備完了 | — | Open と同じ（UI が全初期化を待つ） |
| 手動切り替え | 64.5 ms | 31.9 ms |
| Home への復帰 | 26.7 ms | 70.9 ms |
| Home からの再 Open | 34.0 ms | **1,118 ms**（1,109〜1,146） |

### 3.2 初期化の内訳（計測版、172 Contest を登録、中央値）

| 処理 | 回数 | ウォーム (ms) | 新規 (ms) |
| --- | ---: | ---: | ---: |
| 確定 → 操作可能 | 1 | 1,130 | 14,320 |
| ↳ 監視の初期化（UI が待つ） | 1 | 1,096 | 14,287 |
| 　↳ Contest の登録（`add_contest`） | 172 | 846 | 14,036 |
| 　　↳ 診断（所有・Recovery・マニフェスト・サンプル） | 172 | 593 | 12,065 |
| 　　　↳ サンプルの UTF-8 検証 | 7,454 | 422 | 11,474 |
| 　　↳ 基準指紋 | 2,856 | 202 | 1,899 |
| 　　↳ `RunContext` の構築 | 172 | 39 | 54 |
| 　↳ Ready 前の指紋照合 | 1 | 213 | 209 |
| 通常ファイルの no-follow オープン | 20,731 | 274 | 13,187 |
| 属性の取得 | 48,079 | 223 | 273 |
| ディレクトリ列挙の開始 | 4,197 | 135 | 188 |

ウォームの計測版（1,130 ms）はリリース版（1,147 ms）とほぼ同じ値でした。新規の内訳は 1 回の計測です。

### 3.3 実行時と資源（計測版、ウォーム）

| 指標 | OFF | ON |
| --- | ---: | ---: |
| 保存 → 実行受付（中央値） | 181 ms | 159〜173 ms |
| 保存 → Sample Test 開始（`RunStarted`） | 182 ms | 162〜173 ms |
| 保存 → サンプル読込完了 | 184 ms | 164〜175 ms |
| Open の CPU 時間 | 31 ms | 1,297 ms |
| アイドル CPU（30 秒、1 論理 CPU を 100%） | 0.2% | 1.7% |
| Private Bytes・Working Set（アイドル） | 2.4 / 11.8 MiB | 11.7 / 21.4 MiB |
| ハンドル数（表示中 → Home 復帰後） | 121 → 119 | 471 → 118 |
| スレッド数（表示直後 → Home 復帰後） | 8 → 2 | 8 → 1 |

保存から受付・開始までは 150 ms の固定デバウンスが大半です。受付から Sample Test の開始までは 1 ms 未満、サンプルの読込完了まではさらに約 2 ms でした（実測）。ON の保存の値は、非表示 Contest への最初の保存（3 Contest）、同じ Contest への 2 回目、表示中の Contest への保存の 3 種類それぞれの中央値の範囲です。OFF は 1 回の計測です。

## 4. P1 の設計

### 4.1 現行の契約の確認（コード）

| 経路 | サンプル異常の扱い | 範囲 |
| --- | --- | --- |
| Workspace 監視の登録（`diagnose_watch_contest` → `inspect_opened` → `inspect_samples`） | 全問題のサンプルのファイル名・連番・対・件数・通常ファイル・UTF-8 を検査し、1 問でも異常なら `Ok(None)` で **Contest ごと登録しない**。警告は出さない。15 秒ごとの定期照合で毎回診断し直す | Contest 単位 |
| 表示の準備（`inspect_contest_target` → `inspect_tests_health`、`load_watch_data` → `load_verified_samples`） | 全問題のサンプルを読み、異常なら Open せず修復を求める | Contest 単位 |
| 実行（`test_problem_with_cancel` → `load_test_samples`） | 対象問題のサンプルを 2 回読んで比較し、件数・UTF-8 を検証する。異常ならその実行をエラーにする | 問題単位 |

監視が Contest 単位で拒否し、実行時の検査が問題単位で行われる二重の構造です。登録時の検査は時点の判定で、その後 `tests/<問題>/` 内のファイルが変わっても通知されず（Contest 直下だけを非再帰で監視）、登録を見直しません。実行の安全性は実行時の問題単位の検査が担っています。

**今回維持した契約は Contest 単位**です。1 問でもサンプルが異常な Contest は、どの問題の保存でも実行しません。問題単位に緩めると、従来実行しなかった Contest の健全な問題が実行されるようになるため、採りませんでした。

### 4.2 責務の分離

| 時点 | 処理 | 担当 |
| --- | --- | --- |
| 監視の登録 | 経路と所有（探索時のディレクトリ実体、no-follow）、Recovery 状態、マニフェスト（上限付き、所有 Contest ID）、`tests` 項目の実体（リンク・reparse point を拒否、内容は読まない）、問題とソース候補、`RunContext` の構築と照合、基準指紋 | `diagnose_watch_contest`（`inspect_opened` を `verify_samples = false` で呼ぶ。結果は `SampleVerification::Deferred`） |
| 表示への接続 | 登録の再検証に加えて、Contest 単位のサンプル検査 | `WatchIndex::open` → `WatchedContest::admit_samples` |
| 保存の受付（実行要求を送る前） | 所有の再検証（従来）に加えて、Contest 単位のサンプル検査 | `WatchIndex::source_event` → `admit_samples` |
| 実行 | 対象問題のサンプルの読込と検証（従来どおり） | `load_test_samples` |

Contest 単位のサンプル検査（`verify_watch_samples`）は、登録したディレクトリを no-follow で開き直し、**登録時のディレクトリ実体と一致すること**を確認してから、その世代のマニフェストの問題一覧で `inspect_samples` を実行します。従来の登録時の検査と同じ関数を使うので、判定と拒否条件（欠損、件数、連番、UTF-8、通常ファイル以外、リンク・reparse point）は同じです。

検査の結果:

- **合格** — 世代（`WatchedContest`）に保持し、以後の保存では読み直さない
- **不合格（修復が必要）・検査不能** — 実行要求を送らない。表示への接続はエラーにする。保存はその書き込みを基準指紋として消費し（従来の「登録しない Contest への書き込みは実行しない」と同じ結果）、状態行に `Workspace watch (n): <Contest>: contest data requires repair (problem A has invalid samples); saves are not run` のような警告を出す。不合格は保持せず、次の保存で再検査する。修復後の次の保存から実行し、警告を消す。検査不能のときは次の通知で配置を再照合する

### 4.3 診断結果の再利用と無効化

合格を保持するのは監視の世代の中だけです。保持の有効性と実行時の安全性は分けて扱います。

| 変化 | 扱い | 根拠 |
| --- | --- | --- |
| Refresh | 一時停止で旧世代を失効させ、再開時の新しい世代は未検査から始まる | コード・テスト |
| Migrate、`contest.toml` の変更 | マニフェストの照合で旧世代を失効させる。新しい世代は未検査 | コード・テスト |
| Contest ディレクトリの移動・置換 | 経路と実体の照合で旧世代を失効させる。検査自体も登録時の実体を要求する | コード |
| `tests` の置換・削除 | Contest 直下の通知で配置を再照合し、**全 Contest の合格を破棄**する（Rescan も同じ） | コード・テスト |
| `tests/<問題>/` 内のサンプルだけの変更・削除・不正 UTF-8 化・リンクへの置換 | 通知されないので合格は残る（従来の登録と同じ）。15 秒ごとの定期照合もサンプルを読まない。他の問題の保存は実行を続け、破損した問題の実行だけが問題単位の検査でエラーになる。合格として扱わない（4.4） | コード・テスト |
| サンプルディレクトリ（`tests/<問題>`）の置換 | 同上 | コード |

マニフェストが変わっていないことだけを理由に、サンプルの安全性を判断していません。保持した合格は「この世代で Contest 単位の拒否条件に当たらなかった」ことだけを表し、実行のたびの問題単位の読込・検証を省きません。実行経路には既に問題単位の再検査があるので、保存のたびに Contest 全体を読み直す処理は加えていません。

### 4.4 確認: 合格後に一部の問題のサンプルだけが破損した場合

A・B の 2 問を持つ健全な Contest で、表示への接続により全サンプルの検査を合格させ、B のサンプル（`tests/B/sample-1.in`）だけを外部から不正 UTF-8 に書き換えます。マニフェストと `tests` の項目は変えません。その後 A を保存し、定期照合（配置・マニフェストの照合と指紋の回収）を挟んでもう一度 A を保存し、最後に B を保存します。同じテスト `a_problem_still_runs_after_another_problems_sample_breaks_externally` を、比較元（`72c9a4c` の `git archive`）と比較先の両方に入れて実行しました（実測）。

| 確認事項 | 比較元（P1 以前） | 比較先（P1） |
| --- | --- | --- |
| A は実行されるか | 実行され、AC | 実行され、AC |
| 定期照合の後 | 変わらない。A は再び実行され、AC | 変わらない。A は再び実行され、AC |
| B を保存したとき | 受け付け、Sample Test が UTF-8 のエラーで失敗 | 同じ |

比較元では、登録時の診断（Contest 単位）の後、登録済みの世代に対して定期照合は経路とマニフェストだけを照合し、サンプルを読みません（`RunContext::reconcile_watch_route`）。P1 の比較先も、保持した合格を定期照合で破棄しません。**この制約は P1 以前からあり、P1 による退行ではありません。**

保証範囲は次のとおりです。

| 検査 | 時点 | 保証すること | 保証しないこと |
| --- | --- | --- | --- |
| Contest 単位（`verify_watch_samples`、P1 以前は登録時の診断） | 合格を保持していない世代の最初の使用時（P1 以前は登録時と未登録の Contest の定期照合） | 検査の時点で 1 問でも異常なら、その Contest のどの問題も実行しない | 合格後に `tests/<問題>/` 内のファイルだけが変わった場合の Contest 全体の停止 |
| 問題単位（`load_test_samples`） | 各 Sample Test の開始時 | 対象問題のサンプルを 2 回読み、件数・連番・対・UTF-8 を検証して一致を確認する。異常ならその実行を失敗にし、合格を表示しない | 他の問題の健全性 |

保存のたびに全問題のサンプルを再検査すると P1 の効果を打ち消すので、行いません。INVARIANTS と [Testing](../testing.md#cross-contest-watch) の記述を、この保証範囲に合わせて修正しました（以前の記述は「サンプルに問題がある Contest では実行しない」を検査の時点に限定していなかった）。

### 4.5 変更したファイル

- [workspace/diagnosis.rs](../../src/workspace/diagnosis.rs): `inspect_opened` に `verify_samples` を追加。`verify_watch_samples` を追加。`inspect_samples` は問題一覧を受け取る。`RepairReason::description` を追加し、[commands/batch.rs](../../src/commands/batch.rs) の同じ文言の関数から呼ぶ
- [commands/attempt_executor.rs](../../src/commands/attempt_executor.rs): `RunContext::verify_watch_samples`（世代の問題一覧と登録時の実体を使う）
- [commands/workspace_watch.rs](../../src/commands/workspace_watch.rs): `WatchedContest::samples_verified` と `admit_samples`、表示への接続と保存受付での検査、トポロジー通知での破棄、不合格の警告（定期照合の診断と合わせて公開）

ユーザーに見える変化は 2 点です。非表示の Contest のサンプル異常を起動時ではなく最初の保存時に検出すること、従来は警告なしで監視しなかった Contest で、保存時に状態行へ警告を出すことです。[Testing](../testing.md#cross-contest-watch) に追記しました。ARCHITECTURE と INVARIANTS も更新しました。

## 5. 修正前後の性能比較

### 5.1 画面遷移（リリース版、ON、中央値）

| 指標 | 修正前 | 修正後 | 差 |
| --- | ---: | ---: | ---: |
| Contest Open、ウォーム（交互に 5 回） | 1,147 ms（1,135〜1,247） | **582 ms**（565〜624） | −565 ms |
| Contest Open、新規（3 回） | 14,681 ms（14,395〜14,739） | **2,675 ms**（2,600〜2,998） | −12.0 秒 |
| Home からの再 Open（交互に 5 回） | 1,118 ms | **613 ms** | −505 ms |
| 手動切り替え | 31.9 ms | 33.7 ms | +1.8 ms |
| Home への復帰 | 70.9 ms | 75.1 ms | ばらつきの範囲 |
| OFF の Contest Open（ウォーム 5 回） | 34.9 ms | 34.6 ms | 変化なし |

手動切り替えは、接続時に切り替え先の Contest 単位のサンプル検査を行うので約 2 ms 増えました（計測版の `attach_ui_wait` 1.2 → 2.4 ms）。全 Contest の監視準備完了は、P1 では Open と同じ時点のままです（UI が全初期化を待つ構造は P4 の対象）。

### 5.2 内訳とファイルのオープン回数（計測版、中央値）

| 処理 | 修正前 ウォーム | 修正後 ウォーム | 修正前 新規 | 修正後 新規 |
| --- | ---: | ---: | ---: | ---: |
| 確定 → 操作可能 | 1,130 ms | 587 ms | 14,320 ms | 2,633 ms |
| 監視の初期化 | 1,096 ms | 553 ms | 14,287 ms | 2,594 ms |
| 診断（172 回） | 593 ms | 57 ms | 12,065 ms | 466 ms |
| サンプルの UTF-8 検証 | 7,454 回・422 ms | 24 回・1.3 ms | 7,454 回・11,474 ms | 24 回・1.7 ms |
| 遅延したサンプル検査（表示する Contest） | — | 1 回・1.7 ms | — | 1 回・2.1 ms |
| 基準指紋（2,856 回） | 202 ms | 206 ms | 1,899 ms | 1,776 ms |
| Ready 前の指紋照合 | 213 ms | 201 ms | 209 ms | 241 ms |
| **通常ファイルの no-follow オープン** | **20,731 回**・274 ms | **5,871 回**・76 ms | 20,731 回・13,187 ms | 5,871 回・1,953 ms |
| 属性の取得 | 48,079 回 | 22,951 回 | 同左 | 同左 |
| ディレクトリ列挙の開始 | 4,197 回 | 2,780 回 | 同左 | 同左 |

性能調査の試作でサンプル検証だけを省いた版は、ウォーム 548.5 ms、新規 1,872〜1,894 ms、オープン 5,823 回でした（`target/perf-study/trace` の記録。調査の 1 章などにある 3,471 回は Ready 前の照合も省いた版の値）。本番実装はオープンが 48 回多く（表示する Contest の検査）、ウォームはほぼ同じ、新規は 0.7〜1.1 秒遅い値でした。新規の差は、複製ごとの Defender の検査時間のばらつきと基準指紋の初回オープン（1.8 秒前後）が支配的で、P1 で加えた処理（約 2 ms）では説明できません（推測）。

### 5.3 資源

| 指標 | 修正前 | 修正後 |
| --- | ---: | ---: |
| Open の CPU 時間（ウォーム） | 1,297 ms | 578〜609 ms |
| Open の CPU 時間（新規） | 1,914 ms | 867 ms |
| アイドル CPU（ON、30 秒） | 1.6〜1.7% | 1.6〜1.9% |
| Private Bytes（アイドル） | 11.7 MiB | 11.7〜12.2 MiB |
| ハンドル数（表示中 → Home 復帰後） | 471 → 118 | 471 → 118 |
| スレッド数 | 8 → 1 | 8 → 1 |

アイドル CPU とメモリは変わりません。定期照合は従来から登録済みの世代のサンプルを読まないためです（コード）。従来は不健全な Contest を 15 秒ごとに診断し直していましたが、今回の Workspace には該当する Contest がなかったので、その差は計測に現れていません。

## 6. 初回実行時の追加コスト

計測版、ON。保存の値は中央値です。

| 条件 | Contest 単位のサンプル検査 | 保存 → 実行受付 |
| --- | ---: | ---: |
| 修正前、非表示 Contest への最初の保存（ウォーム、9 回） | なし（起動時に実施済み） | 159.1 ms |
| 修正後、同上 | 2.6〜3.6 ms | 160.6 ms（再計測 3 回で 181.3 ms） |
| 修正前、同じ Contest への 2 回目（3 回） | なし | 163.3 ms |
| 修正後、同上（合格を保持） | なし | 177.2 ms（163〜187） |
| 修正前、非表示 Contest への最初の保存（新規の複製、6 回） | なし | 177.3 ms |
| 修正後、同上 | **31.9〜36.8 ms** | **199.8 ms** |
| 修正後、表示する Contest（接続時） | 1.7〜2.1 ms | — |

- 遅延した検査は監視スレッドで行い、UI は待ちません。実行要求を送る前に行うので、保存から受付・Sample Test 開始までがその分遅れます。受付から Sample Test 開始までは修正前後とも 1 ms 未満でした
- ウォームでは検査は数 ms で、同じ条件での保存の受付時間のばらつき（160〜181 ms）より小さく、差を判別できませんでした
- ファイルを初めて開く状態では、その Contest のサンプル（30〜50 本）の初回オープンの分、約 22 ms 遅れました。性能調査の初回オープン 1 回 0.6 ms と合います（推測）。保存時の応答を著しく悪化させるものではありません
- 合格は世代に保持するので、2 回目以降の保存では検査しません（検査のイベントは記録されなかった）。同じ Contest の 2 回目の受付の中央値が修正後に高いのは、3 回だけの計測のばらつきと考えます（推測）
- 検査の時間は、各ラベルの最後の 1 回分のイベント記録から求めました。ハーネスの 2 つの不具合（待ち時間 0 の検索が 1 度も照会しない、繰り返し呼び出しでイベント記録を上書きする）を計測後に修正し、修正後の再計測で 2.6 ms を確認しました

## 7. 回帰テスト

新しい回帰テスト（[workspace_watch.rs](../../src/commands/workspace_watch.rs)。本番の `WatchIndex` と `RunWorker` を使う）:

| テスト | 確認内容 |
| --- | --- |
| `registration_defers_sample_files_but_keeps_directory_and_tests_entry_checks` | 不正 UTF-8 のサンプルを持つ Contest も登録され、警告は出ない。`tests` を junction（Unix では symlink）に置き換えた Contest は従来どおり登録されず警告が出る。登録時は全 Contest が未検査。表示への接続で健全な Contest は合格、異常な Contest は `InvalidData`（`problem A has invalid samples`）。リンク先は変更しない |
| `saves_in_a_contest_with_broken_samples_are_not_run_until_repaired` | 欠損、不正 UTF-8、通常ファイル以外（ディレクトリ）、リンク（Windows は junction、Unix は外部の正しい内容への symlink）の各場合に、保存を受け付けず、状態行に Contest と `saves are not run` を出す。定期照合でその書き込みを回収しない。別の Contest の保存は実行する。修復後の次の保存を実行し、警告を消す |
| `a_verified_generation_is_rechecked_after_topology_and_generation_changes` | 合格後に `tests` を置き換えるとトポロジー通知で合格を破棄し、次の保存を拒否する。マニフェストの書き換え（Refresh・Migrate と同じ世代の変化）で、新しい世代は旧世代の合格を引き継がず、件数の不一致で接続を拒否する。元に戻すと新しい世代で合格する |
| `a_sample_changed_after_verification_fails_its_run_instead_of_passing` | 合格後に `tests/A/` 内のサンプルを不正 UTF-8 にすると、保存は受け付けるが、Sample Test は `Failed`（UTF-8 のエラー）になり、合格にならない |
| `a_problem_still_runs_after_another_problems_sample_breaks_externally` | 2 問の Contest で全サンプルの合格後に B のサンプルだけを破損させても、A の保存は定期照合の前後とも実行され AC。B の保存は UTF-8 のエラーで失敗する。比較元と比較先の両方で同じ結果（4.4） |

既存テストは変更していません（アサーションの削除・緩和なし）。Cross-Contest OFF・Standalone・Plain Watch は `RunContext::new` と表示の準備の経路を使い、今回の変更の対象外です。既存の `watch_tui`・`contest`・`diagnosis`・Refresh・Migrate・Stress・User Input のテストは全回帰に含まれます。

### 全回帰（Windows、PowerShell）

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告 1 件（`folder_selection.rs` の未使用フィールド。比較元のリリースビルドにもある） |
| `cargo clippy --locked --all-targets --all-features` | 成功。警告 13 件（重複を除く）はすべて変更していないファイル（`watch_tui.rs`・`stress.rs`・`workspace.rs`・`tui/view.rs` など）の既存の警告 |
| `cargo test --locked --all-features --no-fail-fast` | 成功。本体 2,257 件成功・15 件 ignored・失敗 0。統合テストもすべて成功 |
| `cargo build --locked --release` | 成功 |
| `git diff --check` | 成功 |

Git Bash から `batch` のテストだけを絞って実行したとき、`windows_console_ctrl_c_during_discovery_diagnosis_and_replacement` が新しいコンソールのプロセス数の確認で失敗しました。PowerShell で単独実行と全回帰の両方で成功し、変更前後で同じ経路なので、実行環境の違いによるものです（`batch.rs` の変更は説明文の関数の移動だけ）。

## 8. 残っているボトルネック

修正後のウォーム 587 ms（計測版）と新規 2,633 ms の内訳です。

| 順位 | 処理 | ウォーム | 新規 | 対応する Phase |
| --- | --- | ---: | ---: | --- |
| 1 | UI が全 Contest の初期化を待つ構造 | 553 ms | 2,594 ms | P4 |
| 2 | 基準指紋（2,856 候補。全ソースの読込と親の実体・綴りの検査） | 206 ms | 1,776 ms | P2・P5 |
| 3 | Ready 前の指紋照合（全ソースの 2 回目の読込） | 201 ms | 241 ms | P2 |
| 4 | 診断の残り（所有・Recovery・マニフェスト・`tests` 項目） | 57 ms | 466 ms | — |
| 5 | Home 復帰での全破棄と再初期化 | 再 Open ごとに 613 ms | — | P3 |
| 6 | 15 秒ごとの定期照合での全ソースの再読込 | アイドル CPU 1.6〜1.9% | — | P5（保留） |

新規では、通常ファイルのオープン 5,871 回に 1,953 ms かかり、その大半が基準指紋の初回オープンです。

## 9. P2 への引き継ぎ

- P1 は登録順序を変えていません。P2 で「登録 → 基準指紋 → 保留した通知」に変える際も、`WatchedContest::samples_verified` を未検査で作る現在の形のまま使えます。サンプル検査は基準指紋と独立しています
- P2 で Ready 前の照合をなくすと、初回の回収で受け付ける保存（`SourceEvent::InitialRecovery`）がなくなります。その経路が Contest 単位の検査を通ることは、現行のテストでは間接的にしか確認していません。P2 の置き換えテストでは、不合格の Contest も含めてください
- P4 で Contest を段階的に登録する場合、不合格の警告は `sample_warnings` に Contest ID で保持し、配置の再照合の診断と合わせて公開しています。準備状況の表示を追加するときは、同じ状態行の経路を使えます
- 計測は `tools/cross-contest-perf` と 2.3 の手順をそのまま使えます。P2 では `baseline_fingerprint`、`initial_reconcile_sources`、`source_read_and_sha256`、`regular_open_nofollow` を比較してください

## 10. 未検証事項

- macOS での実行。変更は共通コードで、macOS 固有の分岐（FSEvents の世代照合、ctime だけの変化、Ready 後の回収）との前後関係は変えていない（コード）。新しいテストは Unix では symlink を使う。macOS で全回帰を行い、`tests` の置換や `tests/<問題>/` 内の変更で FSEvents がトポロジー通知をどの程度出すか（合格の破棄が増えるか）を確認する必要がある
- 不健全なサンプルを持つ Contest を含む実環境での計測（今回の複製には該当がなかった）。従来 15 秒ごとに再診断していた分のアイドル負荷の減少は未計測
- 保存を拒否したときの ConPTY 上の状態行の表示（回帰テストでは状態の警告文字列を確認した）
- 不健全な Contest でソースを削除した場合にも拒否の警告を出す（コード。実害はないが、文言は保存向け）
- 利用者の原本の Workspace での計測、再起動後・Defender の定義更新後の新規状態、他のウイルス対策ソフト
- 合成 Workspace（100〜1,000 Contest）での再計測
- 他の Contest の実行中の保存、複数 Contest の連続保存、自動切り替えまでの時間
