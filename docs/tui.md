# TUI の使い方

atc-rs の TUI は、workspace を選ぶ Home 画面と、問題を解く Contest 画面で構成されます。

```text
Global Home
  └─ Workspace Home
       └─ Contest
```

`atc` を引数なしで起動すると、正確な現在のフォルダだけを確認します。

- workspace のルートで起動した場合: `Workspace Home`
- それ以外で起動した場合: `Global Home`

親フォルダにある workspace は自動では探しません。

Contest を直接開く場合は、workspace ルートまたは通常のフォルダで次を実行します。

```bash
atc contest abc466
```

既存の Contest フォルダから直接 TUI を開く場合は `atc watch`、workspace ルートから Contest を指定する場合は `atc watch -c abc466` も利用できます。

## Global Home

左ペインは `Recent Workspaces` から始まります。ワークスペースの名前が最近使った順に並び、選択した項目のパスは画面下部に表示されます。まだ開いたことのない登録は一覧の後ろに並びます。

右ペインには `Open Folder`、`Settings`、`Templates`、`Authentication` があります。履歴があれば最初は左を操作し、空なら右の `Open Folder` が選ばれます。`Tab` で操作する側を切り替え、`>` が付いた行で現在の選択を確認できます。左ペインの表示は `e` で Recent Workspaces と Explorer の間で切り替えられます。端末の幅が40列未満なら、操作中のペインが全幅で表示されます。従来の `b` でも Explorer を表示して操作できます。

**Open Folder** ではOS のフォルダ選択画面が開きます。新規フォルダもこの画面で作成できます。OS の選択画面が利用できない場合は Explorer に切り替わります。ダイアログに失敗した場合はエラー画面の `e` で Explorer を開けます。

有効なワークスペースを選ぶと、その設定のまま Workspace Home が開きます。フォルダに設定ファイルがない場合は `Initialize Workspace` が表示されます。`Enter` で `atc init` と同じ[初期設定](workspace.md#contest-の保存先)を作り、`Esc` で元の画面に戻ります。

履歴から開こうとしてフォルダや設定ファイルが見つからない場合は、エラーが表示されます。移動先が分かっていれば `Open Folder` で選び直してください。設定内容が不正な場合は、そのフォルダに移動して `atc` を起動し、Workspace Home の `w` で修正できます。

`Remove from List` は登録と使用履歴を一覧から外す操作です。Recent Workspaces で対象を選び、`d` を押してから `y` で確認します。フォルダと `.atc-workspace.toml` はディスクに残ります。一覧の読込や保存に問題がある場合は画面に表示されます。`r` で読み直せます。Windows では、一覧のファイルが読み取り専用・NTFS 圧縮・暗号化されている場合や、所有者が現在のユーザーと異なる場合、アクセス権や属性を保てないため一覧を更新しません。

| キー | 操作 |
| --- | --- |
| `Tab` | 操作するペインを切り替え |
| `e` | 左ペインを Recent Workspaces / Explorer に切り替え |
| `j` / `↓`、`k` / `↑` | 操作中のペインで選択 |
| `Enter` | Recent Workspaces の項目を開く、または右ペインの項目を実行 |
| `o` | Open Folder |
| `g` | Go to Path |
| `r` | Recent Workspaces を読み直す |
| `s` | Settings |
| `t` | Templates |
| `a` | Authentication |
| `?` | Help |
| `q` | 終了 |

`Go to Path` でパスを入力して `Enter` を押すと、Explorer がそのフォルダを表示します。相対パスは Explorer の起点から解決します。`Esc` で入力をキャンセルできます。

| Explorer を操作中のキー | 操作 |
| --- | --- |
| `l` / `→`、`h` / `←` | 展開・折りたたみ、または子・親に移動 |
| `Enter` | 選択中のフォルダを展開・折りたたみ |
| `o` | 選択中のフォルダを開く |
| `Backspace` | Explorer の起点を親フォルダに移動 |
| `r` | Explorer を読み直す |
| `Tab` / `Esc` | 右ペインの操作に戻る |

Global Config をエディタで開くには、`s` で Settings を開いて `e` を押します。ファイルがまだない場合は `Initialize & Open` が表示されます。`Enter` でコメントだけの設定ファイルを作成して開き、`Esc` で戻ります。既存ファイルは上書きしません。

## Workspace Home

Workspace Home は、現在の workspace で Contest を開くための入口です。

| キー | 操作 |
| --- | --- |
| `c` | Contest を開く、または作成する |
| `s` | Global Settings を開く |
| `w` | Workspace Config をエディタで開く |
| `t` | Template を開く |
| `a` | Authentication を開く |
| `?` | `Help` を表示 |
| `q` | 終了 |

`c` を押したら Contest ID を入力し、`Enter` を押します。既存の Contest はそのまま開き、まだない Contest は AtCoder から問題情報とサンプルを取得して作成します。

Workspace Home でも `s` で Settings を開き、`e` で Global Config をエディタで開けます。ファイルがまだない場合は `Initialize & Open` で作成できます。

Workspace Config は異なります。Workspace Home を開いた後に `.atc-workspace.toml` がなくなった場合、`w` を押すと `Workspace Config Unavailable` と `Workspace config is missing and was not recreated` が表示されます。`Enter` または `Esc` で閉じられますが、marker は自動再作成されません。

元の `.atc-workspace.toml` を復元できる場合は復元してください。復元できず、初期設定の振り分けでよい場合は、TUI を終了し、正確な workspace ルートで `atc init` を実行してから `atc` を起動し直します。`atc init` は marker がない場合だけ既定ファイルを作成し、既存の不正なファイルやディレクトリを上書きしません。カスタムした振り分けは自動では戻らないため、Contest を開く前に[workspace config](workspace.md#workspace-config)を確認してください。

Contest の管理ファイルやサンプルに修復の対象となる問題が見つかると、確認画面が表示されます。ソースは上書きされません。`Esc` でキャンセルできます。修復の条件は[壊れたコンテストの修復](workspace.md#壊れたコンテストの修復)を参照してください。

Workspace Home の `q` は終了です。別のワークスペースを開くには、そのルートで `atc` を起動するか、Global Home の一覧から選びます。

## Global Settings

Global Home または Workspace Home で `s` を押すと、Global Config の全項目を表示・編集できます。Workspace Config のrouting設定は対象外です。

一覧では `↑` / `↓` または `j` / `k` で移動し、`Enter` で編集、`r` で選択中のキーをreset、`e` でTOMLをエディタに開き、`Esc` で戻ります。resetは組み込み値を書き込む操作ではなく、対象キーをTOMLから削除する操作です。

文字列入力では貼り付け、Unicode、`Home`、`End`、左右キー、`Backspace`、`Delete` を利用できます。複数行の貼り付けは1行へ結合せず拒否します。timeoutは秒単位で、0より大きい有限値だけを保存できます。

配列の編集では、`a` で追加、`d` で削除、`J` / `K` で並べ替え、`Enter` で1要素を編集、`s` で配列全体を保存します。`Esc` は最も内側の編集だけをキャンセルします。

外部変更との競合、読み取り専用のファイル、不正なConfig、保存結果を確定できないエラーがある場合、Settingsは元ファイルを自動上書きしません。競合画面の `Esc` は編集中の値を保持し、`r Reload` はdiskを読み直したうえで編集中の値を画面に残します。確認後に保存するか、`Esc`で取り消してください。Reloadだけでは自動保存されません。詳しい保存契約は[設定](configuration.md#tui-の-settings-で編集する)を参照してください。

`e` で外部エディタから戻ると、Settingsは`config.toml`を再読込します。不正な内容になった場合は以前の値を現在値として表示せず、`Invalid Config`画面から再度エディタを開くか`r`で再読込できます。

## Authentication

Global Home または Workspace Home で `a` を押すと、AtCoder へ提出するための Cookie を管理できます。

| キー | 表示される操作 |
| --- | --- |
| `p` | `Paste Cookie` / `Replace Cookie` / `Repair Cookie` |
| `r` | `Reset Authentication` |
| `Esc` | Home へ戻る |

Cookie の入力画面には `Paste the REVEL_SESSION value.` と表示されます。値だけ、または `REVEL_SESSION=<value>` の形式で貼り付け、`Enter` の `Save` で保存します。`Esc` の `Cancel` では変更しません。

状態は `Authenticated`、`Not configured`、`Invalid`、`Not authenticated`、`Verification unavailable` などで表示されます。詳しい意味と対処は[AtCoder 認証](authentication.md)を参照してください。

## Template

Global Home または Workspace Home で `t`、Contest の Command Palette で `Open Template` を選ぶと、C++ / Python のテンプレートを選択できます。

`↑` / `↓` または `j` / `k` で言語を選びます。

- `Ready`: `Enter` の `Open` でエディタに開く
- `Missing`: `Enter` の `Initialize & Open` で作成して開く
- `Invalid`: 通常のファイルとして修復できる場合は `Enter` の `Open to Repair` で開く

安全に扱えないファイルの場合は開けません。`Esc` で戻ります。詳細は[テンプレート](templates.md)を参照してください。

## Contest

Contest 画面では、問題、テストケース、実行結果を確認できます。

画面には次の情報が表示されます。

- header: Contest ID、選択中の source / language、C++ Debug、実行状態、[デバッグ中のサンプル](#サンプルを-vs-code-でデバッグする)
- problem row: 問題ごとの sample test または submission status
- side pane: `Samples` または `Submissions`
- detail pane: Input / Expected / Actual / stderr、compile や Stress Test の詳細
- footer: 最新の submission receipt と、現在利用できる主なキー

terminal の幅が狭い場合は side pane を表示せず、detail pane を優先します。

### 問題とケースを移動する

| キー | 操作 |
| --- | --- |
| `h` / `←` | 前の問題 |
| `l` / `→` | 次の問題 |
| `j` / `↓` | 次のテストケース |
| `k` / `↑` | 前のテストケース |
| `r` | 選択中の問題をテスト |
| `D` | 選択中のサンプルを VS Code でデバッグ（C++ のみ） |
| `t` | Submit を開く |
| `S` | Stress Test の準備状態を確認し、準備済みなら開始 |
| `i` | 不足している Stress Helper を作成 |
| `c` | `Switch Contest` を開く（workspace 内のみ） |
| `:` | Command Palette を開く |
| `?` | ショートカットを表示 |
| `q` | 終了 |

`r` は公式サンプルと保存済みの Stress Test の反例を実行します。User Input は 1 件ずつ画面から実行します。

modal や入力欄を開いている間は、そちらの操作が通常のショートカットより優先されます。原則として `Esc` で閉じ、`Enter` で選択を確定します。

Workspace の Contest TUI では、[Cross-Contest Watch](testing.md#cross-contest-watch) を有効にすると、操作が終わったあとに最新の保存先を自動表示できます。

### 表示を切り替える

| キー | 操作 |
| --- | --- |
| `s` | side pane の表示・非表示 |
| `v` | side pane の `Samples` / `Submissions` を切り替える |
| `d` | C++ の Debug mode を切り替える |

Debug mode は C++ にだけ適用され、`LOCAL` macro と debug header を有効にします。VS Code でプログラムを止めながら調べる場合は、大文字の `D` を使います（[サンプルを VS Code でデバッグする](#サンプルを-vs-code-でデバッグする)）。

### サンプルを VS Code でデバッグする

C++ の公式サンプルを選んで `D`（`Shift` + `d`）を押すと、そのサンプルを入力にして VS Code でデバッグが始まります。Windows と macOS で使えます。

VS Code と、atc-rs の VS Code 拡張機能が必要です。拡張機能はまだ公開していないため、通常のインストールだけでは使えません。

1. Contest のフォルダか、それを含むフォルダを VS Code で開き、ソースにブレークポイントを置く
2. Contest 画面でソースとサンプルを選び、`D` を押す
3. header に `▶ Debugging D #2` のように表示されたら、VS Code で操作する

`▶` の後ろが、今の状態とデバッグの対象（問題とサンプルの番号）です。`Samples` でも、対象の行に `▶` が付きます。デバッグが続いている間は、ほかの問題や Contest を見ていても header に残ります。終わった後の結果は、その問題を見ているときだけ出ます。

対象のサンプルを選んでいる間は、右の欄に `Test` と `Debug` の 2 つのタブが出ます。

```text
  Test WA 3.4ms    [ Debug ]

sample 2 / 3   Debugging
```

このとき使えるキーは、画面の一番下の右側に出ます。左側は、いつもどおり提出の結果や警告です。

```text
No submissions yet             Tab Switch   D Re-debug   Esc Stop   V Variables
```

- 画面の幅が足りないときは、`D Re-debug`、`V Variables`、`Tab Switch` の順に省きます。省いてもキーは使えます。`?` でも確かめられます。
- 提出の結果と並べて入りきらないときは、問題の名前を短くします。問題番号と結果は残ります。詳しい結果は `v` の `Submissions` で見られます。
- `V Variables` が出るのは Windows だけです（[変数と配列を見る](#変数と配列を見るwindows)）。

- `Test`: 通常のテストの詳細。タブの名前の横に、一番新しいテストの状態か結果が出ます。まだないときと、同じ問題の別のソースのテストが動いている間は `-` です。
- `Debug`: デバッグの状態と、`Input`・`Expected`・`Stdout`・`Stderr`。準備の途中で失敗した理由（コンパイルエラーや、Contest を開いている VS Code が見つからないときなど）もここに出ます。出力が多いときは最後の部分だけを出し、先頭に `(earlier output is not shown)` と表示します。

| キー | 対象のサンプルを選んでいるとき | ほかを選んでいるとき |
| --- | --- | --- |
| `Tab` | タブを切り替える。タブのクリックでも同じ | 何もしない |
| `D` | 今のデバッグを終え、ソースと入力を読み直して、ビルドからやり直す | 今のデバッグを終えてから、選んだサンプルで始める |
| `Esc` | デバッグの準備や実行を終える。結果だけなら消す | 何もしない |
| `r` | 通常のテスト | 通常のテスト |

- 「対象」は、Contest・問題・ソース・サンプルがすべて同じものです。
- `D` を押すと `Debug` タブになります。保存、`r`、デバッグの終わりでは、タブは変わりません。
- 対象の問題に戻ると、同じソースを選んでいれば、対象のサンプルが自動で選ばれ、最後に見ていたタブが出ます。
- `D` と `Esc` は、押したままにしても繰り返しません。続けて使うときは、同じキーを最後に押してから、`D` は 1.2 秒ほど、`Esc` は 0.7 秒ほど空けます。急いで何度も押すと、その間は効きません。キーの繰り返しが始まるまでの時間を OS の設定で長くしていると、1 度だけ繰り返すことがあります。
- `Esc` か VS Code の停止ボタンで止めると、タブはすぐに消えて通常のテストの詳細に戻り、デバッグの結果は残りません。後片付けが終わるまでは header に `Stopping` と出ます。その間に押した `D` のデバッグは、後片付けの後に始まります。
- デバッグ中も、保存や `r` のテストはいつもどおり動きます。
- デバッグ中にソースを保存しても、デバッグはそのまま続きます。動いているのは保存する前のプログラムなので、状態の横に `(outdated)` と出ます。新しい内容で始めるには `D` を押します。元の内容に戻して保存すると、`(outdated)` は消えます。
- 終わったデバッグの結果は、保存しても残ります。`Esc` で消すか、次の `D` を押すまで見られます。
- デバッグ中のソースを削除しても、デバッグは続き、`(outdated)` と出ます。ソースがない間は対象のサンプルを選べないので、終えるときは `:` の `Stop Debugging` を使います。
- デバッグしている Contest を `Refresh Contest` で更新すると、デバッグは終わり、通常のテストの詳細に戻ります。理由は表示しません。AtCoder から情報を取得できなかったときは、デバッグは続きます。
- デバッグの結果で、テストの AC・WA や時間は変わりません。
- Python のソース、User Input、Stress Test の反例はデバッグできません。Cross-Contest Watch では、`D.2.cpp` のような別解もデバッグできません。始められないときは、画面の一番下に理由が出ます。

header の主な表示は次のとおりです。

| 表示 | 意味 |
| --- | --- |
| `Checking` / `Building` | 準備中 |
| `Waiting for an earlier session` | 前のデバッグの後片付けを待っている |
| `Waiting for VS Code` / `Starting` | VS Code が受け取るのを待っている / 起動している |
| `Debugging` | デバッグ中。ブレークポイントで止まっている間も同じ |
| `Finishing` | プログラムが終わり、後片付けをしている |
| `Stopping` | デバッグを止めて、後片付けをしている |
| `Next` | 前のデバッグが終わったら始まる |
| `Exited` / `Runtime Error` | 正常に終わった / 実行時エラーで終わった |
| `Debug failed` | 始められなかった |
| `Ended` | 終わったが、理由を確認できなかった |
| `Debug ended` | 対象の Contest が変わったか、なくなった |
| `(outdated)` | ソースが、デバッグしているプログラムを作ったときから変わったか、なくなった |
| `(source not checked)` | ソースを読めず、変わったか確かめられなかった。次に保存すると確かめ直す |

デバッグ中に `q` を押すと、デバッグを終えてから atc が終了します。終わるまでに少し時間がかかると、`Waiting for debugging to end before atc exits...` と表示します。いつまでも終わらないときは、もう一度 `q` を押すと強制終了します。押したままにしたときに強制終了しないよう、前の `q` から 1.2 秒以上空いた `q` だけを受け付けます。

画面の一番下に `An earlier debugged program may still be running. Tests still work.` と出た場合は、前にデバッグしたプログラムが残っているかもしれません。通常のテストはそのまま使えます。atc の終了まで解消しなければ、終了した後の端末に詳しい説明が出ます。

#### 1 行に書いたループを F10 で進める（Windows）

`for (int i = 0; i < n; i++) cin >> a[i];` のように 1 行に書いたループの上で `F10`（ステップ オーバー）を押すと、周回数が多くても、すぐに次へ進みます。

次の行は速くなりません。長くかかるときは、待たずに一時停止や停止ができます。

- 関数が自分を呼ぶ、再帰の行（`for (int to : g[v]) dfs(to);` など）
- 関数全体を 1 行に書いたもの
- ループから呼ばれた関数の `}`。`Shift` + `F11` で呼び出し元に戻ってから `F10` を押すと、速く進みます。
- `return` で抜けるループの一部

**最初の 1 回だけ、遅くなることがある行**: `std::function` を使った再帰の行や、同じ関数をほかの行からも何千回も呼ぶ行です。

- 遅くなり得るのは、関数と行の組ごとに、そのデバッグの最初の 1 回だけです。2 回目からは、GDB のもともとの `F10` と同じ速さです。
- Restart するとリセットされ、また最初の 1 回になります。
- 遅いときは、待たずに一時停止や停止ができます。

**`return` で抜けるループを飛ばすとき**: `for (int x : a) if (x < 0) return false;` のような行では、次の行に `Run to Cursor` をしても、`return` したときは止まらず、プログラムが最後まで走ることがあります。`F10` が遅いときは、次のようにします。

- その行と次の行の両方にブレークポイントを置いて、`Shift` + `F11` を押します。`return` すれば呼び出し元で、ループが終われば次の行で止まります。外側のループの中では、次の周のその行で止まることもあります。
- 再帰の行では、内側の呼び出しで先に止まります。その関数の中のブレークポイントを外してから、`F10` を押して待ちます。
- `main` では `Shift` + `F11` を使えません。`return` を別の行に分け、そこと次の行にブレークポイントを置いて、デバッグをやり直します。

#### 変数と配列を見る（Windows）

Windows では、VS Code でプログラムが止まるたびに、変数と配列の中身が `Debug` タブの右側に、問題名の高さから画面の下まで出ます。見たい変数の登録や、ソースへの書き足しは要りません。macOS ではまだ使えません。

```text
main
  n = 4    m = 5    ans = 12

  a = {1, 2, 0, 2, 3}

  dp                       cols 2–5 / 8
  0 │ …  0      1    2      3  …
  1 │ … 10  10000   30     40  …
  2 │ … 15     -1  350  99999  …

▶ G  200 × 200
```

一番上に `main`、その下に今止まっている関数の変数を出します（ラムダ式の見出しは `lambda`）。止まった場所でまだ宣言していない変数と、関数の外で宣言した変数は出ません。

2 次元以上の配列は 1 行ずつ並べ、行の番号を左に付けます。最初に出すのは 5 行までで、行数は配列ごとに変えられます。`vector<string>` や `vector<vector<char>>`、`char s[10][10]` は、引用符と空白を省いて盤面のように並べます。

入りきらない部分は `…` になります。上や下にも行があるときは、行の番号の横が `↑` や `↓` になります。続きは、マウスでもキーでも見られます。`cols 2–5 / 8` は、8 列のうち、0 から数えて 2〜5 列目を出しているという意味です。空の行は `{}` と出ます。

配列や関数の名前をクリックすると、折りたたみます。`▶ G  200 × 200` は、折りたたんだ 200 行 200 列の配列です。行によって長さが違うときなどは、`200 × …` のように出ます。もう一度クリックすると、元の表示に戻ります。

`vector` のほかに、`int a[100]` のような配列、`array`・`deque`・`queue`・`stack`・`priority_queue`・`bitset` も、同じ操作で見られます。`vector<deque<int>>` や `vector<int> g[100005]` のように、これらを組み合わせたものも出ます。並び方は、型によって決まっています。

```text
  st = {5, 4, 3}
  pq = heap {9, 5, 8, 1}
  s = abc·····
  b = 00101101
```

| 型 | 並び方 |
| --- | --- |
| 配列・`array`・`deque` | 添字の順 |
| `queue` | 左端が `front` |
| `stack` | 左端が `top` |
| `priority_queue` | 前に `heap` と付く。左端が `top` で、その後ろは内部の並び（取り出す順ではない） |
| `char s[8]`・`array<char, 8>` | 文字を続けて並べる。`'\0'` から後ろも出し、表示できない文字は灰色の `·` にする |
| `bitset` | `0` と `1` を続けて並べる。右端が 0 ビット目 |

- `queue` や `stack` の中が配列のときは、0 行目が `front` や `top` です。
- 長い `bitset` は、最初に右端（0 ビット目の側）を出します。範囲は `bits 58–0 / 1000` のように、ビットの番号で出ます。
- `vector<priority_queue<int>>` と `priority_queue<vector<int>>` は、どちらも名前の後ろに `heap` と付く表になります。行の中と行どうしのどちらが `heap` の並びかは、表示では分かりません。

配列にマウスを乗せると、動かすためのバーとボタンが出ます。

```text
▼ wide  ↕  ↥  ━━━───────────────────────────────────────────
    0 │    0     1     2     3     4     5     6     7  …   ┃
    1 │ 1000  1001  1002  1003  1004  1005  1006  1007  …   │
    2 │ 2000  2001  2002  2003  2004  2005  2006  2007  …   │
    3 ↓ 3000  3001  3002  3003  3004  3005  3006  3007  …   │
  ──────────────────────────────────────────────────────────
```

| マウスの操作 | 動作 |
| --- | --- |
| 1 次元の配列の値をドラッグ | 左右に動かす |
| 名前の横のバーをドラッグ | 左右に動かす |
| 右端のバーをドラッグ | 上下に動かす |
| バーの空いている所をクリック | 1 画面分動かす |
| 行の下の線をドラッグ | 出す行数を変える。ダブルクリックで最初の 5 行までに戻る |
| `↕` / `↥` をクリック | 全部の行を出す / 最初の 5 行までに戻す |
| 名前をクリック | 配列や関数を折りたたむ・開く |
| 値をクリック | 配列を選ぶ（名前の色が変わる） |
| ホイール | マウスのある側（詳細か変数）を上下に動かす |
| 配列の右端のバーの上でホイール | その配列だけを上下に動かす |
| 名前の横のバーの上でホイール、`Alt` を押しながらホイール | その配列だけを左右に動かす |
| 変数の欄の右端のバーをドラッグ | 変数の全体を上下に動かす |

- 行の下の線を画面の下端まで引っ張って待つと、行が増え続けます。長く待つほど速くなります。
- 行数を決めた配列は、後で行が増えても、その行数までしか広がりません。`↕` で全部の行を出した配列は、増えた分も出します。
- 画面より高くした配列では、途中を見ている間も、名前とバーが一番上に残ります。
- 回し始めたホイールは、途中で別の配列がマウスの下に来ても、同じものを動かし続けます。マウスを別の場所へ動かして、回すのを少し止めると、そこにあるものに変わります。すぐ隣へ動かしたときは、手の揺れと見分けるため、変わるまでに 1 秒かかります。

| キー | 動作 |
| --- | --- |
| `V` | 変数を出す・隠す |
| `[` / `]` | 前 / 次の配列を選ぶ |
| `H` / `L` | 選んだ配列を左 / 右に動かす |
| `K` / `J` | 選んだ配列を上 / 下に動かす |

- `V` と `H` / `J` / `K` / `L` は大文字（`Shift` を押しながら）です。`[` と `]` は、`Shift` を押さずに使います。
- どのキーも、対象のサンプルの `Debug` タブを見ているときだけ効きます。小文字の `h` / `j` / `k` / `l` と矢印は、いつもどおり問題とサンプルを移動します。
- 何も選んでいないときの `H` / `J` / `K` / `L` は、一番上に見えている配列を動かします。
- 1 次元の配列をキーで動かすと、1 秒だけ、出している範囲（`5–13 / 200` など）が右端に出ます。`bitset` では左端に出ます。
- 選んだ配列、見ている位置、行数、折りたたみは、ソースごとに、atc を閉じるまで残ります。ステップ実行しても、コードを直してデバッグをやり直しても、別の問題を見てから戻っても同じです。ただし、`vector` を `stack` や `bitset` に変えたときのように、並ぶ向きが変わると、その向きの位置だけは初めに戻ります。
- ステップ実行で上の配列の行が増えても、見ていた行は同じ場所に残ります。
- 上下に動かしている間、列の幅は広がるだけです。動かし終わると、出ている値に合わせて 1 度だけ狭くなります。左端の列は変わりません。その後、右に空きが残ることがありますが、左右に動かすと詰まります。
- 値がまだ届いていない所には、`Loading…` と出ることがあります。
- 詳細と変数の間の線は、マウスで左右に動かせます。マウスを乗せると線が光ります。ダブルクリックで半分ずつに戻ります。どちらの側も 30 桁より狭くはなりません。動かした位置は、atc を閉じるまで残ります。
- 端末の幅が狭いとき（詳細の欄が 80 桁より狭いとき）は、詳細と変数を並べて出せません。最初は `Input` などの詳細を出し、`V` で変数と入れ替えます。
- `V` で選んだ表示は、atc を閉じるまで残ります。続けて押すと、押すたびにすぐ切り替わります。
- 続行してプログラムが動いている間は `Running...` と出ます。デバッグが終わると、変数の欄は閉じます。
- 状態の横に `(outdated)` と出ている間は、変数も、保存する前のソースで作ったプログラムのものです。

出せるのは、整数・小数・`bool`・文字・`string`・`pair`・AtCoder Library の modint と、それらを入れた上の配列の仲間です。値の代わりに次の表示が出ることがあります。

| 表示 | 意味 |
| --- | --- |
| `(unsupported)` | まだ対応していない型。`map`・`set`・`list`・`tuple`・自分で作った `struct` など。関数の引数の `int a[]` も、長さが分からないので出ない |
| `(limit exceeded)` | 一度に読める量を超えた。PC が重く、時間内に読めなかったときにも出る。配列なら、選ぶか、ほかの大きい配列を折りたたむと、中身が出ることがある。下や横へ動かした後に出たら、`K` かホイールで上へ動かすか、名前をクリックして折りたたんで開き直すと、最初の位置に戻って読み直す |
| `(unreadable)` | 読めなかった。まだ初期化していない変数など |
| `(unreadable: too deep)` | 再帰が深く、`main` の変数まで届かなかった。PC が重いときは、再帰が浅くても出ることがある |
| `Variables are not available` | 変数を取れなかった。デバッグはそのまま続けられる |

- PC が重いために `(limit exceeded)` や `(unreadable: too deep)` が出たときは、次に止まったときに読み直します。同じ場所に止まったまま読み直すには、どれかの配列の名前をクリックして折りたたみ、もう一度クリックして開きます。配列を大きく動かしたときにも読み直しますが、少し動かしただけでは読み直しません。
- 初期化する前の変数（`int n;` の直後など）や、関数や `{ }` を抜ける直前の変数には、意味のない値が出ることがあります。
- 同じ関数の別の `{ }` にある、同じ深さ・同じ名前の配列（2 つの `for` の中の `cnt` など）は、見ている位置・行数・折りたたみを共有します。
- ループや宣言と同じ行から呼んだ関数の中では、呼んだ側の変数が一時的に出ないことがあります。例えば `rep(i, n) if (ok(i)) {` から `ok` に入っている間の `i` です。戻って次の行へ進むと出ます。
- `cpp_flags` に `-D_GLIBCXX_DEBUG` を付けていると、`vector`・`deque`・`queue`・`stack`・`priority_queue`・`bitset` は `(unsupported)` になります。

### Command Palette

`:` で Command Palette を開きます。文字を入力して絞り込み、`↑` / `↓` で選び、`Enter` で実行します。`j` / `k` を含む文字キーは検索 query へ入力されます。`Backspace` で入力を消し、`Esc` で閉じます。

利用できる操作は次のとおりです。

| 操作 | 内容 |
| --- | --- |
| `Run Tests` | 選択中の問題をテスト |
| `Submit` | 提出画面を開く |
| `Open Source` | ソースを選んでエディタで開く |
| `Open Template` | テンプレートを開く |
| `Toggle Debug` | C++ Debug mode を切り替える |
| `Toggle Side Pane` | side pane の表示を切り替える |
| `Change Side Pane Mode` | `Samples` / `Submissions` を切り替える |
| `Start Stress` | Stress Test を開始 |
| `Stop Stress` | 実行中の Stress Test を停止 |
| `Initialize Stress` | Stress Helper を作成 |
| `Debug Sample` | 選択中のサンプルを VS Code でデバッグ |
| `Stop Debugging` | デバッグを終えるか、その結果を消す。対象を選んでいなくても使える |
| `Refresh Contest` | 問題情報と公式サンプルを更新 |
| `Switch Contest` | workspace 内の別 Contest を開く |
| `Back to Workspace Home` | Workspace Home へ戻る |

`Switch Contest` と `Back to Workspace Home` は workspace から開いた Contest でのみ利用できます。
現在の状態で使えない操作は、理由とともに unavailable と表示されます。

`Refresh Contest` は AtCoder から問題情報と公式サンプルを更新し、ソースは上書きしません。開始後は途中でキャンセルできません。詳しいファイルの扱いは[ワークスペースの refresh](workspace.md#refresh)を参照してください。

### ソースを開く

Command Palette の `Open Source` では、`↑` / `↓` または `j` / `k` で C++ / Python を選びます。

- ソースがある場合: `Enter` で開く
- ソースがない場合: `i` の `Create & Open` でテンプレートから作成して開く
- 戻る場合: `Esc`

既存のソースは上書きされません。エディタを自動で開けない場合は、Contest フォルダの `A.cpp` や `A.py` を直接編集してください。

## Testing と User Input

`r` または `Run Tests` を実行すると、画面下部に compile、実行、判定の状態が表示されます。`Accepted`、`Wrong Answer`、`Runtime Error`、`Time Limit Exceeded`、`Compile Error` などの結果を確認できます。

任意の入力を試すには、`Samples` pane の `+ New Input` をクリックします。

1. 入力欄へ stdin を入力する
2. `Ctrl+S` または `[Save]` で保存する
3. `[Run]` でその入力だけを実行する
4. 後から変更する場合は `[Edit]` を選ぶ
5. 編集を取り消す場合は `Esc` または `[Cancel]`

編集中は文字、改行、tab のほか、矢印、`Home`、`End`、`Backspace`、`Delete` を使えます。`[Run]` は、編集中なら現在の内容をそのまま実行します。

User Input には expected output がないため、AC / WA の比較は行いません。終了状態、stdout、stderr を確認してください。

削除するには `×` をクリックし、確認のためもう一度 `×` をクリックします。保存した入力ファイル自体が削除されます。

外部エディタで User Input を変更した場合は、問題を開いたとき、編集を始めたとき、または実行するときに読み直します。TUI で編集中の内容は外部の変更で置き換えません。

詳しい判定方法と保存先は[テストと Watch](testing.md)を参照してください。

## Stress Test

| キー | 操作 |
| --- | --- |
| `S` | Stress Test を開始 |
| `i` | 不足している Stress Helper を作成 |

初回は Generator と Brute Force の準備が必要です。`i` で作成し、エディタで内容を書いてから `S` を押します。実行中は `S` で再度開始するのではなく、Command Palette の `Stop Stress` で停止します。

反例が見つかると保存され、以後の `r` でも公式サンプルの後に実行されます。詳しくは[ストレステスト](stress.md)を参照してください。

## Submission

`t` または Command Palette の `Submit` で提出画面を開きます。

1. `↑` / `↓` または `j` / `k` で提出するソースを選ぶ
2. `Enter` で提出する
3. 提出しない場合は `Esc` で戻る

Python の runtime は設定の `submit.python_runtime` を使用します。TUI から一時的に変更することはできません。提出には [AtCoder 認証](authentication.md)が必要です。

### 提出結果を確認する

結果の追跡が始まると、提出画面を閉じた後も確認が続きます。画面下部に最新の提出の状態が表示されます。`v` で `Submissions` に切り替えると、現在の Contest について、この TUI セッション中の提出履歴を確認できます。

| 表示 | 意味 | 再提出 |
| --- | --- | --- |
| `Unknown` | 送信（POST）の結果が不明で、AtCoder が提出を受理したか確認できなかった | 同じ Contest ID・task ID への再提出が制限される |
| `Untracked` | AtCoder は提出を受理したが、提出 ID を特定できなかったか、結果を追跡できなかった | この状態による再提出制限はない |

送信前の提出一覧を取得できなかった場合は、AtCoder に受理されても、提出 ID の探索と結果の取得を省略して `Untracked` になることがあります。

`Unknown` の制限は、その TUI セッション内に限られます。同じワークスペース内で Contest を切り替えたり、Workspace Home に戻ったりしても続きます。

どちらの表示でも、atc-rs は自動で再送しません。別プロセスから提出する場合や再起動後も、次に提出する前にブラウザで AtCoder の `My Submissions` を確認してください。

## マウス操作

- `Samples` pane の行をクリック: ケースを選択
- `Samples` pane 上で wheel: ケースを移動
- `+ New Input`、`[Edit]`、`[Save]`、`[Run]`、`[Cancel]`、`×` をクリック: User Input を操作
- detail pane 上で wheel: 詳細を scroll
- detail の scrollbar をクリックまたは drag: scroll 位置を変更
- detail の section heading をクリック: section を折りたたみ・展開
- デバッグ中の詳細と変数の間の線を drag: 幅を変更。ダブルクリックで半分ずつに戻す（Windows）
- デバッグ中の変数の配列: バーや下の線の drag で位置と行数を変更。名前をクリックで折りたたみ・展開（Windows。[変数と配列を見る](#変数と配列を見るwindows)）

modal や Command Palette を開いている間は、背後のマウス操作を受け付けません。

## 設定変更が反映されるタイミング

Global Settings、Global Config、Workspace Configを変更した場合は、Contestを開き直すと反映されます。Settingsの一覧は保存直後に更新されますが、開いているContestのsnapshotは変わりません。`Refresh Contest`だけでは実行設定や認証情報を読み直しません。

テンプレートの内容は、次に新しいソースを作成するときのファイル内容が使われます。既存のソースは変更されません。
