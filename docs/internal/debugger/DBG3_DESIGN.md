# DBG3: VS Code 連携と個人利用の導入の設計（DBG3-A）

開発者向け。2026-12-17 に、`feat/interactive-debugger` の `7442e75`（DBG2 の正式な完了の記録）を基準に、VS Code 拡張機能と Debugger Service の連携の現状を調べ、利用者自身の Windows・macOS でデバッガを日常的に使うための導入・更新の方法、OpenEditor、設定と環境確認の要否、個人利用の開始の前に必須の実機検証の計画をまとめたものです。製品のコード・テスト・道具は変えていません。環境（Developer mode、VS Code の拡張機能と設定、PATH、ツール）も変えていません。

**状態（2026-12-19）**: 2026-12-18 に、追加の条件付きで設計が承認されました（判断の結果と追加の条件は 11 章。条件は 1〜10 章に優先します）。続けて DBG3-B（導入スクリプト・案内の文言・実機検証の道具）を実装しました（12 章）。同日の独立レビュー R1 で、必須の修正が 2 件（X-1: 導入スクリプトの途中の失敗からの復旧、X-2: S-G の回収未確認の場所の扱い）見つかりました（13 章、[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md)）。2026-12-19 に X-1・X-2 と文書の Y-4・Y-5 を直し（14 章）、利用者の指示で Y-3 と `vscode.py` の Ctrl+C の扱いも直しました（15 章）。同日の限定の再レビュー R2 で、新しい必須の修正はなく、**DBG3-B は承認され**、DBG3-A・DBG3-B・R1・R2 の記録をコミットしました（16 章、[DBG3_B_REVIEW_R2.md](DBG3_B_REVIEW_R2.md)）。製品のコードに必須の修正はありません。DBG3 全体の完了と、個人利用の開始は承認されていません。F-1 は DBG3-B の回帰ではなく、個人利用の開始の前の必須の対応として別に扱います。DBG3-C（実機の検証）、利用者の環境への導入には進んでいません。

**追記（2026-12-21）**: DBG3-C の Windows 実機検証の前に、検証の道具（`SessionObserver` の削除の共有、`classify_stop` の判定、Windows の S-R）を直しました（17 章、[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md)）。同日の独立レビュー R1 で承認され（必須の修正なし）、コミットしました（[DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md)）。同日、利用者の指示で推奨 R-1〜R-3 に対応し、Windows の正式な S-R の合格条件が承認されました（17 章、[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) 11 章）。限定の再レビュー R2 の必須の修正 R2-M1（回収を確かめる前の中断で場所が消える）と任意の N-2〜N-4 にも同日に対応しました（同 12 章）。2026-12-23 の最終の限定再レビュー R3 で、必須の修正なしに改善の全体が承認され、コミットしました（[DBG3_C_WINDOWS_TOOLS_REVIEW_R3.md](DBG3_C_WINDOWS_TOOLS_REVIEW_R3.md)）。DBG3-C の正式な実機検証は、まだ行っていません。

根拠は次のように区別します。

- **[コード]**: `7442e75` のコードを読んで確かめた。行番号はこの時点のもの。
- **[文書]**: 既存の記録による。今回は実測していない。
- **[実測]**: 今回この Mac で、読み取りだけの操作で確かめた。
- **[推定]**: コード・記録・公開の情報からの推定で、確かめていない。
- **[未確認]**: DBG3-B・DBG3-C で確かめる必要がある。

## 0. 開始時の確認と要約

### 0.1 開始時の確認

| 項目 | 結果 |
| --- | --- |
| HEAD | `7442e75aee0b4ab5d1b64670e14f961929e5e73d`。`origin/feat/interactive-debugger` と一致 |
| 作業ツリー | 変更なし |
| 最新の文書コミットの CI | `7442e75` の [Run 50076488509](https://github.com/toppoun/atc-rs/actions/runs/50076488509)（CI、push）を公開の GitHub API で 1 回だけ確かめ、実行中だった。待っていない。DBG2 の製品のコード（`bfc0edc`）の Run 50072409729 は全ジョブ成功 [文書: [DBG2_DESIGN.md](DBG2_DESIGN.md) 20.1] |
| master との差 | ブランチは `1f76599`（当時の master の先頭）にデバッガを加えたもの。`origin/master` はその後、文書だけのコミット `2cccdc1` が 1 つ進んでいる [実測] |

この Mac の環境（読み取りだけ）[実測]:

| 項目 | 状態 |
| --- | --- |
| VS Code | 1.142.0。`code` コマンドは `/usr/local/bin/code`（アプリの `Contents/Resources/app/bin/code` へのリンク） |
| 拡張機能 | `toppoun.atc-debugger` は通常の VS Code に入っていない。デバッガの種類 `atc`、設定 `atc.*` と重なる拡張機能もない |
| 安定版の atc | PATH で先に見つかるのは Homebrew の `atc 0.1.0-rc.15`。`~/.cargo/bin/atc`（rc.13）も残っている |
| デバッガの状態ディレクトリ | 既定の場所（`~/.local/state/atc/debugger`）はまだない。`XDG_STATE_HOME` は未設定 |
| lldb-dap・Developer mode | Command Line Tools の `lldb-dap`。Developer mode は有効 |
| 認証の規則 | `system.privilege.taskport.debug` は `is-admin`・`is-developer`・`authenticate-developer` のどれか 1 つで足りる（更新日時から、Developer mode を有効にしたときの規則と見られる）。`authenticate-developer` は `shared: true`、`timeout: 36000`（10 時間）。利用者は `admin` と `_developer` に属する |
| Node.js | 22.17.0（拡張機能のテストだけに使う） |

### 0.2 要約

- **拡張機能は、DBG1 で必要な機能をほぼそろえている（1・2 章）。** 受付、`startDebugging`、通知、Stop・Restart・異常終了、複数ウィンドウの排他、Restricted Mode、プロトコルの版の照合、`atc.executablePath` の変更への追従は実装済みで、変えない。DBG3 で本当に足りないのは、**通常の VS Code への導入・更新・戻し方の手段**と、**導入の方法に合わせた案内の文言**だけ。
- **導入は小さな導入スクリプトを推奨する（3 章）。** リポジトリにある Python 3 のスクリプトが、release ビルドの atc を専用の場所に `atc-dev` という名前で置き、拡張機能を VSIX にして通常の VS Code に入れる。VSIX は WF で使った作り方（Python の標準ライブラリだけ）を再利用するので、`vsce`・npm は要らない。`extensionDevelopmentPath` は開発と検証の用途に残す。
- **安定版とは名前と場所で分ける（4 章）。** 安定版の `atc` には触れない。VS Code の `atc.executablePath` に開発版の絶対パスを設定する。設定・Workspace・Cookie は共有する。共有するファイルの書式は、今は両者で同じ。
- **OpenEditor（5 章）。** 開くのは利用者が求めたときだけで、`code --new-window <Contest>` に限る。`[editor]` の設定（例に `-r` がある）や既存のウィンドウの再利用は使わない。推奨は、DBG3-B では案内の文言（開くためのコマンドを含む）だけを改め、開く操作は主な使い手である TUI と一緒に DBG4 で実装すること（U-3）。
- **Config・Doctor は変えない。CLI は文言だけ変える（6 章）。**
- **必須の実機検証（7 章）。** R3-1 は、Developer mode を無効にして、実際の認証ダイアログで 5 つの必須の場面を確かめる。Stop の直後の `go` は、ダイアログで作成が止まっている間の VS Code の Stop と、Developer mode が有効なままアダプタの起動直後に Stop を押す繰り返しで確かめる。答えた資格情報は最大 10 時間共有される見込みなので、**ダイアログに答える場面は、ログインごとに 1 回しかできない可能性がある**（7.2）。
- **進め方（8・9 章）。** DBG3-B（実装と独立レビュー）→ DBG3-C（macOS の実機検証。Developer mode の変更などは承認の後）→ macOS で個人利用を始める。Windows は、実機を使えるときに導入と Stop の検証をしてから使い始める。

## 1. 既存の拡張機能と Service の構成

### 1.1 構成

```text
端末: 開発版の atc debugger start A --sample 1    VS Code のウィンドウ（ウィンドウごとに Extension Host）
  commands/debugger.rs                              extension.js（macOS・Windows だけで有効）
  └ debugger::start（Service。DBG2-2）                └ lib/receiver.js  状態ディレクトリ・登録・受付・開始・通知・停止
     セッションのスレッド: 環境の確認                    lib/adapters.js  アダプタごとの起動設定
       editor::check ──読む──▶ editors/<instance>.json ◀──書く── register
       ビルド、要求の公開 ──▶ requests/<id>.json ──監視──▶ scan → receive
                               sessions/<id>/
                                 claim.json            ◀── 排他作成（最初の 1 ウィンドウだけ）
                                 replies/<instance>.json ◀── 受け付けない理由
                                 status/<n>.json       ◀── 通知（restartRequested・disconnecting・exited・ended など）
                                 stop.json ───────────▶ stopIfAsked（0.2 s ごと）→ stopDebugging
       所有者（owner.rs）                             atc.executablePath の atc: debugger check --session
                                                      startDebugging → VS Code が adapter-host を起動
                                                      （atc.executablePath の atc。lldb-dap／GDB を起動）
```

所有者は端末で実行した atc で、アダプタホストと `check`・`state` は VS Code の `atc.executablePath` の atc です。両者が同じファイルであることは確かめていません。照合するのはプロトコルの版（2）だけです [コード: [bridge.rs](../../../src/debugger/bridge.rs):18、[protocol.js](../../../extensions/vscode/lib/protocol.js):12]。

### 1.2 項目ごとの現状

| 項目 | 現在の実装 | 根拠 |
| --- | --- | --- |
| 起動と終了 | `onStartupFinished` で、すべてのウィンドウで起動する。macOS・Windows 以外では何もしない。出力チャネル「atc Debugger」に記録する。`receiver.activate` が返すものを `context.subscriptions` に入れ、Extension Host の終了時に登録・監視・タイマーを消す。atc 以外の理由で始められなければ、2 s から倍にして最大 60 s の間隔で再試行する。atc を使えない理由なら、設定の変更を待つ（E-3） | [コード] `extension.js`、`receiver.js:592-658`・`201-209` |
| 状態ディレクトリ | macOS は拡張機能が、`XDG_STATE_HOME`（絶対パスのときだけ）か `~/.local/state` の下に `atc/debugger` を作り、0700 と所有者を確かめる。`paths::debugger_state_location` と同じ規則。Windows は `atc debugger state` が作って確かめ、ツール用のパスで返す。拡張機能は、リンクでないディレクトリであることだけを見る | [コード] `protocol.js:41-118`、`owner.rs:2015`。[文書] [DBG1_WINDOWS_SPEC.md](DBG1_WINDOWS_SPEC.md) 17.3 |
| atc の発見と指定 | 設定 `atc.executablePath`（既定は `atc`、範囲は `machine`）を、使うたびに読む。macOS では受付の `check` とホストの起動で使い、Windows では起動時の `state` でも使う（`state`・`check` は System32 で実行する）。見つからない（`ENOENT`）なら絶対パスを設定するよう、デバッガのない atc や版の違う atc なら「does not match this version of the extension」と案内する | [コード] `receiver.js:72-118`・`360-382`・`579-581` |
| エディタの登録 | `editors/<pid>-<16進>.json` に、プロトコルの版・インスタンス・拡張機能の版（`package.json`）・Extension Host の PID・Workspace のフォルダ（実体のパス）を書く。フォルダが変わると書き直す。起動時に、PID が生きていない登録を消す。atc は、PID が使われていない登録を無視する | [コード] `receiver.js:216-237`、[editor.rs](../../../src/debugger/editor.rs):74-117 |
| Workspace と Contest | `file` のフォルダだけを実体のパスにし、Contest を含む最も内側のフォルダを `path.relative` で選ぶ。atc は、登録のフォルダが Contest のパスの先頭の成分と一致するかを見る。Contest のフォルダを開いたウィンドウも、Workspace の根を開いたウィンドウも受け持てる。リンク経由で開いたフォルダは、lldb-dap では `sourceMap` で対応づけ、GDB では実体のパスで開き直すよう拒否する | [コード] `receiver.js:240-261`、`adapters.js:82-88` |
| 受付とデバッグ開始 | `requests/` の監視と 2 s ごとの見回りで要求を見つける。版・項目・ID を確かめ、Contest を含むウィンドウだけが、アダプタの種類・パス・未保存の変更を確かめ、`atc debugger check`（所有者の生存、要求、ソースの一致）を最大 10 s 待つ。問題があれば `replies/` に理由を書き、なければ `claim.json` を排他作成して `startDebugging`（保存しない）を呼ぶ。失敗は `startFailed` で伝える | [コード] `receiver.js:263-358`・`370-382` |
| Stop・Restart・異常終了 | 0.2 s ごとに `stop.json` とディレクトリを見て `stopDebugging` を呼ぶ。`stop.json` があれば次のアダプタを起動しない（L-2 の `ended`）。`restart` と、`restart: true` の `terminate`・`disconnect` は `restartRequested`、それ以外の `terminate`・`disconnect` は `disconnecting` で伝える（GDB の F-4 の場合だけ最大 1 s 保留）。`onError`・`onExit` の後の要求は伝えない。デバッグセッションの終わりは、Restart 中でなければ `ended`、Restart 中なら次のアダプタを 20 s 待つ | [コード] `receiver.js:396-564`。[文書] DBG1_WINDOWS_SPEC.md 17.7・18.9 |
| 複数ウィンドウ | Contest を含むウィンドウがそれぞれ確かめ、`claim.json` の排他作成で最初の 1 つだけが受け持つ。どのウィンドウが受け持つかは決めていない。1 つのウィンドウが拒否すると、atc はほかのウィンドウの受付をその時点から 2 s だけ待つ（受付の期限は全体で 15 s） | [コード] `receiver.js:311`、[session.rs](../../../src/debugger/session.rs):106・526-533。[文書] 拡張機能のテスト、[DBG1_WF_WINDOWS_RESULTS.md](DBG1_WF_WINDOWS_RESULTS.md) |
| 設定の変更 | 受付を始める前に `atc.executablePath` が変われば、状態ディレクトリを開き直す（開いている途中の変更も、終わった後に開き直す。E-1）。受付を始めた後は、次の `check`・ホストの起動から新しい値を使う | [コード] `receiver.js:604-647` |
| プロトコルの版 | 要求・登録・`check` と `state` の答えが `protocol: 2` を持つ。拡張機能は、違う版の要求を無視する。atc は、Contest を表示するウィンドウの登録がどれも違う版なら `Incompatible` にする。拡張機能の版（`0.0.2`）は表示にだけ使う。プロトコルの版が同じで、ビルドだけが違う組み合わせは見分けない | [コード] `protocol.js:230-239`、`editor.rs:61-70`・`100-116` |
| 信頼されていない Workspace | `untrustedWorkspaces.supported: false` なので、Restricted Mode のウィンドウでは起動せず、登録もしない。仮想 Workspace にも対応しない | [コード] [package.json](../../../extensions/vscode/package.json) |
| エラー表示と復旧 | 拡張機能は出力チャネルに記録する。通知を出すのは、atc を使えないときの警告だけ。受け付けない理由は `replies/` を通じて端末に「the editor refused the session: …」と出る。`launch.json` から種類 `atc` を始めると、端末から始めるよう表示する。atc は、拡張機能がない・動いていない・別の Workspace・版の違いを、ビルドの前に理由と案内を付けて拒否する（5.1）。受付がなければ 15 s で「the editor did not answer the debug request」で終わる | [コード] `receiver.js:83-89`・`385-389`・`620-627`、`editor.rs:29-72`、[types.rs](../../../src/debugger/types.rs):240-242 |

### 1.3 Service 側の連携点

- `start` のセッションのスレッドは、環境の確認の後、**ビルドの前に** `editor::check` を呼ぶ。拡張機能がない・動いていない・別の Workspace・版の違いの場合は、何も作らずに `Completed(NotPrepared(Editor(..)))` で終わる [コード: [owner.rs](../../../src/debugger/owner.rs):194-200]。
- `editor::is_installed` は、`~/.vscode/extensions` と `~/.vscode-insiders/extensions` に `toppoun.atc-debugger-*` があるかだけを見る [コード: `editor.rs:132-149`]。VSIX で入れた拡張機能もここに入る [推定]。
- `check`・`state`・`adapter-host` は、拡張機能だけが使う隠しサブコマンド [コード: `cli.rs:350-384`]。

## 2. 実装済みの機能と不足している機能

### 2.1 実装済み（DBG3 で変えない）

1.2 の表の機能は、どれも DBG1 の実装・独立レビュー・両 OS の実機検証で確かめた基盤です。DBG3 では再設計しません。所有者・ホスト・起動フック・回収・`session.rs`・ファイルの書式も変えません。

### 2.2 不足している機能

| 番号 | 不足 | 対応 |
| --- | --- | --- |
| G-1 | 通常の VS Code への導入・更新・戻し方の手段がない。今の手順は、開発用の `--extensionDevelopmentPath` での起動だけ | 3・4 章（導入スクリプト） |
| G-2 | 拡張機能がないときの案内（`NotInstalled`）が、開発用の起動を案内している | 文言を、導入スクリプトの案内に改める |
| G-3 | `OtherWorkspace` の案内は Restricted Mode に触れない（信頼されていないウィンドウは登録しないので、atc には見分けられない）。`NotRunning`・`OtherWorkspace` の案内は、開くためのコマンドを示さない | 信頼の確認と `code --new-window "<Contest>"` を文言に加える |
| G-4 | 版が違うときの案内が「組になる版にする」だけ | 「導入スクリプトをもう一度実行し、VS Code のウィンドウを再読み込みする」にする |
| G-5 | 照合はプロトコルの版だけで、更新の後に再読み込みしていないウィンドウ（古い拡張機能）と新しい atc の組み合わせを見分けない | 手順（スクリプトの記録と案内）で防ぐ。検出は任意（U-4） |
| G-6 | 受け手がないときにエディタを開く操作（OpenEditor）がない | 5 章（U-3） |
| G-7 | 必須の実機検証の道具がない（人がダイアログを操作する確認、アダプタの起動直後の Stop の繰り返し、`go` と Stop の通知の順番の観測） | 7・8 章。`tools/debugger-check` だけを変える |
| G-8 | `vscode.py` の「VSIX で入れた通常のウィンドウ」（`installed=True`）は、VS Code の `cli.js` を Windows の配置で探すので、macOS では動かない [コード: `vscode.py:117-127`。macOS の `cli.js` は `Contents/Resources/app/out/` にある [実測]] | 道具の小さな修正。DBG3-C で、VSIX で入れた拡張機能の確認に使う |

### 2.3 作らないもの

| 候補 | 作らない理由 |
| --- | --- |
| フォーカス中のウィンドウを優先する受付 | 受け持つのは Contest を表示するウィンドウのどれか 1 つで、安全性に関係しない。待ち合わせとテストの経路が増える |
| Doctor のデバッガの項目、新しい設定項目 | 6 章。`atc debugger start` がビルドの前に同じことを確かめる |
| 拡張機能の自動更新、Marketplace、一般向けのインストーラー | 範囲外（[DBG2_DESIGN.md](DBG2_DESIGN.md) 20.5） |
| 汎用のエディタ連携、ほかのエディタへの対応 | 範囲外 |
| `atc --version` や Cargo の版の変更 | 版の変更には利用者の指示が要る。開発版は場所と導入の記録で見分ける（4 章） |

## 3. 個人利用向けの導入・更新方法

### 3.1 候補の比較

| 観点 | A: `extensionDevelopmentPath`（今の方法） | B: 手作業の VSIX | C: 導入スクリプト（推奨） |
| --- | --- | --- | --- |
| 導入と更新の手間 | 導入はない。毎回 `code --extensionDevelopmentPath=<リポジトリ>/extensions/vscode <フォルダ>` で開く | VSIX の作成、atc のビルドと複写、`code --install-extension` を毎回手で行う。順番の誤りや漏れが起きやすい | `git pull` の後に 1 コマンド。手作業はウィンドウの再読み込みだけ |
| 通常のウィンドウで使えるか | 使えない。開発用の専用のウィンドウでだけ動く。そのウィンドウの Extension Host は、強制終了の後に起動し直さなかった [文書: DBG1_WF_WINDOWS_RESULTS.md 4.2] | 使える。Extension Host も起動し直す [文書: 同] | B と同じ |
| atc と拡張機能の対応 | 拡張機能はウィンドウを開いた時点の作業ツリー、atc は設定が指すもの（多くは `target/debug/atc`）。ビルドやテストで atc が置き換わるので、セッションの途中で所有者とホストのビルドが違い得る。ブランチを切り替えると、拡張機能のファイルが変わったり消えたりする | 手順しだい | 同じチェックアウトから 1 回で両方を入れ、コミットを記録する。セッションがある間は更新を拒否する |
| 古い版が残った場合 | — | 同じ版の入れ直しには `--force` が要る（`code --help` の説明）[実測]。古い版のディレクトリは VS Code が後で消す [推定] | B と同じ。スクリプトが `--force` を付け、再読み込みを案内する |
| Windows・macOS の差 | 同じ | 3.4 の差を手で扱う | スクリプトが吸収する（3.4） |
| 安定版の atc との共存 | できる | 置き場所しだい | 名前と場所で分ける（4 章） |
| 戻し方 | 使うのをやめる | 手で消す | `--uninstall` |
| 追加のツール | なし | なし | なし（Rust、Python 3、VS Code の `code` コマンド。どれも既に使っている） |

**推奨は C** です。B の手順をそのまま自動にしたもので、新しい仕組みは作りません。A は、`vscode.py` などの開発と検証の用途に残します。

### 3.2 導入スクリプトの仕様（推奨案）

置き場所は `tools/debugger-check/install.py` です（`vscode.py` と VSIX の作り方を共有するため）。Python 3 の標準ライブラリだけを使い、両 OS で同じスクリプトを使います。

```sh
python3 -B tools/debugger-check/install.py              # 導入・更新
python3 -B tools/debugger-check/install.py --status     # 入っているものを表示
python3 -B tools/debugger-check/install.py --uninstall  # 元に戻す
```

Windows では `python -B tools\debugger-check\install.py` で実行します。

**導入・更新の手順**

1. リポジトリの根で実行されたことを確かめる（`Cargo.toml` と `extensions/vscode/package.json`）。HEAD のコミットと、作業ツリーの変更の有無を表示する。変更があっても拒否はせず、記録に残す。
2. `cargo build --release --locked` でビルドする（CI と同じ release の設定）。
3. **デバッグセッションがある間は拒否する。** ビルドした atc の `debugger state` で状態ディレクトリの場所を聞き（足りなければ作るのは atc の既存の動作）、`sessions/`・`requests/`・`partial/`・`live/` に何かあれば止まる。セッションの途中で、ホストだけが新しいビルドになることを防ぐためです。案内では、実行中なら終わらせること、回収未確認の記録なら OS の再起動の後に片づけること（macOS は次の開始が消す。Windows は atc の案内に従って手で消す）を示す。~~実行中のセッションがないと利用者が確かめた場合だけ、`--force` で続けられる。~~ **11.2 により、この回避は作らない。** 場所の規則はスクリプトに複製しない（12.2 のとおり、`atc debugger state` が作ったかどうかを記録するためだけに、規則で予想する）。
4. 拡張機能を VSIX にする。`extensions/vscode` から `test`・`test-support`・`node_modules` を除く（`vscode.py` の `vsix` を共有の部品に移して使う）。一時ディレクトリに作り、終わったら消す。続けて `code` コマンドを探す。PATH から探し、macOS ではアプリの `Contents/Resources/app/bin/code` も探す。Windows では PATH の `code.cmd` を使う。見つからなければ、何も置き換えずに止まる。
5. atc を専用のディレクトリに置く。同じディレクトリの一時名に複写してから、名前を置き換える（`os.replace`）。macOS では、動いているプロセスは古いファイルを使い続ける。同じファイルに上書きしないのは、署名の照合で新しいプロセスが終了させられることがあるためでもある [推定]。Windows では使用中の `atc-dev.exe` を置き換えられないので、失敗を表示して止まる（古いものはそのまま残る）[推定]。
6. `code --install-extension <VSIX> --force` で、通常の VS Code（既定のプロファイル）に入れる。
7. 両方が済んだら、導入の記録 `installed.json`（コミット、変更の有無、日時、atc の SHA-256、拡張機能の版とプロトコルの版、リポジトリの場所）を置く。
8. 次にすることを表示する。初回は VS Code のユーザー設定 `atc.executablePath` に開発版の絶対パスを設定すること、更新の後は開いているすべての VS Code ウィンドウを再読み込み（Developer: Reload Window）すること、端末での実行の仕方。

**`--status`**: 記録の内容、atc の SHA-256 が記録と同じか、`code --list-extensions --show-versions` の該当の行、今のチェックアウトのコミットとの違いを表示します。

**`--uninstall`**: セッションがあれば拒否します。`code --uninstall-extension toppoun.atc-debugger` を実行し、専用のディレクトリの `atc-dev` と `installed.json` だけを消し、空になったディレクトリを消します。状態ディレクトリは消しません（場所と、消してよい条件を表示します）。`atc.executablePath` は利用者が消します。

**しないこと**: 安定版の `atc` とそのディレクトリ、`~/.cargo/bin`、PATH・シェルの設定、VS Code の設定ファイル、ほかの拡張機能、デバッガの状態ディレクトリ（一覧を読むだけ）には書きません。専用のディレクトリの場所にリンクや通常のディレクトリでないものがあれば拒否し、上書きしません。`cargo install` は使いません（`~/.cargo/bin/atc` を置き換えるため）。

### 3.3 更新と古い版

| 事象 | 扱い |
| --- | --- |
| 開いているウィンドウ | 更新の後も、再読み込みするまでは古い拡張機能が動く [推定]。スクリプトが再読み込みを案内する。検出はしない（G-5、U-4） |
| 同じ版（`0.0.2`）の入れ直し | `--force` で入れ直す |
| 古い版の拡張機能のディレクトリ | VS Code が後で消す [推定]。atc の `is_installed` はどの版でも「入っている」と見るだけなので、判定は変わらない |
| 古い atc | 置き換えで消える。動いているプロセスには影響しない（macOS）。Windows では使用中なら更新を止める |
| 実行中のセッション | 更新を拒否する（3.2 の 3） |
| 片方だけが更新された | VSIX の作成と `code` の確認を、atc の置き換えより先に済ませる。拡張機能の導入が失敗したら、その旨を表示して記録を書かない。もう一度実行すれば直る |

### 3.4 Windows と macOS の差

| 項目 | macOS | Windows |
| --- | --- | --- |
| 専用のディレクトリ | `~/.local/share/atc-dev/` | `%LOCALAPPDATA%\atc-dev\` |
| 実行ファイル | `atc-dev` | `atc-dev.exe` |
| `code` コマンド | VS Code の「Shell Command: Install 'code' command in PATH」で入れる（この Mac にはある）。スクリプトはアプリの中のものも探す | インストーラーが PATH に加える `code.cmd` [推定] |
| 動いている atc の置き換え | できる（新しいファイルに名前を付け替える） | できない。失敗を表示して止まる |
| 拡張機能が atc を必要とする時点 | 受付のとき（登録には要らない） | 起動のとき（`atc debugger state`）。設定がないと、ウィンドウを開くたびに警告が出る |
| パスの制限 | なし | Contest と状態ディレクトリは ASCII だけ・259 文字以内・実体のパス（ジャンクション・`subst` は不可）[文書: DBG1_WINDOWS_SPEC.md 7 章]。WF で利用者の Windows で動いたので、`%LOCALAPPDATA%` は条件を満たしている [文書] |
| 認証ダイアログ | Developer mode が無効なら出る | ない |

### 3.5 確かめること（DBG3-B・DBG3-C）

- macOS で、`vsix` で作った VSIX を `code --install-extension` が受け付けること。Windows では WF で確かめた [文書]。macOS は [未確認]。
- 同じ版の `--force` での入れ直しと、古い版のディレクトリの扱い [未確認]。
- Settings Sync を使っていると、もう一方の PC で Marketplace からの導入に失敗したという表示が出ることがある [推定]。各 PC でスクリプトを実行する。
- VS Code のプロファイルを使い分けていると、既定のプロファイル以外では拡張機能が有効にならない [推定]。

## 4. 安定版と開発版の共存

| 項目 | 安定版 | 開発版 |
| --- | --- | --- |
| 入れ方 | Homebrew（macOS）・Scoop（Windows）[文書: [installation.md](../../installation.md)] | 導入スクリプト |
| コマンド | `atc` | `atc-dev`（専用のディレクトリにある。PATH に加えるか別名にするかは利用者が決める。スクリプトは PATH を変えない） |
| デバッガ | ない（master） | ある |
| VS Code | 拡張機能は要らない | 拡張機能と、`atc.executablePath` に開発版の絶対パス |
| `--version` | `atc 0.1.0-rc.15` | 同じ文字列（ブランチの Cargo の版も同じ）。場所と `installed.json` で見分ける |

- **`atc.executablePath` は必ず設定する。** 既定の `atc` のままだと、VS Code の PATH にある安定版が見つかる [推定: macOS の VS Code はログインシェルの環境を読む]。macOS では受付のときに「does not match this version of the extension」で拒否され、Windows では起動時に警告が出て登録しない（1.2）。この設定の範囲は `machine` なので、Settings Sync で PC の間に同期されない [推定]。
- **共有するもの**: 設定（`config.toml`）・テンプレート・Workspace の登録・Cookie・キャッシュは、両方が使います。ブランチと master の差は、デバッガのコード、`cli.rs` の `debugger` コマンド、`runner.rs` の関数の追加、`paths.rs` の状態ディレクトリ、`error.rs`・`main.rs` の配線、`safe_file` の公開範囲、Cargo の機能だけで、共有するファイルの書式は同じです [実測: `git diff origin/master...HEAD`]。master を取り込むときと、DBG4・DBG5 で共有のファイルの書式に触れるときは、共存できるかを確かめ直します。
- **デバッガの状態ディレクトリ**は、開発版だけが使います。
- **避けること**: `cargo install`（`~/.cargo/bin/atc` を置き換える）。開発版を `atc` という名前で、安定版より PATH の先のディレクトリに置くこと（すべての用途で安定版を置き換える。この Mac では `~/.local/bin` が PATH の先頭にある [実測]）。
- **開発版をやめるとき**:
  1. `install.py --uninstall` を実行する。
  2. `atc.executablePath` を消す。
  3. 状態ディレクトリ（macOS は `~/.local/state/atc/debugger`、Windows は `%LOCALAPPDATA%\atc\debugger`）は、セッションがないこと（回収未確認なら OS の再起動の後）を確かめてから、手で消してよい。

  安定版はそのまま使えます。開発版で作った Workspace や設定も、書式が同じ間はそのまま使えます。

## 5. OpenEditor の仕様案

### 5.1 現在の動作

どれも `atc debugger start` の準備の中で、ビルドの前に判定し、何も作らずに終わります [コード: `owner.rs:194-200`、`editor.rs`]。

| 状況 | 判定 | 現在の表示（要約） |
| --- | --- | --- |
| VS Code が起動していない | 生きている登録がない。拡張機能のディレクトリがあれば `NotRunning`、なければ `NotInstalled` | `NotRunning`: 拡張機能は入っているが動いているウィンドウがないこと、Contest を開いて信頼してから再実行すること（Windows では `atc.executablePath` の案内を加える） |
| VS Code は起動しているが、Contest を開いていない | `OtherWorkspace` | Contest を表示するウィンドウがないこと、`<Contest>`（かそれを含むフォルダ）を開いて再実行すること |
| 対応するウィンドウが複数ある | 確認は通る。要求を公開し、ウィンドウが受付を競い、最初の 1 つが受け持つ | 表示はない。どのウィンドウかは決まっていない |
| 拡張機能が入っていない | `NotInstalled` | 見つからないこと、開発用の `code --extensionDevelopmentPath=…` で開くこと |
| 拡張機能の版が合わない | Contest を表示するウィンドウの登録のプロトコルがどれも違えば `Incompatible` | 両方の版と、組になる版にすること。プロトコルが同じでビルドだけが違う場合は通る（G-5） |
| atc を発見できない | macOS: 登録はされ、受付の `check` で失敗して拒否する（`Rejected`）。Windows: 起動時の `state` で失敗して登録しない（`NotRunning`） | macOS: 「the editor refused the session: VS Code cannot find "atc"; set "atc.executablePath" …」。Windows: `NotRunning` の文と `atc.executablePath` の案内。安定版の atc が見つかった場合は「does not match this version of the extension」 |
| Restricted Mode のウィンドウだけが Contest を表示している | 登録がないので、ほかにウィンドウがなければ `NotRunning`、あれば `OtherWorkspace` | 前者は信頼に触れ、後者は触れない（G-3） |

### 5.2 望ましい操作

| 状況 | 望ましい操作 |
| --- | --- |
| 起動していない・Contest を開いていない | 既定は今のまま（ビルドの前に失敗）とし、そのまま実行できる開き方（`code --new-window "<Contest>"`）と、Workspace の根を開いておけばどの Contest でも使えることを表示する。**利用者が求めたときだけ**、新しいウィンドウで開き、登録を待って続ける |
| 対応するウィンドウが複数ある | 今のまま。どれか 1 つが受け持ち、ほかのウィンドウを閉じたり切り替えたりしない |
| 拡張機能が入っていない | 開かない。導入スクリプトを案内する |
| 版が合わない | 開かない。導入をやり直し、すべてのウィンドウを再読み込みするよう案内する |
| atc を発見できない | 開かない（開いても結果は同じ）。今の `atc.executablePath` の案内のまま |
| Restricted Mode | `OtherWorkspace` の案内にも、信頼されていないウィンドウでは動かないことを加える |

### 5.3 仕様案

| 項目 | 案 |
| --- | --- |
| 形 | Service の `StartRequest` の選択項目 `open_editor`（既定は偽）と、準備の段階 `PrepareStep::OpeningEditor`。CLI は `--open-editor`。DBG4 の TUI は、利用者の確認の後に同じ項目を立てる |
| 開く条件 | `open_editor` が真で、`editor::check` が `NotRunning` か `OtherWorkspace` のときだけ。`NotInstalled`・`Incompatible` では開かない |
| 開き方 | VS Code の `code` コマンドで `code --new-window <Contest のディレクトリ>`（Windows ではツール用のパス）。`--reuse-window` は使わない（既存のウィンドウに開くので、表示中の Workspace を置き換え得る [実測: `code --help`]）。`[editor]` の設定は使わない（設定例が `args = ["-r"]` で [文書: [configuration.md](../../configuration.md)]、VS Code 以外のこともある）。macOS の `open -a` も使わない（VS Code の設定 `window.openFoldersInNewWindow` によっては既存のウィンドウに開く [推定]） |
| 開く回数 | 1 回だけ。待つ間に開き直さない |
| 待ち方 | 250 ms ごとに `editor::check` を呼ぶ。最大 60 s。Ctrl+C で取り消す（`NotPrepared(Cancelled)`）。待つ間は何も作らない（ビルドは登録の後） |
| 表示 | 開いていることと、VS Code に求められたら Workspace を信頼すること（例: 「opening <Contest> in a new VS Code window; trust the workspace if VS Code asks」） |
| 失敗 | `code` が見つからない・起動できない: 開かずに、今の文と開き方のコマンドで失敗する。期限切れ: 今の文に、信頼の確認と（Windows では）`atc.executablePath` を加えて失敗する |
| 閉じない・切り替えない | 既存のウィンドウを閉じない。既存の Workspace を切り替えない。ほかのウィンドウを操作しない |
| 置き場所 | VS Code に固有の部分は `debugger/editor.rs`、待ちは `owner.rs` の `prepare_at`。プロセスの起動には、`crate::editor` の外部起動（子を回収するスレッド付き）を使う |

### 5.4 DBG4 での使い方

> **今は違う（DBG4 の後）**: エディタを開く操作は見送り、作っていません。Watch は、始められない理由と、VS Code で開くフォルダを `Debug` タブに出すだけです。`open_editor` と `PrepareStep::OpeningEditor` はありません。

TUI は、開始の結果が `NotPrepared(Editor(NotRunning | OtherWorkspace))` なら、理由と「VS Code で開く」操作を示し、利用者が選べば `open_editor` を立てて開始し直します。待つ間は、Snapshot の `Phase::Preparing(OpeningEditor)` を表示します。TUI の画面の設計は DBG4 で行います。

### 5.5 実装の時期

> **今は違う（DBG4 の後）**: 開く操作は DBG4 でも作っていません（5.4）。

**推奨: DBG3-B では文言だけを改め、開く操作は DBG4 で実装する（U-3 の (a)）。** 理由は次のとおりです。

- CLI では、表示したコマンドを実行すれば足りる。Workspace の根を一度開いておけば、どの Contest でも受け手がある。
- 主な使い手は TUI で、確認の操作と一緒に作るほうが、仕様を 1 回で決められる。
- 起動の部分には、両 OS で確かめていない点が残る（5.6）。DBG3-B を、個人利用に必須のものに絞れる。

代案（U-3 の (b)）は、DBG3-B で 5.3 をそのまま実装することです。変更は `types.rs`・`owner.rs`（`prepare_at`）・`debugger/editor.rs`・`cli.rs`・`commands/debugger.rs` と単体テストで、セッション・回収・ファイルの書式には触れません。

### 5.6 確かめること

- `code --new-window <フォルダ>` で、そのフォルダを既に表示しているウィンドウがあるとき、そのウィンドウを前に出すか、別のウィンドウを開くか [未確認]。
- VS Code が起動していないとき、前回のウィンドウも一緒に復元されるか（設定 `window.restoreWindows`。閉じたり切り替えたりはしない）[推定]。
- Windows で、Rust から `code.cmd` を起動するときの引数の扱い [未確認]。
- 起動から登録までにかかる時間（macOS・Windows）[未確認]。

## 6. 設定・Doctor・CLI への変更の必要性

| 対象 | 今の確認 | 不足 | 判断 |
| --- | --- | --- | --- |
| macOS の lldb-dap | `start` が `xcode-select -p`・`xcrun -f lldb-dap` で確かめ、なければ導入の方法を示して、何も作らずに終わる [コード: [adapter/lldb.rs](../../../src/debugger/adapter/lldb.rs)] | なし | 変えない |
| Windows の GDB | `start` がコンパイラの隣か PATH の GDB を探し、機能を確かめ、17.2 以外なら警告する [コード: [adapter/gdb.rs](../../../src/debugger/adapter/gdb.rs)] | なし | 変えない |
| コンパイラ | 通常の実行と同じ設定を使う。ビルドの失敗はコンパイラの出力と一緒に表示する。Doctor の Runners がコンパイラを確かめる | なし | 変えない |
| VS Code・拡張機能 | `editor::check`（5.1） | 文言（G-2〜G-4） | 文言だけ変える |
| `atc.executablePath` | 拡張機能が、見つからないこと・版が違うことを出力と警告で示し、atc も Windows ではこの設定を案内する | 初回の設定を忘れやすい | スクリプトが案内する。仕組みは作らない |
| 状態ディレクトリ | atc と拡張機能が同じ規則で開き、場所・所有者・権限を確かめる | macOS で `XDG_STATE_HOME` をシェルの設定だけで変えると食い違う [文書: [DBG1_MACOS_RESULTS.md](DBG1_MACOS_RESULTS.md) 6 章]。この Mac では未設定 | 変えない（既知の制限のまま） |
| プロトコルの版 | 1.2 のとおり | ビルドの違いは見分けない（G-5） | 手順で防ぐ。検出するかは U-4 |
| Windows のパスと権限 | 開始の前に、ツール用のパス・通常の権限の構成・状態ディレクトリを確かめる。拡張機能は、実体のパスで開いていないウィンドウを拒否する | なし | 変えない |
| Developer mode と認証 | macOS で無効なら警告して続ける [コード: `adapter/lldb.rs` の `permission_warning`]。起動の途中の終了は案 W で待ち、待つ理由を表示する [文書: DBG2_DESIGN.md 17 章] | 実際のダイアログでの確認だけ（7 章） | 変えない |

結論:

- **Config**: 変えません。`[editor]` はデバッガに使いません（5.3）。VS Code の場所の設定も作りません。
- **Doctor**: 変えません。`atc debugger start` がビルドの前に同じことを確かめ、理由を示します。Doctor は安定版と共通の部分で、デバッガの項目を加えると master との差が増えます。統合を判断するとき（DBG6 以降）に、利用者向けの文書と一緒に改めて検討します。
- **CLI**: `editor.rs` の文言（G-2〜G-4）だけを変えます。U-3 で (b) を選んだ場合だけ、`--open-editor` を加えます。

## 7. 必須の実機検証の計画

### 7.1 共通の方針

- **製品の安全性の仕組みを変えない。** 回収の証明・期限・`REMOVES_AFTER_RESTART = false`・製品のコードに、検証のための変更や計測を入れない。観測は外から行う（セッションのディレクトリの監視、ドライバの拡張機能の記録、CLI の出力と終了コード、`ps`）。
- **隔離する。** 各場面は、短い一時ディレクトリの `XDG_STATE_HOME`・Contest・VS Code のプロファイルで行い、利用者の状態ディレクトリ・設定・拡張機能を使わない（`check.py`・`vscode.py` の既存の方式）。回収未確認になる場面も、利用者の日常の状態を止めない。7.4 だけは、利用者の通常の VS Code で行う。
- **承認が要る操作**: Developer mode の無効化と再有効化（利用者が `sudo DevToolsSecurity -disable`・`-enable` を実行する）、ダイアログを出し直すための再ログイン、OS の再起動、通常の VS Code への拡張機能の導入。パスワードは利用者が入力し、Claude は扱わない。
- **すぐに止める条件**: 回収を確かめたと表示したのにプロセスが残っていた（証明の誤り）、終了を決めた後や Stop を読んだ後に `proceed: true` の `go` が出た、ダイアログが出ない。どれも、そこで止めて報告する。回収未確認と表示した場面でプロセスが残った場合は、記録したうえで、続けるかを利用者に聞く。
- **実行しないもの**: ゾンビを残す 6 件、OS の再起動を前提にする確認（再起動が要る状態になったら、止めて承認を求める）。
- 結果は新しい記録 `DBG3_MACOS_RESULTS.md` に書く。Windows は別の記録にする。

### 7.2 R3-1: 実際の認証ダイアログでの案 W

**準備**

1. 承認を得て、利用者が Developer mode を無効にする。
2. 読み取りだけで記録する: `DevToolsSecurity -status`、`security authorizationdb read system.privilege.taskport.debug`（無効にする前と後）と、関係する規則。0.1 のとおり、今の規則では管理者か `_developer` の利用者は認証なしで通り、`authenticate-developer` は資格情報を共有して 10 時間保つ [実測]。無効にすると規則が `authenticate-developer` だけになると見ている [推定]。そうであれば、**一度答えると、同じログインの間は最大 10 時間ダイアログが出ない** [推定]。
3. P-0: 隔離した環境で 1 回開始し、ダイアログが出ることを確かめる（そのまま場面 R-B として続ける）。出なければ止めて報告する。

**根拠になる動作**（案 W）[文書: DBG2_DESIGN.md 8.1・17.5]: 終了を求められたホストは、起動の期限（答え `gen/<n>.ready.json` の時刻から 60 s）の残りと 3 s の長いほうまで、起動フックの記録（`launched`・`failed`）を待つ。記録が届けば、今までの経路で回収を確かめる。終了を求めた後に作成が終わったプログラムは、`go` を待たずに LLDB で終わらせる。記録が期限までに届かなければ lldb-dap のグループを終わらせ、回収未確認にする。

**場面**

| ID | 操作 | 期待する終わり方と終了コード | 回収と次の開始 | プログラム |
| --- | --- | --- | --- | --- |
| R-B | ダイアログを取り消す（atc は終了を求めない） | 起動の失敗（「the program could not be started: …」。LLDB の理由の文は [未確認]）。1 | 完全回収。次の開始は成功 | 作られない |
| R-E | ダイアログの間に Ctrl+C を押し、その後取り消す | 「the debug session was ended from atc」。待つ間に「the debugger was still starting the program; …」を表示する。0 | 完全回収。次は成功 | 作られない |
| R-C | 答えない（atc も終了を求めない） | 起動の期限で「the program could not be started: the debugger did not create the program in time」[コード: `session.rs:1509`]。1 | **回収未確認**（「while it was starting the program」）。次の開始は OS の再起動まで拒否する（「not confirmed to have ended」） | 作成が終わらない。期限の後のダイアログの状態とプロセスを観察する |
| R-F | Ctrl+C を押し、その後答えない | 案内を表示して最長で約 73 s 待ち、回収未確認。1 | 次は拒否 | R-C と同じ |
| R-D | Ctrl+C を押し、その後、期限の中で答える | 「ended from atc」。0 | 完全回収。次は成功 | 作られた直後に LLDB で終わる。`go` は出ない（出ても `proceed: false`）。出力はない |
| R-J（任意） | 3 回目の Ctrl+C（CLI は 130 ですぐに終わる）の後、期限の中で答える | CLI は 130 | ホストが結果を書き、次の開始がそれを読んで成功する | R-D と同じ |
| R-A（任意。DBG6） | 終了を求めずに答える | 通常どおりデバッグできる | 通常どおり | 動く |

- R3-1 の「起動途中で終了を要求する」には、VS Code の Stop による終了（S-G・S-H）も含みます。7.3 で扱います。
- 取り消した場面（R-B・R-E・S-H）では、作成の途中で生まれたプロセス（止まったままのプログラム）が残っていないことを、`ps` で必ず確かめます。セッションの `program/main` を実行ファイルとするプロセスを探します。これは観察のためで、回収の証明には使いません。残っているのに atc が完全回収と表示したら、証明の誤りとして止めます。

**順序**: 資格情報の共有を考えて、答えない場面と取り消す場面を先にします。

1. R-B（P-0 を兼ねる）→ R-E → S-H（7.3）→ R-C → R-F。R-C・R-F の後にダイアログが残っていれば**取り消し**（答えると資格情報が残る）、プロセスの残りを確かめる。
2. R-D（最初に答える場面）。
3. 続けてダイアログが出るかを確かめる。出れば S-G（7.3）。出なければ、S-G は再ログインの後（承認が要る）か、10 時間後に行う。
4. R-J・R-A は、ダイアログが出る機会があるときだけ行う（任意）。
5. 最後に、利用者が Developer mode を有効に戻す。規則が元に戻ったことを、読み取りだけで確かめる。

**記録すること**

- CLI の出力、終了コード、経過時間。
- 答えの時刻（`ready` の更新時刻）、終了を求めた時刻、ダイアログを操作した時刻。
- 監視の記録: `gen/`・`status/`・`adapters/`・`stop.json` の出現と消滅の時刻、`launched`・`failed`・`go`・ホストの結果の中身。
- 前後の `ps`（lldb-dap・debugserver・プログラム・atc のデバッガのコマンド、ゾンビ）。
- セッションの後のダイアログの状態。
- 次の開始の結果と、`live/` の記録。

**片づけ**: 隔離したディレクトリのうち、回収を確かめたものは消します。回収未確認のもの（R-C・R-F）は場所を記録し、次の OS の再起動の後に消します（手で消すのは再起動の後に限る [文書: [INVARIANTS.md](../INVARIANTS.md) 12 章]）。

### 7.3 Stop の直後の `go`（実際の VS Code）

**確かめること**

1. 所有者が、現在のアダプタの `disconnecting` を読んだ後には、`go` を `proceed: true` で公開しない。
2. それより前に公開した `go` は取り消さず、通常の Stop の経路（lldb-dap がプログラムを終わらせ、ホストとガードが回収する）で終わる（既存の制限を保つ）。
3. 起動途中の取消（Stop。「ended in the editor」で 0、プログラムは動かない）、通常の Stop（実行の後。同じく 0）、atc からの終了（「ended from atc」）、失敗（Stop の前の起動の失敗など）を区別する。
4. Restart・異常終了・回収に回帰がない。

**場面**

| ID | 条件 | 操作 | 期待 |
| --- | --- | --- | --- |
| S-G（必須） | Developer mode 無効、隔離した実際の VS Code | 開始し、ダイアログの間に VS Code で Stop を押す。VS Code がホストを終わらせる（約 2 s）のを待ってから、期限の中で答える | 「the debug session ended in the editor」で 0。`go` は出ないか `proceed: false`。監視では、`disconnecting` の通知の消滅（所有者が読んで消す [文書: [DBG1_SPEC.md](DBG1_SPEC.md) 5 章]）が `launched` より前。プログラムは動かない。完全回収。次は成功 |
| S-H（必須） | 同上 | Stop の後に取り消す | 「ended in the editor」で 0（I-3）。完全回収 |
| S-R（必須） | Developer mode 有効、隔離した実際の VS Code | ドライバが、VS Code が `launch` を送ってから d ms 後に Stop を押す（d = 0・10・25・50・100・200・400、各 3 回） | 回ごとに、(i) Stop を先に読んだ（`go` がないか `proceed: false`、「started (process」がない）か、(ii) `go` が先だった（通常の Stop）かに分ける。どちらも「ended in the editor」で 0、完全回収、残りなし。`disconnecting` を読んだ後に `proceed: true` の `go` が現れた回が 1 つでもあれば失敗 |
| S-N | Developer mode 有効、隔離した実際の VS Code | 既存の `stop_in_the_window`（実行の後の Stop）と `interrupt_ends_the_session_in_the_window`（Ctrl+C） | 既存の期待どおり。区別の比較の基準にする |

- S-R では、VS Code が `launch` の応答の前に `terminate`・`disconnect` を送るかも記録します。DBG2_DESIGN.md 17.3 の「VS Code は `launch` の応答の後にしか `disconnect` しない」は、実際の VS Code では確かめていません [未確認]。送らないなら (i) の回は起きず、Stop はすべて `go` の後になります。その場合も期待は満たしますが、(i) は S-G・S-H でだけ確かめたことになります。
- 監視の分解能（約 2 ms）より近い前後は「判定できない」とし、`go` の中身（`proceed`）と CLI の出力で判断します。所有者は、1 回の見回り（20 ms）の中で通知を起動フックの記録より先に扱うので [文書: DBG2_DESIGN.md 17.3]、読んだ後に `proceed: true` が出れば、少なくとも見回り 1 回分遅れて現れるはずです。
- 回帰の確認: `vscode.py` の macOS の既定のチェック（ゾンビを残すものを除く）、`check.py` の既定のチェック、`node --test`、AGENTS.md の全体の検証。

### 7.4 日常の構成での確認（通常の VS Code）

Developer mode を有効に戻した後、承認を得て、利用者の通常の VS Code に導入スクリプトで入れて確かめます。

1. 新規の導入、`atc.executablePath` の設定、Workspace の根を開いたウィンドウでの開始、ブレークポイント・ステップ・変数・Restart・Stop・Ctrl+C。
2. デバッグ中にウィンドウを閉じる（「the editor was closed while the program was debugged」）。
3. 2 つのウィンドウ（Workspace の根と Contest）を開き、1 つだけが受け持つ。
4. 受け手がない場合（ウィンドウがない、別の Workspace、Restricted Mode）の案内。
5. 更新（スクリプトの再実行と再読み込み）、セッションがある間の更新の拒否、`--uninstall` と再導入。
6. 安定版の `atc --version` と TUI が変わらない。

回収未確認になる操作はしません（利用者の状態ディレクトリを止めないため）。

### 7.5 Windows（実機を使えるとき）

R3-1 は macOS だけの問題なので、Windows では行いません。Windows で個人利用を始める前に、次を行います（推奨。U-7）。

- 導入スクリプト（`code.cmd`、使用中の置き換えの拒否、`%LOCALAPPDATA%`）。
- 導入した製品のバイナリで、`vscode.py` の Windows の既定のチェック。DBG6 の「変更していない製品のバイナリでの Windows 実機の確認」も兼ねられる。
- S-R（GDB）と、既存の `gdb_stop_in_the_gap_of_a_restart`。
- 同じ機会に、DBG2 の T3-4（任意）。

> **追記（2026-12-21）**: Windows の正式な S-R の合格条件（判定不能の遅延だけの追加の試行、上限、各遅延と全体の条件）は、利用者が承認し、[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) 11.7 に記録しました。F-C1（d = 0 で約 10 秒）の扱いは同 11.8 です。macOS の正式な合格条件には、自動的には当てはめません。

> **追記（2026-12-23）**: 上の必須の 3 項目を、隔離した環境で行いました（[DBG3_C_WINDOWS_RESULTS.md](DBG3_C_WINDOWS_RESULTS.md)）。T3-4 は行っていません。同日の[独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md)で承認され、Windows での個人利用は条件付きで開始してよいと判断されました（その記録の 8 章）。利用者の判断は 18 章です。macOS の正式な検証の前には、`vscode.py` の修正（M-2・A-1）と、[プロセスの安全対策](DBG3_C_PROCESS_SAFETY_DESIGN.md)の M-1 が必須です。

### 7.6 この計画で行わないもの

ゾンビを残す 6 件、OS の再起動を前提にする確認、R3-4・O-1〜O-3・O-M1・C-8・J-3・J-4、Developer mode が無効な実機での DBG6 の網羅的な確認（R-A を除く）、GDB 18.1・GCC 16.2。

## 8. 実装するファイルと変更範囲（DBG3-B）

U-1〜U-5 を推奨どおりに決めた場合です。

| ファイル | 変更 |
| --- | --- |
| `tools/debugger-check/vsix.py`（新規） | `vscode.py` の `vsix` を移す。中身は変えない |
| `tools/debugger-check/install.py`（新規） | 3.2 の導入・更新・`--status`・`--uninstall` |
| `tools/debugger-check/install_check.py`（新規。DBG3-B で追加。12 章） | `install.py` の隔離した確認 |
| `tools/debugger-check/vscode.py` | `vsix` の読み込み先。`installed=True` の macOS の `cli.js`（G-8）。S-G・S-H（人がダイアログを操作する。名前を指定したときだけ動く）と S-R |
| `tools/debugger-check/check.py` | R-B・R-E・R-C・R-F・R-D・R-J（人がダイアログを操作する。名前を指定したときだけ動く） |
| `tools/debugger-check/common.py` | セッションのディレクトリの監視（出現と消滅の時刻、`go` の中身） |
| `tools/debugger-check/driver/extension.js` | 指定した要求の d ms 後に Stop を押す手順 |
| `tools/debugger-check/README.md` | 導入の手順と手動の確認 |
| `src/debugger/editor.rs` | G-2〜G-4 の文言と、そのテスト |
| `extensions/vscode/README.md` | 導入スクリプトによる導入・更新・戻し方。`extensionDevelopmentPath` は開発用として残す |
| 文書 | この文書の実装の記録、ロードマップ、内部文書の索引、ARCHITECTURE（道具の行）、エディタの案内に触れる仕様の記述 |

**変えないもの**: `session.rs`、`owner.rs`、`owner_windows.rs`、`platform/`、`adapter/`（起動フックを含む）、`bridge.rs`（ファイルの書式とプロトコルの版）、拡張機能の `lib/`・`extension.js`・`package.json`、Config・Doctor・`src/editor.rs`、INVARIANTS（契約は変わらない）。

**判断によって加わるもの**

| 判断 | 加わる変更 |
| --- | --- |
| U-3 の (b)（OpenEditor を DBG3-B で実装） | `types.rs`（`open_editor`、`PrepareStep::OpeningEditor`、畳み込み）、`owner.rs` の `prepare_at`（待ち）、`debugger/editor.rs`（`code` の発見と起動）、`cli.rs`・`commands/debugger.rs`（`--open-editor` と表示）、単体テスト、INVARIANTS 12 章（求められたときだけ新しいウィンドウを開き、既存のウィンドウを再利用しない） |
| U-4 の (b)（ビルドの照合） | 導入スクリプトが、同じビルドの識別子を atc（ビルド時の環境変数）と VSIX の `package.json` に入れる。拡張機能はそれを登録に加え、atc は `editor::check` で違いを見つけたら、再読み込みを案内して拒否する。識別子のない普通のビルドと、開発用の起動では照合しない。`bridge.rs` の登録に任意の項目を足す（プロトコルの版は変えない） |

**DBG3-B の検証**: `node --test`、`editor.rs` の単体テスト、導入スクリプトの隔離した実行（一時ディレクトリと隔離したプロファイルを使い、利用者の環境には入れない）、AGENTS.md の全体の検証、両 OS の CI。実際のダイアログと通常の VS Code での確認は DBG3-C で行います。

**規模の見込み**: U-3・U-4 で (a) を選べば、製品のコードの変更は文言だけで、道具が数百行です。1 回の実装と独立レビューで終えられる見込みです。

## 9. DBG3 の完了条件

1. DBG3-B を実装し、独立レビューで承認され、macOS の全体の検証と両 OS の CI が成功している。
2. macOS: 導入スクリプトで入れた拡張機能が、通常の VS Code（開発用でないウィンドウ）で受け持てる。更新・`--uninstall`・再導入ができ、安定版が変わらない（7.4）。
3. macOS: ロードマップの「複数ウィンドウ、受け手なし、エディタの終了、Restart の各場合が仕様どおり」を、実際の VS Code で確かめている（7.3 の回帰、7.4）。
4. macOS: R3-1 の必須の場面（R-B・R-E・R-C・R-F・R-D）を実際のダイアログで確かめ、期待どおりである。違えば、修正するかを利用者が判断している。Developer mode は元に戻っている。
5. macOS: Stop の直後の `go`（S-G・S-H・S-R）を、実際の VS Code で確かめている。
6. 1〜5 の後に、macOS での個人利用を始める。
7. Windows: 7.5 を済ませてから、Windows での個人利用を始める（U-7）。実機を使えない間は「macOS は完了、Windows は未実施」と記録する。
8. 記録（この文書、`DBG3_MACOS_RESULTS.md`、ロードマップ、索引）を更新している。

`REMOVES_AFTER_RESTART = false` は変えません。master への統合とリリースは行いません。

## 10. 利用者の判断が必要な事項

| 番号 | 事項 | 選択肢 | 推奨 |
| --- | --- | --- | --- |
| U-1 | 導入の方法 | (a) 導入スクリプト（3.2）。(b) `extensionDevelopmentPath` のまま。(c) 手作業の VSIX | (a) |
| U-2 | 開発版の名前と場所 | (a) `atc-dev` を専用のディレクトリに置く（3.4）。PATH は利用者が決める。(b) `atc` の名前で安定版より先に置き、安定版を置き換える | (a) |
| U-3 | OpenEditor | (a) DBG3-B は文言だけ。開く操作は DBG4 で 5.3 のとおり実装する。(b) DBG3-B で 5.3 を実装する（`--open-editor`）。(c) 作らない | (a)（**今は違う**: DBG4 では見送った。5.4） |
| U-4 | atc と拡張機能のビルドの照合 | (a) 照合しない（スクリプトの記録と再読み込みの案内で防ぐ）。(b) 8 章のビルドの照合を加える | (a)。更新の後の再読み込みを忘れやすいと分かったら (b) |
| U-5 | OpenEditor で開くもの（U-3 で (a)・(b) を選んだ場合） | (a) Contest のディレクトリ。(b) Workspace の根 | (a)（受け手として必要十分で、Windows の実体のパスの条件も満たしやすい） |
| U-6 | 実機の検証の実施 | DBG3-C で、Developer mode の無効化と再有効化（利用者が `sudo` で実行）、必要なら再ログイン、回収未確認になる場面の実施（隔離した状態に残り、再起動の後に消す）、通常の VS Code への導入を、それぞれ承認するか | 7 章の順序で実施する |
| U-7 | Windows での利用を始める条件 | (a) 7.5 を済ませてから始める。(b) macOS の検証だけで始める | (a)（Stop の直後の `go` を、Windows の GDB の経路では実際の VS Code で確かめていない） |
| U-8 | 日常に使うビルド | (a) release（CI と同じ設定）。(b) debug | (a) |

## 11. 承認と追加の条件（2026-12-18）

利用者が 2026-12-17 の版を確認し、次の判断と追加の条件を付けて承認しました。**この章は 1〜10 章に優先します。**

### 11.1 判断の結果

| 番号 | 回答 |
| --- | --- |
| U-1 | (a) Python の導入スクリプト |
| U-2 | (a) 専用のディレクトリの `atc-dev`。macOS は `~/.local/share/atc-dev/atc-dev`、Windows は `%LOCALAPPDATA%\atc-dev\atc-dev.exe` |
| U-3 | (a) DBG3-B では案内の文言だけ。OpenEditor の実装は DBG4（**今は違う**: DBG4 では見送った。5.4） |
| U-4 | (a) ビルドの照合の仕組みは作らない |
| U-5 | (a) Contest のディレクトリ |
| U-6 | 実機の検証の計画は承認。ただし、実際の環境の変更（Developer mode・再ログイン・再起動・通常の VS Code への導入）は、DBG3-C で別に承認を得る |
| U-7 | (a) Windows 実機で検証してから、Windows での個人利用を始める |
| U-8 | (a) release ビルド |

Config・Doctor・Service・ファイルのプロトコル・拡張機能の本体（`extensions/vscode` の `lib/`・`extension.js`・`package.json`）は変えません。

### 11.2 追加の条件

**導入スクリプト**: Python の標準ライブラリだけを使う。安定版の atc、PATH、シェルの設定、VS Code のユーザー設定を変えない。`atc.executablePath` の設定は利用者に案内する。

**更新とアンインストール**（実行中のセッションの途中で、所有者とアダプタホストのビルドが変わることを避ける）:

- 更新の前に、開発版の atc と VS Code を終了するよう案内する。更新の間に新しいデバッグを始めないことを、運用の条件とする。
- 既存のセッションの確認を保ち、読み取れない状態や回収未確認の状態では拒否する。ビルドなどの長い処理を終えた後、実際に変更する直前にも確かめる。
- 更新とアンインストールの同時の実行を防ぐ。
- 実行中の VS Code や atc を、スクリプトが勝手に終了させない。
- セッションの確認と置き換えの間の競合を、完全には排除できないことを明記する。個人用なので、製品に新しい排他の基盤は作らない。
- スクリプト自身の `--force` によるセッションの確認の回避は作らない（VS Code の CLI の、同じ版の入れ直しに要る `--force` は使ってよい）。
- 回収未確認の記録や状態ディレクトリを自動で消さない。

**導入の途中の失敗**:

- atc と VSIX の両方の導入が成功した場合だけ、正常な導入の完了として記録する。記録には、ビルドのコミット、作業ツリーの変更の有無、バイナリのハッシュ、拡張機能の版とプロトコルの版を含める。
- ビルドの失敗・VSIX の作成の失敗では、既存の導入を変えない。`code` コマンドが見つからなければ置き換えない。
- バイナリの置き換えの失敗と、拡張機能だけの導入の失敗を、それぞれ明示する。
- 既存の `installed.json` から、不完全な導入を正常と誤認しない。再実行で復旧できることを確かめる。
- 複雑なロールバックや自動更新の仕組みは作らない。ビルドや VSIX の作成の途中で作業ツリーを切り替えないことも、運用の条件とする。

**ファイルの保護**:

- 専用のディレクトリと対象のファイルの同一性を確かめる。シンボリックリンク・ジャンクションなどをたどって、意図しない場所を上書き・削除しない。
- 未知の既存のファイルを、無条件に上書きしない。アンインストールでは、自身が管理するファイルだけを消す。
- 安定版の atc とその設定、ほかの拡張機能に触れない。
- 状態ディレクトリを `atc debugger state` で求める場合は、そのコマンド自身によるディレクトリの作成と、スクリプトによる変更を区別して記録する。

**CLI と文書**: G-2〜G-4 に対応する（拡張機能がない場合の導入の案内、対応するウィンドウがない場合の案内、`code --new-window` での開き方、Restricted Mode の案内、プロトコルの版が違う場合の再導入と再読み込みの案内）。パスに空白などがあっても、表示するコマンドがそのまま使えることを確かめる。既存の判定と回収は変えない。

**実機検証の道具**: 7・8 章に従う。VSIX で入れた通常の VS Code を macOS でも確かめられるようにする。認証ダイアログを伴う確認は、明示的に指定した場合だけ動き、通常のテストでは動かない。観測の間隔より近い出来事、見落とした可能性のある記録、所有者が通知を認識した時点を確定できない場合は、判定不能とする。所有者の見回りの間隔（20 ms）だけを根拠に、出来事の前後を断定しない。製品に、検証のための待ち・計測・例外の経路を加えない。

**DBG3-B の検証**: 利用者の実際の環境ではなく、隔離した環境で行う。新規の導入、同じ版の更新、`--status`、`--uninstall` と再導入、実行中・回収未確認のセッションがある場合の拒否、導入の各段階の失敗、安定版の保護、リンクや未知のファイルの拒否、スクリプトの同時の実行、VSIX で入れた通常の VS Code からの代表的なデバッグの操作を確かめる。Windows 実機が要る確認は NOT RUN とする。

**対象外**: Developer mode の変更、実際の認証ダイアログの検証、再ログイン・OS の再起動、利用者の通常の VS Code への導入、ツールの追加の導入・更新、OpenEditor の実装、TUI の統合、Marketplace、master への merge・タグ・リリース、R3-4・O-1〜O-3・O-M1・C-8・J-3・J-4、ゾンビを残す 6 件。`REMOVES_AFTER_RESTART = false` は変えない。

### 11.3 開始時の確認（DBG3-B）

| 項目 | 結果 |
| --- | --- |
| HEAD | `7442e75aee0b4ab5d1b64670e14f961929e5e73d`。`origin/feat/interactive-debugger` と一致 |
| 作業ツリー | DBG3-A の文書だけが未コミット（`DBG3_DESIGN.md`、索引、ロードマップ） |
| CI | [Run 50076488509](https://github.com/toppoun/atc-rs/actions/runs/50076488509)（`7442e75` の push）を公開の GitHub API で 1 回だけ確かめた。完了・**失敗**。Validate release metadata と macOS は成功、**Windows x86_64 の Test の段階が失敗**（Format・Check・Clippy・拡張機能の `node --test` は成功）。ジョブのログは認証が要り、読めなかった（注記は「exit code 1」だけ）。`7442e75` は文書だけの変更で（テストが読む文書はない [コード]）、親の `bfc0edc` の Run 50072409729 は全ジョブ成功だったので、同じコードでの不安定なテストの失敗と見ている [推定]。**どのテストかは確かめていない。利用者がログを確かめる必要がある** |

## 12. DBG3-B の実装の記録（2026-12-18）

**状態**: 実装済み。独立レビュー R1 の必須の修正 X-1・X-2 は 2026-12-19 に直し（13・14 章）、Y-3 と Ctrl+C の扱いも直しました（15 章）。同日の限定の再レビュー R2 で承認され、コミットしました（16 章）。DBG3-C（実機の検証）と、利用者の環境への導入には進んでいません。

### 12.1 変えたファイル

| ファイル | 変更 |
| --- | --- |
| `tools/debugger-check/vsix.py`（新規） | `vscode.py` の `vsix` を移した。中身は変えていない |
| `tools/debugger-check/install.py`（新規） | 導入・更新・`--status`・`--uninstall`（12.2） |
| `tools/debugger-check/install_check.py`（新規。8 章の表になかったもの） | `install.py` の隔離した確認（12.5） |
| `src/debugger/editor.rs` | G-2〜G-4 の文言（12.3）と単体テスト 3 件。`NotRunning` に Contest のパスを持たせた（文言のためだけ。判定は変えていない） |
| `tools/debugger-check/check.py` | `editors_that_cannot_take_a_session` を新しい文言に合わせ、表示した `code --new-window` の行を `/bin/sh` に通して確かめる。R-B〜R-J の手動の確認（名前を指定したときだけ）。`--report` |
| `tools/debugger-check/vscode.py` | `vsix` の読み込み先。`installed=True` の macOS の `cli.js`（G-8）。`--installed`。S-R・S-G・S-H（名前を指定したときだけ）と `--delays` |
| `tools/debugger-check/common.py` | `SessionObserver`・`order`・`classify_stop`・`observation`・`programs_of`・`developer_mode`・`ask`。`Place.keep`（回収未確認のセッションのディレクトリを、OS の再起動まで残す） |
| `tools/debugger-check/driver/extension.js` | `stopAfter`（指定した要求の d ms 後に Stop を押す）。`launch` の応答も記録する |
| `tools/debugger-check/README.md`、`extensions/vscode/README.md` | 導入・更新・戻し方、名前を指定して動かす確認、F-1 |
| 文書 | 11 章とこの章、3.2 の `--force` の取り消し、8 章の表、[DEVELOPMENT_ROADMAP.md](DEVELOPMENT_ROADMAP.md)、[内部文書の索引](../README.md)、[ARCHITECTURE.md](../ARCHITECTURE.md)（デバッガの行）、[DBG1_SPEC.md](DBG1_SPEC.md) 11 章のエディタの行 |

**変えていないもの**: Config・Doctor・Service（`owner.rs`・`session.rs`・`types.rs` など）・ファイルのプロトコル（`bridge.rs`）・拡張機能の本体（`lib/`・`extension.js`・`package.json`）・`src/editor.rs`・INVARIANTS [実測: `git diff`]。

### 12.2 導入スクリプト（`install.py`）

**導入・更新の手順**

1. チェックアウトのコミットと `git status --porcelain` を読む。
2. 専用のディレクトリを確かめる（なければ 0700 で作る）。ロック（`install.lock` を `flock`、Windows は `msvcrt.locking`）を待たずに取り、取れなければ拒否する。ロックはプロセスが終われば外れる。
3. 記録（`installed.json`・`installing.json`）を読み、`atc-dev` があればその SHA-256 が記録にあることを確かめる。
4. `atc-dev` という名前のプログラムが動いていれば拒否する。macOS は `ps` の `ucomm`（プログラムのファイルの名前。第 1 引数に左右されない [実測]）、Windows は `tasklist`。
5. `atc-dev` があれば、それの `atc debugger state` で状態ディレクトリを聞き、`sessions/`・`requests/`・`partial/`・`live/`（macOS）に何かあれば拒否する。読めない、atc が使えないと答えた場合も拒否する。まだ `atc-dev` がなければ、9 で確かめる。
6. `code` を探して `--version` を確かめる（macOS は PATH、アプリの中。Windows は `Code.exe` と `cli.js` を `ELECTRON_RUN_AS_NODE` で直接起動し、`cmd.exe` を通さない）。
7. VSIX を一時ディレクトリに作る（`vsix.py`）。
8. `cargo build --release --locked --bin atc`。成果物のパスは cargo の JSON の出力から読む（`CARGO_TARGET_DIR` にも従う）。
9. **変える直前の再確認**: ディレクトリの同一性、チェックアウトが 1 と同じこと、`atc-dev` が 3 と同じこと、動いているプログラム、新しいビルドの `atc debugger state` での状態ディレクトリ、atc と拡張機能のプロトコルの一致。
10. `installing.json` を書く（段階、コミット、`atc-dev` が持ちうる SHA-256、VS Code のプロファイル）。
11. `atc-dev.new` に複写し（`O_EXCL`・`O_NOFOLLOW`・`fsync`・ハッシュの照合）、`os.replace` で置き換える。動いているプロセスは古いファイルを使い続ける。失敗したら `atc-dev.new` を消し、`installing.json` を実行の初めの状態に戻し（あれば読んだ内容を書き戻し、なければ消す）、元の `atc-dev` は変わっていないと表示する。前の実行が終わっていなかった場合、その印だけが今の `atc-dev` のハッシュを持つため（独立レビュー R1 の X-1、14 章）。戻せなかった場合は、この実行の印（今の `atc-dev` のハッシュも持つ）が残り、そう表示する。
12. `code --install-extension <VSIX> --force` で入れ、一覧で版を確かめる。失敗したら「`atc-dev` は置き換えた。拡張機能は入らなかった。導入は終わっていない。もう一度実行すれば直る」と表示する（`installing.json` が残る）。
13. `installed.json` を書き（一時ファイルと置き換え）、`installing.json` を消す。
14. 次にすることを表示する: `atc.executablePath` の値（JSON の文字列）、すべてのウィンドウの再読み込み、端末からの実行の仕方（シェルの引用付き）。

途中で止まったときは、標準エラーに「この実行が変えたこと」を並べます。

**記録**: `installed.json` は、atc と拡張機能の両方を入れたときだけ書きます。コミット、変更の有無と一覧（最大 100 行）、`atc-dev` の SHA-256・版・プロトコル、拡張機能の版・プロトコル・VSIX の SHA-256、VS Code の版とプロファイル、状態ディレクトリ（12.2 の下）を含みます。`installing.json` があれば、`--status` は `installed.json` があっても「NOT COMPLETE」とし、再実行を案内します。

**状態ディレクトリの作成**: `atc debugger state` は、ほかのデバッガのコマンドと同じく、足りない部分を作ります（既存の動作。U-6 の環境の変更ではない）。スクリプトは、呼ぶ前に `src/paths.rs` の規則（macOS は `$XDG_STATE_HOME` か `~/.local/state`、Windows は `%LOCALAPPDATA%`）で予想した場所があったかを読むだけで、atc が答えた場所と同じなら「今 atc が作った」か「前からあった」を表示し、`installed.json` の `stateDirectory.madeByAtcNow` に残します。場所が違えば「分からない」とします。スクリプト自身は状態ディレクトリに何も書かず、何も消しません。

**ファイルの保護**: 専用のディレクトリは、リンク・ジャンクション（Windows の再解析ポイント）・ディレクトリでないもの・ほかの利用者のもの・ほかの利用者が書けるもの（macOS）なら拒否します。中にスクリプトが作る名前（`atc-dev`・`atc-dev.new`・`installed.json`・`installing.json`・それぞれの `.tmp`・`install.lock`）以外があれば拒否します（`.DS_Store` は無視し、触れない）。変える前に毎回、同じディレクトリ（`st_dev`・`st_ino`）であることを確かめます。ファイルは `lstat` で通常のファイルであることを確かめてから扱い、開くときは `O_NOFOLLOW`、作るときは `O_EXCL` です。記録にない `atc-dev` は、上書きも削除もせずに拒否します。親のディレクトリ（`~/.local/share` など）は利用者の構成としてそのまま使い、作ったものは消しません。

**完全には排除しない競合**: 9 の最後の確認と 11 の置き換えの間に始まったデバッグセッション（または `atc-dev`）は防げません。macOS では、動いているプロセスは古いファイルを使い続けるので、所有者が古く、ホストが新しいビルドになりえます。プロトコルが同じなら、それは照合されません（U-4）。更新の前に `atc-dev` と VS Code を終わらせ、更新の間にデバッグを始めないことを運用の条件とし、スクリプトの最初の表示と README で案内します。製品に排他の仕組みは加えていません。

**しないこと**: スクリプト自身の `--force`（セッションの確認の回避）。プロセスを終わらせること。回収未確認の記録と状態ディレクトリを消すこと。安定版の atc・PATH・シェル・VS Code の設定・ほかの拡張機能に書くこと。ロールバック・自動更新。

**`--status`**: ファイルを作らず、書きません。ほかの実行がロックを持っているかを確かめるため、既存のロックのファイルを開き、待たずにロックを取れるかを試し、取れたらすぐに外します（持たれていれば、そう表示します。この一瞬に始めた導入・削除は「another install.py works on」で拒否され、もう一度実行すれば済みます。独立レビュー R1 の Y-4 で直した説明）。記録、`atc-dev` の SHA-256 と記録の一致、VS Code の一覧の版、今のチェックアウトのコミットを表示し、問題があれば「NOT COMPLETE」で 1 を返します。

**`--uninstall`**: 導入と同じ確認（ロック、記録、`atc-dev` の同一性、動いているプログラム、セッション）の後、拡張機能（記録があり、一覧にあるときだけ）、`atc-dev`、記録、ロックを消し、空になったディレクトリを消します。状態ディレクトリと `atc.executablePath` は残し、消してよい条件を表示します。`atc-dev` がなく、記録（`installed.json` か `installing.json`）があり、拡張機能が一覧にある場合は、何も変える前に拒否します。`atc-dev` も拡張機能もなく、記録やロックだけが残っている場合は、それらを消します（15.1）。

**隔離のための引数**: `--directory`・`--code`・`--extensions-dir`・`--user-data-dir`。前回の `--extensions-dir`・`--user-data-dir` は記録に残し、省略したときはそれを使います（違う値を与えると拒否）。`--extensions-dir` で入れた拡張機能は、atc の `is_installed`（`~/.vscode/extensions`）からは見えません。確認のための引数で、利用者は使いません。

### 12.3 CLI の案内（G-2〜G-4）

`EditorUnavailable` の判定は変えず、文言だけを変えました（[editor.rs](../../../src/debugger/editor.rs)）。

| 場合 | 案内 |
| --- | --- |
| 未導入 | 公開していないこと。リポジトリの根で `python3 -B tools/debugger-check/install.py`（Windows は `python -B tools\debugger-check\install.py`）を実行し、表示に従って `atc.executablePath` を設定して、その atc で実行し直すこと |
| 未起動・別の Workspace | Contest（またはそれを含むフォルダ）を VS Code で開くこと。例として `code --new-window <Contest>`。拡張機能は Restricted Mode で動かないので、フォルダを信頼すること。導入・更新の前から開いていたウィンドウは Developer: Reload Window が要ること。Windows の未起動では、従来どおり `atc.executablePath` の案内（`atc-dev.exe` の場所を例示） |
| 版の不一致 | 同じリポジトリから `install.py` で両方を入れ直し、すべてのウィンドウを再読み込みすること |

表示するパスは、macOS では POSIX のシェルの単一引用符（必要なときだけ。`'` は `'"'"'`）、Windows では二重引用符（`$`・`` ` ``・`%` を含むときは PowerShell の単一引用符）で囲みます。単体テストで、空白・日本語・`'`・`"`・`$`・`` ` ``・`\`・`*` を含むパスと空の文字列が `/bin/sh` で 1 つの引数に戻ることを確かめ、`check.py` で実際の atc の表示した行を `/bin/sh` に通して Contest のパス（空白と日本語を含む）に戻ることを確かめました。Windows の引用は文字列の単体テストだけで、PowerShell・コマンドプロンプトでは試していません。

### 12.4 実機の検証の道具

- **名前を指定したときだけ動くもの**: `vscode.py` の `stop_right_after_the_launch`（S-R）・`stop_while_macos_asks_then_answer`（S-G）・`stop_while_macos_asks_then_cancel`（S-H）と、`check.py` の `r_b_…`〜`r_j_…`（R-B・R-E・R-C・R-F・R-D・R-J）。既定の実行にも `--all` にも入りません。認証ダイアログを使うもの（S-G・S-H・R-*）は、Developer mode が有効なら何も始めずに拒否します。人の操作は端末で尋ねます。
- **観測**: `SessionObserver` は、セッションのディレクトリ・`gen/`・`status/` を外から約 2 ms ごとに見て、各ファイルの出現と消滅を「出来事を見なかった最後の観測の開始から、見た最初の観測の終わりまで」の区間で、中身と一緒に残します。`order` は区間が重なれば順序を決めません。所有者は通知を読んで消してから起動フックの記録を扱う（[bridge.rs](../../../src/debugger/bridge.rs) の `NoticeReader`、DBG2_DESIGN.md 17.3）ので、`classify_stop` は `disconnecting` の消滅を所有者が Stop を知った遅くともの時点とし、`proceed: true` の `go` がそれより確かに後なら違反、確かに前なら「go が先」、区間が重なる・中身を読めなかった通知がある・`disconnecting` を見なかった場合は「判定不能」とします。20 ms の見回りの間隔だけで前後を決めることはしません。
- **記録**: `observation` は、出力・終了コード・時間・ファイルの区間（開始からの ms）・判定・動いているプロセス・ゾンビ・セッションの `program/` を実行ファイルとするプロセス（`ps` の全体から。観察だけで、回収の証明には使わない）を残します（`--report`）。
- **回収未確認**: R-C・R-F は、Place のディレクトリを OS の再起動まで残し、場所を表示します（INVARIANTS.md 12 章）。
- **7.2 からの変更**: R-E・R-F の「the debugger was still starting the program; …」は、所有者が起動の期限の中で終わる場合だけ出ます（`owner.rs` の `late_host_limit`）。7.2 の表は「表示する」としましたが、確認の条件にはせず、記録だけにしました。R-J は F-1 のため、始める前に確かめます。
- `vscode.py --installed`: 各ウィンドウの隔離したプロファイルに、拡張機能とドライバを VSIX で入れます（macOS の `cli.js` の場所を直した。G-8）。

### 12.5 検証の結果（DBG3-B、macOS、隔離した環境）

利用者の実際の環境ではなく、一時ディレクトリの状態ディレクトリ・`atc-dev` のディレクトリ・VS Code のプロファイル（`--extensions-dir`・`--user-data-dir`）・ビルドのディレクトリで行いました。VS Code 1.142.0、Developer mode は有効のまま。

| 確認 | 結果 |
| --- | --- |
| `install_check.py`（6 件と、利用者の環境の前後の比較） | **7/7 成功**。`install_update_status_and_uninstall`（新規の導入、`--status`、同じ版の更新（`atc-dev` は新しいファイルに置き換わる。拡張機能のディレクトリは 1 つ）、記録のプロファイルでの `--uninstall`、再導入）。`sessions_stop_an_update_and_a_removal`（動いている `atc-dev` のセッション、別の名前の atc のセッション、回収未確認の記録（消さずに残る）、読めない状態ディレクトリ、リンクにした状態ディレクトリ。導入と削除の両方が拒否し、何も変えない）。`changes_during_the_build_are_seen_before_anything_is_changed`（ビルドの間に現れたセッションとチェックアウトの変更を、変える直前に見つける。初回の導入でも）。`failures_leave_the_install_as_it_was`（`code` がない、VSIX が作れない、ビルドの失敗、プロトコルの不一致、置き換えの失敗では何も変わらない。拡張機能だけの失敗と記録の書き込みの失敗では、変えたことを表示し、`--status` が NOT COMPLETE、再実行で完了する。初回のビルドの失敗の後は `--uninstall` でディレクトリが消える）。`links_and_files_of_others_are_left_alone`（ディレクトリのリンク、`atc-dev` のリンク、記録にない `atc-dev`、知らないファイル、ほかの利用者が書けるディレクトリ、壊れた記録、記録のリンク、導入の後に変えられた `atc-dev`。外のファイルは変わらない）。`one_run_at_a_time`（ロックを持たれている間と、もう 1 つの実行がビルドしている間は、導入も削除も拒否）。`the_users_environment_is_unchanged`（PATH の各 `atc`、シェルの設定ファイル、VS Code のユーザー設定と拡張機能の一覧、`~/.local/share/atc-dev`・`~/.local/state/atc`・`~/.config/atc` の一覧、PATH が前後で同じ） |
| 手で行った隔離した導入（このチェックアウト）→ 同じ版の更新（記録のプロファイルを使う）→ `vscode.py --installed --atc <導入した atc-dev>` の代表 7 件 → `--uninstall` | **7/7 成功**（`debug_in_the_window`・`restart_in_the_window`・`stop_in_the_window`・`interrupt_ends_the_session_in_the_window`・`the_window_is_closed`・`the_extension_host_is_killed`・`refusals_reach_the_terminal`）。VSIX で入れた通常の Extension Host での、ブレークポイント・ステップ・変数・Restart・Stop・Ctrl+C・ウィンドウを閉じる・Extension Host の終了・拒否の表示。利用者の `~/.vscode/extensions` に拡張機能は入っていない |
| `vscode.py` の既定（開発用の読み込み。ゾンビを残す 1 件を除く） | **13/13 成功** |
| `check.py` の既定（ゾンビを残す 5 件を除く。新しい文言と `code --new-window` の行の確認を含む） | **51/51 成功**、ゾンビ 0 |
| S-R の試行（`--delays 0,50,200 --rounds 1`） | 成功。3 回とも「Stop が先」（12.6 F-2） |
| 手動の確認の拒否（Developer mode が有効） | `r_b_…`・`r_d_…`・`stop_while_macos_asks_then_cancel` が、何も始めずに拒否 |
| 手動の確認の流れの模擬（作業ツリーの外の一時的なスクリプト。フックの作成を 8 秒遅らせ、人の答えを自動にする） | R-D・R-E は成功（`go` は `proceed: false`、プログラムは動かず、完全回収、次の開始は成功）。R-J は F-1 で止まった（12.6） |
| `editor.rs` の単体テスト | 6/6 成功（新規 3 件を含む） |
| 拡張機能の `node --test` | 44 成功、6 件は Windows だけのもので省略（変更なし） |
| AGENTS.md の検証 | すべて成功。`cargo fmt --all -- --check`、`cargo check --locked --all-features`、`cargo clippy --locked --all-targets --all-features`（警告は `watch_tui.rs`・`stress.rs`・`workspace.rs`・`settings_store.rs`・`tui/view.rs` などの以前からのものだけで、`editor.rs` にはない）、`cargo test --locked --all-features --no-fail-fast`（隔離した TMPDIR。2,760 成功・0 失敗・18 無視）、`git diff --check` |
| CI | 未実行（push していない） |

**NOT RUN**

- Windows のすべて: `install.py`（`code.cmd` の解決、`tasklist`、`msvcrt.locking`、使用中の `atc-dev.exe` の置き換えの失敗、再解析ポイントの検出、`%LOCALAPPDATA%`）、`editor.rs` の Windows の引用と文言（単体テストは CI で動く）、`vscode.py --installed` の Windows。U-7 のとおり、Windows で個人利用を始める前に行う。
- 実際の認証ダイアログを使う確認（R-B・R-E・R-C・R-F・R-D・R-J・S-G・S-H）と S-R の全体: DBG3-C。
- 模擬の R-B・R-C・R-F（取消は模擬できない。R-C・R-F は回収未確認のディレクトリを再起動まで残すため行わなかった）と、S-G・S-H の模擬。
- 利用者の通常の VS Code への導入（7.4）: DBG3-C で承認を得てから。
- ゾンビを残す 6 件、R3-4、O-1〜O-3、O-M1、C-8、J-3、J-4。

### 12.6 見つかったこと

**F-1（製品の不具合の候補。重要）**: atc（所有者）が終わった後に LLDB がプログラムを作ると、`posix_spawn` がカーネルの中で止まり続けます。

- 起きたこと: 手動の確認の道具の模擬（リポジトリの外の一時的なスクリプト。起動フックの `create` の直前に 8 秒の待ちを入れ、人の答えを自動にした）で R-J を動かしたところ、3 回目の Ctrl+C で CLI が 130 で終わった後、約 8 秒で lldb-dap の主スレッドが `posix_spawn`（`Host::LaunchProcess`。フックの `SBTarget.Launch` から）に入ったまま 13 分以上戻りませんでした [実測: `sample`]。アダプタホストは期限の後の `end_group`（[host.rs](../../../src/debugger/platform/macos/host.rs) の `kill(-pgid, SIGKILL)`）の中で `U` 状態のまま止まり、すべてのプロセスを一覧する `ps`（引数を読まない形も）が戻らなくなりました（1 つのプロセスを指定する `ps -p` と `pgrep` は戻った）[実測]。lldb-dap に SIGKILL を送ると、`posix_spawn` が戻り、ホストの `kill`・`ps`・確認の道具が続き、何も残りませんでした（ホストは「the debugger ended while it was starting the program」で回収未確認にし、次の開始は拒否された。隔離した一時ディレクトリは道具が消した。その後の `ps` でプロセスの残りがないことを確かめた）[実測]。
- 原因（確かめたもの）: フックはプログラムの標準出力・標準エラーをセッションの FIFO（`io/<n>.out`・`io/<n>.err`）にして作ります。読み手（所有者）がいない FIFO を書き込みで開く `posix_spawn` のファイルの操作は、読み手が現れるまで戻りません。作業ツリーの外の小さな実験で、`posix_spawn` が FIFO の読み手を開くまで戻らず、開くとすぐに戻ることを確かめました [実測]。`kill` と `ps` は、作られている途中のプロセスを待つので止まったと見ています [推定]。
- 実際に起きる条件: 所有者が終わってから、フックがプログラムを作るまでの間。通常は数 ms ですが、3 回目の Ctrl+C や atc の強制終了がちょうどそこに入ると起きえます [推定]。実際の認証ダイアログは、プログラムを作った後のアタッチで出るので、R-J の手順そのものでは起きにくいと見ています [推定。未確認]。
- 影響: その Mac の `ps`・アクティビティモニタなどのプロセスの一覧と、ホストの終了が、lldb-dap が終わるまで止まります。ホストは `U` 状態で、SIGKILL も届きません。lldb-dap を終わらせれば戻ります。
- 扱い: DBG3-B の範囲（製品を変えない）では直していません。直し方の候補（ホストが FIFO の読み手を持ち続ける、フックが所有者の生存を確かめてから作る、など）と、DBG3-C の前に直すかどうかは利用者の判断です（12.8）。それまでは R-J を実機で行わないことを勧めます。
- 回帰かどうか（独立レビュー R1 で確かめた）: **DBG3-B の回帰ではなく、DBG1-M（`00dfd4a`）からある製品の問題です。** DBG3-B が変えた製品のコードは `editor.rs` の文言だけで、FIFO を開く作成（`AddOpenFileAction`）、`SHARED.creating` の中での作成、3 回目の Ctrl+C の `exit(130)` は `00dfd4a` からあります。DBG2 の案 W と I-2 は隙間を狭めるだけです（[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md) 6 章）。
- 利用者の判断（2026-12-18）: F-1 は**個人利用の開始の前の必須の対応**とし、DBG3-B とは別に扱います。R-J は実行しません。同じ危険な実験の繰り返しも行いません。

**F-2（道具の試行での観察）**: S-R の試行（d = 0・50・200 ms、各 1 回）で、実際の VS Code 1.142.0 は、Stop を押すとすぐに `disconnect` を送り、`launch` の応答はその後でした（3 回とも）[実測]。DBG2_DESIGN.md 17.3 の「VS Code は `launch` の応答の後にしか `disconnect` しない」[未確認] とは違います。3 回とも所有者が先に Stop を読み、`go` は出ないか `proceed: false` で、プログラムは動かず、「ended in the editor」・0・完全回収でした。200 ms の回では、`disconnecting` の消滅（約 745 ms）、`launched`（約 1155 ms）、`proceed: false` の `go`（約 1168 ms）の順でした。DBG3-C の S-R で、回数を増やして確かめます。

**F-3（CI）**: 11.3 のとおり、`7442e75` の CI は Windows の Test の段階で失敗しています。その後、利用者がログを確かめました。本体のテストは 2,795 件成功、3 件失敗、52 件無視で、失敗はどれもデバッガの外のテストです（`commands::user_input_run::tests::cpp_compiles_and_runs_without_loading_or_judging_samples` が `CompileTimedOut`、`tui::global_home::tests::cookie_symlink_is_rejected_without_exposing_or_opening_the_target` の Status `Invalid` の描画、`tui::global_home::tests::global_home_production_loop_keeps_authentication_paste_out_of_path_input` の `REVEL_SESSION` のマスク表示）。後の 2 件は以前にも不安定さが報告されていますが、3 件すべてをテストに固有の問題とは断定しません。今回は直さず、DBG2 の完了の判定も取り消しません（[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md) 8 章）。

### 12.7 残る制限

- 12.2 の競合（最後の確認の後に始まったセッション）。
- 動いているプログラムの確認は名前（`atc-dev`）によります。別の名前に変えた複製や、別の `--directory` の `atc-dev` も同じに扱います。VS Code の拡張機能がその瞬間に動かす `atc-dev`（要求の確認、Windows の起動時の `state`）でも拒否します（もう一度実行すれば済む）。
- Windows の `install.py`（`code.cmd` の解決、`tasklist`、`msvcrt.locking`、使用中の置き換えの失敗、再解析ポイントの検出）は試していません。
- 道具は `ps` を使うので、F-1 の状態では道具も止まります。
- 既定以外の VS Code のプロファイル、Settings Sync、Insiders は扱いません（3.5）。
- `--uninstall` の後、VS Code は拡張機能を一覧（`extensions.json`）から外しますが、ディレクトリは次に VS Code が起動するまで残ります [実測]。その間、atc の `is_installed`（ディレクトリの名前で見る）は「導入済み・未起動」の案内を出します。スクリプトはそのディレクトリを消しません（VS Code が管理するため）。

### 12.8 利用者の判断が必要な事項

1. F-1 の扱い。DBG3-C の前に製品で直すか（範囲と方法）、DBG3-C から R-J を外すか。→ 2026-12-18 に、個人利用の開始の前の必須の対応とし、DBG3-B とは別に扱うと決まった（直し方と時期は未定）。
2. `7442e75` の CI の Windows の Test の失敗の確認（ログ）。→ 利用者が確かめた（12.6 の F-3）。
3. DBG3-C の環境の変更（Developer mode の無効化と再有効化、再ログイン、通常の VS Code への導入）の承認。

## 13. DBG3-B の独立レビュー R1（2026-12-18）

詳細は [DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md) です。

| 項目 | 結果 |
| --- | --- |
| 総合 | **必須の修正が 2 件**（X-1・X-2）。製品のコードには必須の修正はない。指示に従い止めた。コミット・push はしていない |
| X-1（`install.py`） | 終わっていない導入（`installing.json` が残っている）からの更新で、`atc-dev` の置き換えが失敗すると、失敗の処理が印を消す。印だけが持っていた今の `atc-dev` のハッシュが失われ、スクリプト自身が置いた `atc-dev` を「記録にない」として拒否し、再実行で復旧できない（安全側だが 11.2 の「再実行で復旧できる」に反する）。修正案: 印を消さずに、実行の初めに読んだ印を書き戻す（印がなかったときだけ消す）。`--status` の「atc-dev is missing」の誤りも直す。隔離したコピーで再現し、修正案で直ることを確かめた |
| X-2（`vscode.py`） | S-G が、次の開始の前に回収未確認の場所を残す印（`place.keep`）を外す。次の開始が回収未確認になると場所を消す。修正案: 印を外すのを、S-G は次の開始の確認の後、S-H は戻った後に移す |
| 推奨 | Y-1: F-1 の状態では `ps` の一覧が戻らず、`common.py` の `processes()`（期限なし。既存のコード）と片づけが止まる。DBG3-C の前に、一覧を待たずに見捨てられる形にすることを推奨 |
| 任意 | Y-2〜Y-9（ロックのファイルの削除の隙間、`atc-dev` がない場合の削除、`--status` の一瞬のロック、`go` を観測しなかった場合の扱いと README、予期しない回収未確認の扱い、`git status` の索引、欠けた記録の例外、Windows の引用の未確認の場合） |
| F-1 | DBG3-B の回帰ではない（12.6）。個人利用の開始の前の必須の対応として別に扱う |
| F-2 | 実際の VS Code 1.142.0 は `launch` の応答の前に `disconnect` を送った（3 回とも）。DBG2_DESIGN.md 17.3 の推定を、今後の検証の前提にしない（17.3 に注記） |
| CI | 12.6 の F-3 |
| 検証 | fmt・check・clippy・diff check、`editor.rs` の単体テスト 6/6、`check.py editors_that_cannot_take_a_session`、`install_check.py` 7/7、変異 4 件すべて検出、`classify_stop` の合成の試験、VSIX で入れた隔離した環境での代表的な確認（レビューの記録の 12 章） |

次は、X-1・X-2 を直し（利用者の指示があってから）、限定の再レビューを受けることです。F-1 が残っているため、DBG3 全体と個人利用の開始は承認されていません。

## 14. 独立レビュー R1 の指摘への対応（2026-12-19）

**状態**: 必須の修正 X-1・X-2 と、文書の修正 Y-4・Y-5 を行いました。未コミットです。限定の再レビュー R2 を待っています。13 章と [DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md) の判定と検証の結果は、当時のまま残しています。製品のコード（Rust・Service・拡張機能の本体）は変えていません。Y-1・Y-6 は F-1 と一緒に後で検討し、Y-2・Y-7・Y-8 は今回は変えず、Y-9 は Windows 実機での確認の項目のままです。

### 14.1 X-1: 終わっていない導入の後の、置き換えの失敗（`install.py`）

- `atc-dev` の置き換え（`put_atc`）が失敗したら、新しい `put_back` が、`atc-dev.new` を消し、`installing.json` を実行の初めに読んだ状態に戻します。印があれば読んだ内容を書き戻し（スクリプトは同じ形で書くので、同じバイト列になる）、なければ消します。R1 の 9.1 の修正案と同じ考え方です。`put_atc` の最後の操作は `os.replace` で、これは置き換えたか、何もしなかったかのどちらかなので、失敗の後の `atc-dev` は、初めに読んだ記録が名指すもののままです。
- 書き戻し（または削除）そのものが失敗した場合は、この実行の印を残します。この印は、置こうとしたビルドと、今の `atc-dev`（初めに記録で認めたもの）の両方のハッシュを持つので、今の `atc-dev` をスクリプトのものと認める記録は失われません。そのときは「What this run changed before it stopped」に「left the mark of this run … it names the atc-dev that is there as well」を表示します。変えたものの一覧から印を外すのは、戻せた後だけです（戻す途中で中断されても、印を書いたことは表示される）。元の印の内容を持つ `installing.json.tmp` が残ることがありますが、`MANAGED` の名前で、次の実行の書き込みか `--uninstall` が消します。
- 記録にないファイルの保護は変えていません。認めるハッシュは、今までどおり `installed.json` と `installing.json` にあるものだけです。この実行の印に入るのは、置こうとしたビルドと、初めに記録で認めた `atc-dev` のハッシュだけです。
- `--status`: `atc-dev` があっても記録にない（`installed_atc` が拒否した）場合は、「atc-dev is missing」を加えません。同じ原因で、記録も印もなく、記録にない `atc-dev` だけがある場合に「nothing installed」と 0 を返していたので、拒否の理由と NOT COMPLETE・1 を返すようにしました（DBG3-B からの誤り）。

### 14.2 X-2: S-G・S-H の場所の保持（`vscode.py`）

- `stop_while_macos_asks` は `place.keep` を外しません。S-H は、`stop_while_macos_asks` のすべての確認が通って戻った後に外します。S-G は、次の開始（`place.start("A")`）の終了コードと表示、その後の `ended(place, editor)` がすべて通った後に外します。
- それまでに例外・期限切れ・回収未確認・Ctrl+C があれば `keep` のままで、`Place.close` は場所を消さずに「kept until the system restarts: …」と表示します（INVARIANTS.md 12 章）。

### 14.3 Y-4・Y-5（文書だけ）

- **Y-4**: 12.2 の `--status` の説明を、実際の動作（既存のロックのファイルを開き、待たずにロックを取れるかを試し、すぐに外す。その一瞬に始めた導入・削除は拒否される）に合わせました。`install.py` は変えていません。
- **Y-5**: [tools/debugger-check/README.md](../../../tools/debugger-check/README.md) の観測の説明を、`classify_stop` の実際の判定に合わせました。`proceed: true` の `go` と `disconnecting` の消滅の区間が重なれば判定不能です。2 回の観測の間に現れて消えた通知は見落とされることがあり、`disconnecting` を見なかった場合の `proceed: true` の `go` も判定不能です。一度も見なかった `go` は「なし」（Stop が先）と数えますが、atc は `go` をセッションのディレクトリと一緒にしか消さず（`bridge.rs` が消すのは通知だけ）、Stop が先の回は、CLI が「started (process」を出さず、プログラムの出力もないことを合わせて確かめます。`common.py` は変えていません。

### 14.4 Y-3 の再確認（実装はしない）

**結論**: 11.2 の条件に字義どおり合わせるには、変更が必要です（小さい）。安全上の実害は小さいと見ています。直すかどうかは利用者の判断です。

- 11.2 の「既存のセッションの確認を保ち、読み取れない状態や回収未確認の状態では拒否する」は、更新とアンインストールの両方の条件です。`atc-dev` がなく、記録（`installed.json` か `installing.json`）がある場合、`--uninstall` は `atc debugger state` を呼べず、状態ディレクトリを読まないまま、拡張機能（一覧にあれば）・記録・ロック・ディレクトリを消します（「no atc-dev is installed: the state of the debugger was not checked」と表示する）[コード: `uninstall`]。これは「読み取れない状態では拒否する」に合いません。
- 実害が小さい理由:
  - 動いている `atc-dev`（ファイルを消した後も動き続けるものを含む。macOS の `ucomm` は実行の時の名前）は、名前の確認（`refuse_running`）で拒否されます。
  - 状態ディレクトリと回収未確認の記録には触れません。
  - 消すのは拡張機能の登録で、動いているウィンドウの拡張機能は再読み込みまで動き続けます（12.7）。
  - `atc-dev` がないので、所有者とホストのビルドがずれることはありません。
  - 見落とすのは、ほかの名前の atc（開発中の `target/` の atc など）のセッションだけです。安定版の atc にはデバッガが入っていません（master への統合と配布は延期）。
- **最小の修正案**:
  - `uninstall` で、`atc-dev` がなく（`earlier` が `None`）、記録か印があり、拡張機能が一覧にある場合は、何も変える前に拒否します。
  - 案内は「`install.py` で `atc-dev` を戻してから `--uninstall` する。または VS Code を終わらせてから、自分で `code --uninstall-extension toppoun.atc-debugger` を実行する」です。
  - 拡張機能が一覧にない場合（記録・ロックだけ）は、セッションに関わる変更がないので、今のまま消します。
  - テストは、`links_and_files_of_others_are_left_alone` の最後（`atc-dev` を消した後の `--uninstall`）を「拒否し、何も変えない」（`unchanged_by`）に変え、再導入の後の `--uninstall` で消えることを確かめます。
  - 変更は `install.py` の数行とテストの数行です。予想した状態ディレクトリ（`expected_state`）を直接読む方法もありますが、atc 自身の答えではないので、11.2 の確認としては弱く、勧めません。
- 時期は、Y-1・Y-6（F-1 と一緒に検討）と同じ機会を推奨します。

### 14.5 回帰テスト

**`install_check.py` の `an_update_after_one_that_did_not_end`（新規。X-1）**

1. 初回の導入で置き換えが失敗する（`atc-dev.new` をディレクトリにしておく）。印は残らず、変えたものの表示もない。
2. 通常の導入（D1）。
3. ソースを変えた別のビルド（D2。`src/commands/debugger.rs` の表示の文字列を変える）で、拡張機能の導入だけが失敗する。`atc-dev` は D2、`installed.json` は D1、印は D1・D2 を持つ。
4. 続く更新で置き換えが失敗する。印は失敗の前と同じバイト列で、ほかのファイルと拡張機能は変わらず、変えたものの表示もない。
5. `--status` は「an install has not ended (installing the extension」と「atc-dev is not the one in installed.json」で NOT COMPLETE・1 を返し、「is not the file that install.py put there」「atc-dev is missing」は出さない。
6. 再実行で完了する（D2）。
7. チェックアウトのビルド（D1 と同じソース）で拡張機能だけが失敗した後、置き換えと印の書き戻しの両方が失敗する（模擬。`FAILING_REPLACE` が、Windows で使用中のファイルのように `os.replace` を失敗させる）。この実行の印（`replacing atc-dev`。今の `atc-dev` のハッシュを含む）が残り、そう表示し、`atc-dev`（同じ inode）と `installed.json` は変わらない。`--status` は NOT COMPLETE で、誤った理由を出さない。再実行で完了し、ディレクトリは `atc-dev`・`install.lock`・`installed.json` だけになり、`--uninstall` で消える。

**`install_check.py` の `links_and_files_of_others_are_left_alone`（確認を追加）**: 記録も印もなく、記録にない `atc-dev` だけがある場合の `--status` が、拒否の理由と NOT COMPLETE・1 を返す（「nothing installed」ではない）。導入の後に変えられた `atc-dev` の `--status` に「atc-dev is missing」が出ない。

**既存のケース**: 完全な導入からの置き換えの失敗（`failures_leave_the_install_as_it_was`。印は残らず、何も変わらない）、初回のビルドの失敗、利用者が変えた・記録にないファイルの拒否は、そのまま残しています。

**`keep_check.py`（新規。X-2）**: S-G・S-H を、`vscode.py` の実行の仕組み（`main`）と実際の `Place`（一時ディレクトリ）で動かします。Developer mode、ダイアログと人の答え、ウィンドウ、`atc debugger start`、観測、`ended` は代わりのものにして、1 か所ずつ失敗させます（13 通り）。実際の認証ダイアログ・VS Code・セッションは使いません。

- 何も失敗しない S-G・S-H: 場所が消える。
- ダイアログの待ちの失敗、Stop の失敗、質問での Ctrl+C、最初のセッションの回収未確認、最初の `ended` の失敗、プログラムの残り、S-G の次の開始の回収未確認、次の `ended` の失敗: 場所が残り、「kept until the system restarts」と表示される。
- 場所にはセッションがないので、確かめた後に道具が消す。実行の後、一時ディレクトリには何も残らない。

### 14.6 変異テスト（隔離したコピー）

チェックアウトを `install_check.py` と同じ方法で一時ディレクトリに写し（`git ls-files -co`）、写した `install.py`・`vscode.py` だけを変えて、関係する確認を動かしました。作業ツリーは変えていません。

| 変異 | 確認 | 結果 |
| --- | --- | --- |
| MX1: `install.py` を X-1 の前に戻す（置き換えの失敗で印を消す。`--status` の旧判定） | `an_update_after_one_that_did_not_end`・`links_and_files_of_others_are_left_alone` | **両方で検出**。前者は 4 の後に「installing.json was not put back as it was」。後者は記録にない `atc-dev` だけの `--status` が「nothing installed」と 0 |
| MX1-b: `--status` の「atc-dev is missing」の判定だけを戻す | `links_and_files_of_others_are_left_alone` | **検出**。導入の後に変えられた `atc-dev` の `--status` に「atc-dev is missing」が出た |
| MX1-c: 印の書き戻しが失敗したら、この実行の印も消す | `an_update_after_one_that_did_not_end` | **検出**。7 の後に「installing.json is gone」（印が残らない）。最終の版を基にした変異と、14.1 の表示の順番を直す前の版を基にした変異の両方で検出 |
| MX2: `vscode.py` を X-2 の前に戻す（`stop_while_macos_asks` の最後で `keep` を外す） | `keep_check.py` | **検出**（11/13）。S-G の「次の開始の回収未確認」と「次の `ended` の失敗」で場所が消えた。S-H は修正の前後で同じ動作なので、S-H の場面は修正の前でも成功する |

### 14.7 検証

すべて macOS 実機（Darwin 25.6.0）の隔離した一時ディレクトリ（短い `TMPDIR`）で行いました。VS Code 1.142.0 の `code` は、`install_check.py` の隔離したプロファイル（`--extensions-dir`・`--user-data-dir`）だけで使いました。

| 確認 | 結果 |
| --- | --- |
| `install_check.py` の全体（新規を含む 7 件と、利用者の環境の前後の比較） | **8/8 成功**（最終の版。14.1 の表示の順番を直す前の版でも 8/8）。`an_update_after_one_that_did_not_end` は約 63 s。同じ版の入れ直しの後の拡張機能のディレクトリは 1 つ |
| `keep_check.py` | **13/13 成功**。実行の後、一時ディレクトリに何も残らない |
| 変異テスト | 4 件すべて検出（14.6） |
| 変えた Python のファイルの構文 | `install.py`・`install_check.py`・`vscode.py`・`keep_check.py` を `ast.parse` で確かめた（`__pycache__` を作らない）。成功 |
| `git diff --check` | 成功 |
| 変更の範囲 | 今回変えたのは `tools/debugger-check/` の `install.py`・`install_check.py`・`vscode.py`・`README.md`、新規の `keep_check.py`、文書（この章、12.2 の 2 か所と状態の行、索引、ロードマップ）だけ。Rust の製品のコード・Service・拡張機能の本体・`check.py`・`common.py`・`driver/` は、R1 の時点から変えていない。R1 が追加・更新した文書（DBG3_B_REVIEW_R1.md、DBG2_DESIGN.md 17.3 の注記、13 章）は残した |
| 後片付け | 確認と変異テストの一時ディレクトリ（`install_check.py` の写し・ビルド・隔離したプロファイルを含む）は消えた。`install_check.py`・`install.py`・`keep_check.py`・`atc-dev`・隔離した `code` のプロセスは残っていない（`pgrep`）。利用者の `~/.local/share/atc-dev` と `~/.vscode/extensions` に、導入したものはない。`__pycache__` は作っていない |

Rust の製品のコードを変えていないので、`cargo` の全体の検証と実機の確認は繰り返していません（指示どおり）。`install_check.py` は、写したチェックアウトを release でビルドします（D2 の確認では、写した `src/commands/debugger.rs` の文字列を一時的に変えたビルドも作る）。

### 14.8 見つかったこと

- **`vscode.py` の実行の仕組みの Ctrl+C**: `main` は、確認の途中の Ctrl+C（`KeyboardInterrupt`）で、場所を閉じた後（残すものは残し、そう表示した後）、`finally` の中で設定されていない `result` に `+=` して `UnboundLocalError` になります（`7442e75` からのもの）。場所は保たれ、表示もされるので安全側ですが、表示が分かりにくくなります。限定の修正の範囲外なので直していません。`keep_check.py` は、これを Ctrl+C として扱います。直すなら、`try` の前に `result` を決めておく 1 行です。→ 利用者の指示で、15.2 で直しました。

### 14.9 残る制限と NOT RUN

**残る制限**

- X-1 の、書き戻しの失敗は模擬（`os.replace` を失敗させる）だけで確かめた。Windows で実際に使用中の `atc-dev.exe` の置き換えの失敗は未確認（U-7）。
- 書き戻しが失敗した場合、元の印のうち、今の `atc-dev` 以外のハッシュは失われる（今の `atc-dev` を認めるのに要らない）。元の印の内容を持つ `installing.json.tmp` は、次の実行か `--uninstall` まで残る。
- X-2 は代わりのもので確かめた。実際の認証ダイアログでの S-G・S-H は DBG3-C。
- Y-3（14.4）は直していない（その後、15.1 で直した）。Y-1・Y-6 は F-1 と一緒に、Y-2・Y-7・Y-8 は今回は変えず、Y-9 は Windows 実機で確かめる。
- F-1（個人利用の開始の前の必須の対応）と、その状態で道具が止まること（Y-1）。確認の直後に始まるセッション（承認済みの運用上の制限）。12.7 のそのほかの制限。
- `REMOVES_AFTER_RESTART = false` は変えていない。

**NOT RUN**

- Windows のすべて（`install.py`、`editor.rs` の Windows の文言と引用、`vscode.py --installed`）。
- 実際の認証ダイアログを使う確認（R-B・R-E・R-C・R-F・R-D・R-J・S-G・S-H）、S-R の全体、R-J の実行と模擬。Developer mode の変更、再ログイン、OS の再起動。
- 利用者の通常の VS Code への導入と設定の変更。
- `cargo fmt`・`check`・`clippy`・`test` の全体、`check.py`・`vscode.py` の実機の確認（Rust と製品のコードを変えていないため）。
- F-1 の修正と再現。ゾンビを残す確認。Windows の CI の既存の失敗への対応。DBG3-C 以降。
- コミット・push と、その後の CI。

次は、限定の再レビュー R2（X-1・X-2 の修正と、その確認の追加）です。F-1 が残っているため、DBG3 全体と個人利用の開始は承認の対象ではありません（その後の追加の修正は 15 章）。

## 15. 追加の限定修正: Y-3 と `vscode.py` の Ctrl+C（2026-12-19）

**状態**: 利用者が 14 章の報告を確かめ、独立レビュー R2 の前に、Y-3（14.4 の最小の修正案）と 14.8 の Ctrl+C の不具合を直すよう指示しました。どちらも直しました。未コミットで、限定の再レビュー R2 を待っています。R1 の判定と検証の結果（13 章、[DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md)）は変えていません。前回の禁止事項はすべて守りました。F-1、Y-1・Y-2・Y-6〜Y-9、Rust の製品のコード、Service、拡張機能の本体には触れていません。

### 15.1 Y-3: `atc-dev` がないときの `--uninstall`（`install.py`）

**利用者の判断**: 14.4 の最小の修正案を採用する。状態ディレクトリを推測して確かめる方法や、確認を回避するオプションは加えない。

**動作**: 次のすべてを満たす場合、`--uninstall` は何も変える前に拒否し、1 を返します。

- `atc-dev` がない（ファイルがない。あって記録にないものは、今までどおり「記録にない」で拒否する）。
- `installed.json` か `installing.json` がある。
- その記録のプロファイル（`--extensions-dir`・`--user-data-dir`。なければ VS Code の既定）の拡張機能の一覧に、`toppoun.atc-debugger` がある。

拒否の判定は、記録を読み、記録のプロファイルで拡張機能を一覧した直後、動いているプログラムとセッションの確認や、すべての変更の前に行います。拒否の表示は次のとおりです。

- `atc-dev` がないので、atc にデバッグセッションを尋ねられないこと。`install.py` が入れた拡張機能が、どの VS Code に残っているか（記録のプロファイルの引数、または VS Code の既定の拡張機能のディレクトリ）。何も変えていないこと。
- 復旧の方法: `install.py` で `atc-dev` を戻してから、`--uninstall` で両方を消す。2 つのコマンドを、この `install.py` の絶対パス、同じ `--directory`、記録のプロファイルの引数を付けて、そのまま使える形（macOS は `shlex.quote`、Windows は PowerShell の引用）で表示する。`install.py` は、引数を省いた場合も記録のプロファイルを使い、違う引数は拒否する（`profile_of`）ので、表示のとおりに実行すれば、同じ VS Code に入れ直し、同じ VS Code から消す。
- `atc-dev` をもう一度ビルドできない場合: VS Code を終わらせ、拡張機能を「その同じ VS Code（同じプロファイル）」から自分で消し、`--uninstall` をもう一度実行する。このとき `--uninstall` は記録とロックを消す（下の例外）。

手で消すコマンドは表示しません。Windows の `install.py` は `code.cmd` を通さず `Code.exe` と `cli.js` を直接起動する（4.6）ので、そのままでは貼り付けられません。PATH の `code` や別の `--code` を示すと、記録とは別の VS Code やプロファイルを指すおそれがあります。そのため、対象の VS Code とプロファイルを言葉で示すだけにしました。

**例外（今までどおり消すもの）**: `atc-dev` も拡張機能もなく、管理対象の記録（`installed.json`・`installing.json` とその一時ファイル）やロックだけが残っている場合は、拒否せずに消します。「no atc-dev and no extension of it are installed: the state of the debugger was not checked」と表示します。理由は次のとおりです。

- デバッグセッションが使い得るもの（`atc-dev`、拡張機能）は、どちらももうない。残りを消しても、セッションの所有者・ホスト・拡張機能のどれにも影響しない。
- 状態ディレクトリと回収未確認の記録には、今までどおり触れない。
- 初回の導入が途中で止まった後（`code` がない、ビルドの失敗など。ディレクトリとロックだけが残る）や、利用者が手で拡張機能を消した後に、`--uninstall` で後片付けできる必要がある。拒否すると、利用者がスクリプトの専用のディレクトリを手で消すしかなくなる。

### 15.2 `vscode.py` の Ctrl+C（14.8）

**変更**: `main` の各確認の `try` の前で、`result = "interrupted"` とします（1 行とコメントだけ）。

- Ctrl+C（`KeyboardInterrupt`）は、`finally`（`place.close()` と、場所が残った場合の追記）を通った後、そのまま `main` の外へ出ます。`UnboundLocalError` に置き換わりません。
- 正常の終了にはなりません。その確認の行、次の確認、最後の「N of M checks passed」は出ません。
- `Place.close` の片づけと `place.keep` の契約は変わりません。残す場所は残し、「kept until the system restarts」と表示します。
- 成功・失敗の行は今までどおりです（`ok`、`FAILED: …` と、場所が残った場合の「(files were left in …)」）。

**旧動作**: 修正の前は、実行の**最初の**確認で Ctrl+C を押し、場所が残る（`keep` が真）と、`UnboundLocalError` になりました。2 つ目以降の確認では、前の確認の `result` が残っていたので、置き換わりませんでした。

**`keep_check.py`**: `UnboundLocalError` を Ctrl+C として許すのをやめました。`KeyboardInterrupt` だけを Ctrl+C とし、ほかの例外は失敗にします。複数の確認を続けて動かせるようにし、次を加えました（17 通り）。

- 3 つの確認がすべて成功する。3 行の `ok` と「3 of 3」が出て、場所は残らない。
- 3 つのうち 2 つ目の確認が失敗する（回収未確認）。その場所だけが残り、3 つ目に進み、「2 of 3」と 1 を返す。
- 最初の確認で Ctrl+C を押す（1 つだけの実行と、3 つの実行の最初）。
- 3 つのうち 2 つ目で Ctrl+C を押す。1 つ目の `ok` だけが出て、2 つ目の場所は残り、3 つ目は始まらず、まとめの行も出ない。

### 15.3 回帰テスト（`install_check.py`）

**`a_removal_without_atc_dev`（新規）**

1. `installed.json` がある場合: 完全な導入の後に `atc-dev` を消すと、`--uninstall` は拒否する。ファイル（inode・大きさ・時刻・ハッシュ）と拡張機能の一覧は変わらない。表示された 2 つのコマンド（この `install.py`、`--directory`、記録のプロファイル）が、拒否の表示にある。
2. 再導入の後の `--uninstall`: 1 の後、導入し直すと完了し、`--uninstall` で専用のディレクトリと拡張機能が消える。
3. `installing.json` だけがある場合（初回の導入で `installed.json` の書き込みが失敗し、拡張機能は入った）: `atc-dev` を消すと、`--uninstall` は拒否し、何も変えない。再導入の後の `--uninstall` で消える。
4. 記録だけが残った場合の後片付け（`installed.json`）: 完全な導入の後、隔離したプロファイルから拡張機能を消し（確認の道具が `code --uninstall-extension` を使う）、`atc-dev` を消すと、`--uninstall` は「no atc-dev and no extension of it are installed」と表示し、ディレクトリを消す。
5. 記録だけが残った場合の後片付け（`installing.json`）: 初回の導入で拡張機能だけが失敗した（代わりの `code`）後、`atc-dev` を消すと、`--uninstall` は記録とロックを消す。
6. 初回の導入の失敗の後の後片付け: 動かない `code`（代わりのもの）で初回の導入が止まると、ディレクトリとロックだけが残る（作ったことを表示する）。`--uninstall` で消える。

**`links_and_files_of_others_are_left_alone`（変更）**: 最後の「`atc-dev` を消した後の `--uninstall`」は、拒否して何も変えないことを確かめ、再導入の後の `--uninstall` で消えることを確かめるようにしました。

**既存のケース**: `failures_leave_the_install_as_it_was` の「初回のビルドの失敗の後は `--uninstall` でディレクトリが消える」は、そのまま成功します。

### 15.4 変異テスト（隔離したコピー）

| 変異 | 確認 | 結果 |
| --- | --- | --- |
| MY3-a: Y-3 の拒否をなくす（旧動作） | `a_removal_without_atc_dev`・`links_and_files_of_others_are_left_alone` | **両方で検出**。`atc-dev` を消した後の `--uninstall` が拒否されず、拡張機能と記録を消した（「not refused as expected」） |
| MY3-b: 例外もなくす（`atc-dev` がなく記録があれば、拡張機能がなくても拒否する） | `a_removal_without_atc_dev` | **検出**。4 の「記録だけが残った場合の後片付け」で `--uninstall` が拒否された |
| MC-1: `vscode.py` の `result` の初期化をなくす（旧動作） | `keep_check.py` | **検出**（15/17）。最初の確認での Ctrl+C の 2 通りが `UnboundLocalError` で失敗。2 つ目での Ctrl+C は、旧動作でも置き換わらないので成功する（15.2） |
| MC-2: Ctrl+C を失敗として扱い、次の確認へ進む | `keep_check.py` | **検出**（14/17）。Ctrl+C の 3 通りすべて |
| MX2（14.6 の再確認）: X-2 を戻す | `keep_check.py`（17 通り） | **検出**（15/17）。S-G の「次の開始の回収未確認」と「次の `ended` の失敗」 |

### 15.5 検証

すべて macOS 実機（Darwin 25.6.0）の隔離した一時ディレクトリで行いました。

| 確認 | 結果 |
| --- | --- |
| `install_check.py` の全体（新規の `a_removal_without_atc_dev` を含む 8 件と、利用者の環境の前後の比較） | **9/9 成功**（8 件と、利用者の環境の前後の比較）。`a_removal_without_atc_dev` は約 16 s |
| `keep_check.py` | **17/17 成功**。一時ディレクトリに何も残らない |
| 変異テスト | 5 件すべて検出（15.4） |
| 変えた Python のファイルの構文（`ast.parse`。`__pycache__` を作らない） | `install.py`・`install_check.py`・`vscode.py`・`keep_check.py`。成功 |
| `git diff --check` | 成功 |
| 変更の範囲 | 今回変えたのは、`install.py`（`--uninstall` の拒否と表示、説明の文）、`install_check.py`、`vscode.py`（`main` の 1 行とコメント）、`keep_check.py`、道具の README、この文書（12.2・状態の行・14 章への参照・この章）、索引、ロードマップだけ。Rust の製品のコード、Service、拡張機能の本体、`check.py`・`common.py`・`driver/` は変えていない |
| 後片付け | 確認と変異テストの一時ディレクトリ（写したチェックアウト・ビルド・隔離したプロファイルを含む）は消えた。`install_check.py`・`install.py`・`keep_check.py`・`atc-dev`・隔離した `code` のプロセスは残っていない（`pgrep`）。利用者の `~/.local/share/atc-dev` と `~/.vscode/extensions` に、導入したものはない。`__pycache__` は作っていない |

Rust の製品のコードを変えていないので、`cargo` の全体の検証と実機の確認は繰り返していません。

### 15.6 見つかったこと（直していない）

- `vscode.py --report` は、各確認の行を出した後にファイルを書くので、Ctrl+C で終わった確認の観測（S-G・S-H・S-R の `note`）はファイルに残りません（以前から）。手で行う確認を途中で止めた場合に、その確認の記録が失われ得ます。直すなら、`finally` の中でも書くようにします。範囲を広げないため、直していません。

### 15.7 残る制限と NOT RUN

- Y-3 の拒否は、`atc-dev` がない場合だけです。拡張機能の一覧は、記録のプロファイルを `code` で読みます。`code` が見つからない・一覧できない場合は、今までどおり何も変えずに拒否します。
- 手で拡張機能を消すコマンドは表示しません（15.1）。
- Ctrl+C で終わった確認の観測は `--report` に残りません（15.6）。
- Windows の `install.py`（Y-3 の表示の PowerShell の引用を含む）は試していません。
- 14.9 の残る制限と NOT RUN は、そのままです（Windows のすべて、実際の認証ダイアログ、利用者の通常の VS Code への導入、`cargo` の全体と実機の確認、F-1、コミット・push と CI）。

次は、限定の再レビュー R2（X-1・X-2、Y-3、Ctrl+C の修正と、その確認）です。

## 16. DBG3-B の独立レビュー R2（2026-12-19）

詳細は [DBG3_B_REVIEW_R2.md](DBG3_B_REVIEW_R2.md) です。14・15 章の修正と、その影響の範囲に限った再レビューです。13〜15 章と [DBG3_B_REVIEW_R1.md](DBG3_B_REVIEW_R1.md) の判定と検証の結果は、当時のまま残しています。

| 項目 | 結果 |
| --- | --- |
| 総合 | **新しい必須の修正はない。** R1 の結果と合わせて、**DBG3-B を承認する**。DBG3 全体の完了と、個人利用の開始の承認ではない（F-1、DBG3-C、Windows の確認が残る） |
| X-1・X-2・Y-3・Ctrl+C | すべて合格。X-1 は、完全な導入・不完全な導入・初回の導入からの失敗、書き戻しの失敗と中断、一時ファイルの残り、3 つのビルドの間の更新、`--status` を確かめた。Y-3 は、一覧に失敗した場合の拒否と、表示した復旧のコマンドをそのまま実行して同じ導入先とプロファイルに戻ることを確かめた。X-2・Ctrl+C は、`vscode.py` の `main` と実際の `Place.close` を通して確かめた |
| Y-4・Y-5 | 実装と一致する |
| 任意 | Z-1（一覧に失敗する場合の確認が `install_check.py` にない）、Z-2（書き戻しの失敗の確認が同じビルドの場合だけ）、Z-3（表示の文言）、Z-4（`--status` の「nothing installed」とロック） |
| 観察 | `install.py` は名前で動いている `atc-dev` を見るので、`install.py` を使う確認を同時に動かすと互いに拒否される（12.7 の制限。新しい問題ではない） |
| 検証 | `install_check.py` 9/9、`keep_check.py` 17/17、変異 19 件のうち 18 件を検出（生き残ったのは Z-1 の 1 件）、追加の場面 6/6、構文・`git diff --check`・`cargo fmt --check`・相対リンク。`cargo` の全体と実機の確認は、Rust の製品のコードが R1 の後に変わっていないため行っていない |
| コミット | DBG3-A・DBG3-B・R1・R2 の記録と修正を 1 つのコミット（「feat: add local debugger installation and VS Code verification tools」）にして push した。CI は開始だけを確かめる |

次は、F-1 の対応（個人利用の開始の前の必須の対応）と、DBG3-C の前の Y-1 の対応です。どちらも利用者の指示があってから行います。

## 17. DBG3-C の Windows 実機検証の道具（2026-12-21）

詳細は [DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) です。P-1 の後続タスク（[P1_NOTICE_REMOVAL_DESIGN.md](P1_NOTICE_REMOVAL_DESIGN.md) 14.1）と、7.5 の Windows の S-R の道具です。製品のコード、通信プロトコル、拡張機能の本体は変えていません。同日の独立レビュー R1 で承認され、コミットしました（[DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md](DBG3_C_WINDOWS_TOOLS_REVIEW_R1.md)）。

| 項目 | 内容 |
| --- | --- |
| `SessionObserver` | Windows では `CreateFileW` と `FILE_SHARE_DELETE` で読み、atc の通知の削除を妨げない。通知 3000 件の測定で、atc の削除の延期は変更前 6・7・16 件、変更後 0・0・0 件 [実測]。一覧の失敗を削除と見なさない、セッションと一緒の消滅を区別する、読み取りの失敗の種類を残す、観測のスレッドは例外で止まらない、試行ごとのセッションを前の記録と混ぜない |
| `classify_stop` | 12.4 の「`disconnecting` の消滅 ＝ 所有者が Stop を知った時点」を改めた。go first は `go` が `disconnecting` の**出現**より明確に前の場合だけ、違反は `disconnecting` が**単独で消えた後**の同じアダプタの `go`、出現から消滅の間は判定不能。Stop first は atc の出力（「run N started」とプログラムの出力がない）で裏付ける |
| Windows の S-R | `gdb_stop_right_after_the_launch`（名前を指定したときだけ）。回ごとの判定・根拠・VS Code の順序・プログラム・回収を `--report` に残す。判定不能の回があれば INCONCLUSIVE（終了コード 1）。7.3 の S-R の期待（すべて「ended in the editor」・0・完全回収、違反があれば失敗）は変えていない |
| 試行（8 回、d = 0・25・100・400） | Stop first 4、go first 3、違反 0、判定不能 1。すべて「ended in the editor」・0・完全回収・残りなし [実測] |
| 観察 F-C1 | d = 0 では、VS Code が `launch` の応答の前に `terminate` を送り（F-2 と同じ）、GDB はプログラムができる前に応答し、プログラムは後で作られて拒否された。VS Code は `terminated` を待ち、atc の 10 秒の期限で終わった（13〜17 秒）。結果は正しい。製品の範囲なので直していない |
| 独立レビュー R1 | 必須の修正なしで承認。推奨は 3 件で未対応: R-1（Stop first の裏付けが最後の世代の atc の出力だけ。今の確認は 1 世代なので起きない）、R-2（`judge_round` が違反を回収未確認より先に判定し、両方の回で場所を残さない）、R-3（S-R の終わりの判断の自動テストがない）。レビューの実機の S-R 8 回（d = 0・10・50・200）は Stop first 6、go first 2、違反 0、判定不能 0。F-C1 は Stop から 10.05〜10.11 秒で、道具ではなく製品の動作。正式な S-R の判定基準への提案は、その記録の 11 章 |
| R-1〜R-3 への対応（同日。R2・R3 で再レビューし、承認） | 利用者の指示で対応（R-2 は必須として扱った）。R-1: atc の出力に現れるすべての世代を、観測した `go` と照合し、atc の出力がなければ violation 以外は確定しない。R-2: 回収未確認と violation を認識した時点で場所を残し（violation は調査のため）、両方を記録してから止める。R-3: `vscode.main` から S-R の実際の流れを動かす自動テスト 9 件と、最終判定の `failed` の守り。`observer_check.py` 51/51、`keep_check.py` 17/17、変異 12 種類のうち 11 種類を検出（1 種類は二重の守りで想定どおり影響なし）、実機の 2 回は成功（[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) 11 章） |
| 限定の再レビュー R2 と R2-M1 への対応（同日。R3 で再レビューし、承認） | R2（[DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md](DBG3_C_WINDOWS_TOOLS_REVIEW_R2.md)）で必須の修正 R2-M1 が見つかった: 保護が `finish` の正常な戻りの後に始まるので、Windows で atc の終了の直後に届く Ctrl+C とタイムアウトで、回収未確認の場所が消えた。利用者の承認で R2-M1 と任意の N-2〜N-4 に対応: 保護を atc の起動の前に始め、atc の回収の表示（完全・警告付き）と道具の「何も残っていない」の確認の後でだけ外す。起動しなかったことが確実な場合だけ残さない。中断した回は「not known」として記録し、`KeyboardInterrupt` は置き換えない。`S-R rounds.json` とレポートの書き込みの失敗は警告にした。回収未確認と violation が同じ回なら再起動まで残す扱いが優先。`observer_check.py` 57/57、`keep_check.py` 17/17、変異 19 種類のうち 18 種類を検出（K1 は想定どおり）、本物の SIGINT での確認（修正の前は再現、後は成功）、実機の 2 回は成功（[DBG3_C_WINDOWS_TOOLS.md](DBG3_C_WINDOWS_TOOLS.md) 12 章） |
| 最終の限定再レビュー R3（2026-12-23） | [記録](DBG3_C_WINDOWS_TOOLS_REVIEW_R3.md)。必須の修正なし。R1・R2 の判定を引き継ぎ、Windows 検証ツールの改善の全体を承認。R2-M1 を、本物の `Cli`・`Place`・観測とプロセスの中の SIGINT で、修正の前後で比べて解消を確かめた。変異 45 種類のうち 43 種類を検出（K1 は想定どおり、A9 は任意の O-7）。任意 O-7〜O-9 は記録だけ。DBG3-C の正式な実機検証は含まない |
| Windows の正式な S-R の合格条件（承認） | d = 0・10・25・50・100・200・400 を各 3 回（21 回）。判定不能の遅延だけ追加（各遅延 3 回まで、全体 7 回まで）。violation・失敗で不合格、回収未確認・残りで直ちに停止、判定不能は数えない、各遅延で判定できた正常な結果 3 件以上、全体で Stop first と go first が各 1 件以上。満たせなければ INCONCLUSIVE。F-C1 の約 10 秒だけでは不合格にしない（同 11.7・11.8） |

12.4 の「観測」と「記録」の説明は、当時の道具のものです。今の規則は上の文書の 3・4 章です。

## 18. DBG3-C の Windows の完了と、後続課題の扱い（2026-12-23）

利用者が[独立結果確認 R1](DBG3_C_WINDOWS_REVIEW_R1.md)を受け入れ、W-A・W-B・W-C・W-D を承認しました。**DBG3-C の Windows の正式な実機検証は完了です。**

| 対象 | 状態 |
| --- | --- |
| Windows での個人利用 | 条件付きの承認。普段の環境への導入と、簡単な動作確認が残る（同 8 章） |
| DBG3-C 全体、DBG3 全体、macOS の実機検証、一般の利用者への配布 | 承認していない |

後続課題の扱い（今回は直していません）:

| 課題 | 扱い |
| --- | --- |
| macOS の M-1（[安全対策のレビュー](DBG3_C_PROCESS_SAFETY_REVIEW_R1.md)）・M-2（独立結果確認 R1） | 必須の修正。**済むまで macOS の実機検証は禁止** |
| A-1（`argv.json` の隔離） | 両 OS で、次に `vscode.py` を動かす前の必須の対応。**2026-12-24 に対応し、Windows の実機で確認済み。macOS は未実施（18.1）** |
| macOS で拒否している必須のチェック 9 件 | 必須のまま。同等の保証を確認できる、安全な代わりのテストへの置き換えを認める |
| 安全対策のレビューの R-3 | M-1 と一緒に直す |
| 安全対策のレビューの R-4 | F-1・Y-1 と一緒に直す |
| そのほかの推奨・任意の改善 | 後続の候補 |
| F-C1、連続の Restart、Restart の直後の Stop | 既知の制限として受け入れる |
| 保護を弱める変異テスト | 禁止のまま |

安全対策と W-A の変更は、同じファイルの中で重なっています。分けると誰も確かめていない途中の状態ができるので、独立結果確認 R1 の 13 章の分割案は採らず、1 つのコミットにまとめました。

### 18.1 A-1 の対応（2026-12-24）

`vscode.py` は、ウィンドウごとの一時的なホームディレクトリを VS Code に渡します。`--user-data-dir` と `--extensions-dir` では分かれない `~/.vscode/argv.json` と `~/.vscode-shared`（全プロファイルで共通の保存領域）が、その中に作られます。ウィンドウがこの 2 つを自分のホームに書いたことを毎回確かめ、書いていなければ検証全体を止めます。atc 本体と拡張機能は変えていません。分かれるもの、分けられないもの、既知の制限（VS Code Insiders と、Windows の `HOME`）は、[検証用の道具](../../../tools/debugger-check/README.md)の「What is kept apart from the user's VS Code」です。

**Windows の実機の確認** [実測]: VS Code 1.151.1、`72a7fb8` の debug 版の atc。検証の前の `enable-crash-reporter` は `true` で、検証用の VS Code が書く値（`false`）と違います。

| 確認 | 結果 |
| --- | --- |
| 普段の VS Code を閉じて、`gdb_debug_in_the_window` を 1 回 | 成功。普段の `argv.json`、設定、拡張機能の一覧、状態、`~/.vscode-shared`、ジャンプリストの 2,946 ファイルは内容も更新時刻も同じ。`vscode:` の関連付けも同じ |
| 閉じたまま、同じチェックを `--installed` で 1 回 | 同上 |
| 普段の VS Code を開いたまま、既定の 23 件を 1 回 | **23/23 成功**（約 7 分 20 秒）。`argv.json`、設定、拡張機能の一覧、`~/.vscode-shared`、ジャンプリスト、`vscode:` の関連付けは同じ。違うのは、使用中だった普段の VS Code 自身の状態（`globalStorage` の 2 ファイル）だけ。今回の 23 か所の名前は、普段の設定・状態・拡張機能の一覧・ジャンプリストなど 4,084 ファイルのどこにもない |

- **書き込みは本当に起きています。** 3 回で開いた 29 個のウィンドウのすべてで、一時的なホームの `argv.json` が `false` になり、一時的なホームの `.vscode-shared` に今回の場所の名前が入りました。名前の探し方が働くことは、普段の側に残っている過去の検証の名前で確かめました。
- **ジャンプリスト**（タスクバーの「最近使ったフォルダー」）: 普段の一覧は変わらず、今回の場所の名前もありません。検証用のホームにもファイルはできませんでした。VS Code は起動のたびに書こうとするので [コード]、書き込み先のフォルダがなくて失敗したと考えられます [推定]。
- 検証用の VS Code は、ホームの `.copilot/logs` にも書いていました。これも一緒に分かれています。

**macOS は未実施です。** `HOME` で分かれることは、VS Code のコードで確かめただけです。macOS の実機検証（M-1・M-2 の後）で、次を見ます。

- `keep_check.py` と、ウィンドウごとの上の確認が通ること。普段の `argv.json` と `~/.vscode-shared` が変わらないこと
- キーチェーンのダイアログが出ないこと。ホームを変えると、既定のキーチェーンが見つからない可能性がある [推定]
- VS Code が起動時に読むログインシェルの環境。分けたホームには `.zshrc` などがないので、`PATH` が変わる可能性がある
- `lldb-dap` が見つかること。普段の `~/.lldbinit` は読まれなくなる
- Dock の「最近使った項目」、`~/Library/Preferences`、`Saved Application State` が変わらないこと。`HOME` では移らない可能性がある [推定]
