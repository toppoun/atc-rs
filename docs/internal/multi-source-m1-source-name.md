# 複数ソース対応 M1: ソース名の規則と連番の生成

開発者向け。2026-12-09 に `2e43103` の上で実装した M1 の記録と、[src/source_name.rs](../../src/source_name.rs) の契約です。M1 はファイルシステムに触れない純粋関数のモジュールと単体テストだけで、本番の経路からはまだ呼ばれません。利用者に見える動作は変わりません。

**状態（2026-12-09 追記）** — M2 で、`parse_source_name` を通常 Watch・Plain Watch の保存の認識と実行直前のソース名の再検証に接続し、正規ソースを明示する `primary_source_name` を追加しました。10 章の M2 の注意は [M2 の記録](multi-source-m2-execution-and-watch.md)で実装済みです。12 章の Stress Helper の大小文字の別名は、M2 で実体の比較により扱いを決めました（M2 の記録の 10 章）。以下の本文は M1 時点の記録です。

背景と M2 以降の構想は[複数ソース対応と User Input 改善の調査](multi-source-and-user-input-study.md)を参照してください。調査の提案と M1 で確定した仕様が異なる場合は、この文書が優先します。違いは [9 章](#9-調査文書の提案との違い)にまとめます。

同日の M1 の独立レビューで指摘された 4 件（Medium 1 件、Low 3 件）を反映済みです。Stress Helper の除外を判定順の 2 番目に加え（3 章）、アロケーションの記述を訂正し（4 章）、非 ASCII のラベルとラベル削除による再分類のテストを追加しました（11 章）。

## 1. 範囲

| 区分 | 内容 |
| --- | --- |
| M1 で実装 | ファイル名の解析（`parse_source_name`）、ファイル名の構築（`SourceName` が持つ名前と内部の `compose_file_name`）、次に作る名前の計算（`next_source_name`）、名前の上の衝突回避、単体テスト |
| M1 の対象外 | ディレクトリの列挙、存在の確認、リンク・reparse point の実体の確認、ファイルの読み書き、テンプレートの読み込み、ソースの作成と作成時の競合処理、Watch の受付、ソースの選択状態、`RunRequest`・`RunTarget`・スケジューラ・Open Source・Submit・CLI・TUI・User Input の変更、永続的な管理情報 |
| 既存コードの変更 | [src/main.rs](../../src/main.rs) のモジュール登録。[src/stress.rs](../../src/stress.rs) に Stress Helper の接尾辞の定数 `GENERATOR_FILE_SUFFIX`（`_gen.py`）と `BRUTE_FILE_SUFFIX`（`_brute.py`）を置き、[src/commands/stress.rs](../../src/commands/stress.rs) の `stress_file_targets_at` と `build_request` のパスの組み立てをこの定数に置き換えた（組み立てる文字列は同じで、動作は変わらない）。既存の検証関数は変更せずに呼び出す |

## 2. 命名規則

| 種類 | 形式 | 例 |
| --- | --- | --- |
| 正規ソース | `<index>.<extension>` | `D.cpp`、`D.py` |
| 連番ソース | `<index>.<number>.<extension>` | `D.2.cpp`、`D.3.py` |
| 名前付きソース | `<index>.<name>.<extension>` | `D.retry.cpp`、`D.editorial.py` |

- **問題ラベル（`<index>`）** — Contest メタデータのラベルを文字列のまま使う。`A`〜`G` などの形を仮定しない（`A1`、`Ex`、`1`、`053`、ピリオドを含むラベルも同じ扱い）。ラベル自体の検証は既存の `workspace::validate_problem_index` に従い、呼び出し元が渡したラベルでもこの検証を通らないものとは照合しない。
- **拡張子** — `Language::extension` と完全一致（`cpp`、`py`）。大小文字を変換しない。
- **別解名（`<number>` / `<name>`）** — ASCII の英数字・`_`・`-` だけで 1〜32 文字。大小文字を区別する。ピリオド、空白、ASCII 以外の文字は使えない。ラベルの規則とは別の規則で、ラベルには適用しない。
- **連番** — 別解名のうち、ASCII の 10 進数字だけで、先頭が `0` でなく、2 以上で、32 桁以下のもの。値は `u128` で持つ。範囲は 2 から 32 桁の 9 まで。9999 などの追加の上限はない。それ以外の有効な別解名は名前付きソースになる。

| ファイル名 | 分類 |
| --- | --- |
| `D.cpp` | Primary |
| `D.2.cpp` | Numbered(2) |
| `D.100.cpp` | Numbered(100) |
| `D.1.cpp` | Named("1") |
| `D.02.cpp` | Named("02") |
| `D.0.cpp` | Named("0") |
| `D.retry.cpp` | Named("retry") |

32 文字の上限は連番の 32 桁の上限と一致するので、33 桁以上の数字列は別解名として無効になり、ソースとして扱われない。

## 3. 解析の手順と優先順位

`parse_source_name(labels, file_name)` は、まず名前の形を確かめ、外れれば `None`（ソースではない）を返す。

1. ファイル名が UTF-8 で、既存の `workspace::validate_path_component` を通る。これは `workspace::source_file_path` がソース名に使う検証と同じで、空、`.` / `..`、区切り文字、制御文字、Windows で使えない文字、末尾の空白・ピリオド、予約デバイス名を拒否する。
2. 最後のピリオドで拡張子を分け、`Language::ALL` から拡張子が完全一致する言語を選ぶ。

続いて、次の表で最初に当てはまる規則が結果を決める。「既知のラベル」は渡されたラベルのうち既存のラベル検証を通るもの。ラベルの並び順には依存しない（ラベルを 1 回たどって一致をすべて記録し、その後で順位どおりに適用する）。

| 順位 | 条件 | 結果 |
| --- | --- | --- |
| 1 | 拡張子を除いた stem が既知のラベルと完全一致 | そのラベルの正規ソース |
| 2 | ファイル名が既知のラベルの Stress Helper（`<label>_gen.py`、`<label>_brute.py`）と完全一致 | 対象外 |
| 3 | stem を最後のピリオドで分けた前半が既知のラベルと完全一致し、後半が有効な別解名 | そのラベルの別解ソース。別解名を連番か名前付きに分類する |
| 4 | それ以外 | 対象外 |

ラベルが `A` と `A.2` の場合:

| ファイル名 | 結果 | 決めた規則 |
| --- | --- | --- |
| `A.2.cpp`、`A.2.py` | `A.2` の正規ソース | 1 |
| `A.2_gen.py`、`A.2_brute.py` | 対象外 | 2 |
| `A_gen.py`、`A_brute.py` | 対象外 | 2 |
| `A.3_gen.py` | `A` の名前付きソース `3_gen`（`A.3` はラベルではない） | 3 |
| `A.2.retry.py` | `A.2` の名前付きソース `retry` | 3 |
| `A.2_gen.cpp` | `A` の名前付きソース `2_gen`（Stress Helper は Python だけ） | 3 |

`A.2_gen` 自体がラベルなら、`A.2_gen.py` は規則 1 で `A.2_gen` の正規ソースになる。

- **正規ソースが最優先** — ラベル `A` と `A.2` があるとき、`A.2.cpp` は `A.2` の正規ソースで、`A` の連番 2 ではない。既存の正規ソースの互換性を保つため、Stress Helper の除外より先に判定する。
- **Stress Helper はメタデータのラベルの分だけ除外する** — `_gen.py` や `_brute.py` で終わる名前を一律には除外しない。ラベル `A` だけなら `A.2_gen.py` は `A` の名前付きソース `2_gen`。照合は大小文字を区別する完全一致で、`A.2_GEN.py` は除外しない。接尾辞は Stress の経路と同じ `crate::stress` の定数を使い、規則を二重に持たない。
- **最初のピリオドでは分けない** — ラベル `B.x` だけがあるとき、`B.x.y.cpp` は `B.x` の名前付きソース `y`。`B.cpp` や `B.y.cpp` はソースではない。
- **正規表現でラベルを推定しない** — 照合先は常に渡されたラベルの集合。
- **ソースではない名前の例** — `_D.cpp`、`D_gen.py`、`D_brute.py`、`D.cpp~`、`.D.cpp.swp`、`#D.cpp#`、`.#D.cpp`、`D.cpp.tmp`、`tempCodeRunnerFile.py`、`.atc-refresh-*`、`.atc-stress-init-*`、`D.retry.v2.cpp`、`D.別解.cpp`、`D.CPP`、`d.cpp`（ラベルが `D` の場合）、UTF-8 でない名前。
- **互換性** — 既存の規則で有効なラベルの正規ソースは、形にかかわらず正規ソースのまま。例えばピリオドで始まるラベル `.x` は既存の検証を通るので、`.x.cpp` は `.x` の正規ソースとして扱う（調査の「ピリオドで始まらない」規則は採らない）。

## 4. 型と API

| 項目 | 内容 |
| --- | --- |
| `SourceName` | 検証済みのソース名。フィールドは非公開で、`parse_source_name` と `next_source_name` だけが作る。ファイル名を 1 つの `String` で持ち、`index()`・`stem()`・`variant()` はその部分文字列を返す。`file_name()` は保持した名前をそのまま返すので、取り出すたびに組み立て直さない。`Clone`・`PartialEq`・`Eq`・`Debug` を実装する。`Language` が `Hash` を実装していないので `Hash` は実装しない |
| `SourceVariant<'a>` | `Primary`、`Numbered(u128)`、`Named(&'a str)`。`SourceName::variant()` が返す参照の型で、これから `SourceName` は作れない |
| `parse_source_name(labels, file_name: &OsStr) -> Option<SourceName>` | 3 章の規則。`labels` は `IntoIterator<Item = &str>`（例: `problems.iter().map(\|p\| p.index.as_str())`）。ディレクトリの列挙結果や通知のパスの `file_name()` をそのまま渡せるように `&OsStr` を受け取り、UTF-8 でなければ `None` |
| `next_source_name(labels, index, language, sources, reserved) -> Result<SourceName, NextSourceNameError>` | 5・6 章の規則。`labels` は 2 回以上たどるので `Clone` が必要。`sources` は `&SourceName`、`reserved` は `&OsStr` の列で、型の違いで取り違えを防ぐ |
| `NextSourceNameError` | `UnknownProblem`、`NumberExhausted`、`InconsistentName`（8 章） |

- **解析と構築の一致** — 解析した値は入力の名前そのものを持つ。生成する名前は内部の `compose_file_name` で組み立て、同じ `classify` で解析し直し、問題・言語・variant が要求と一致したときだけ返す。テストでは、解析した各部分から `compose_file_name` で組み立てた名前が元の名前と一致することを確認する。
- **アロケーション** — 解析は割り当てなしではない。M1 では性能の最適化をしていない。
  - `classify` が呼ぶ既存の `validate_path_component` は、内部の `validate_workspace_path_component` で最初のピリオドまでの部分を `to_ascii_uppercase()` で複製する。前段の検査（空、区切り文字、禁止文字、末尾）を通った名前では、判定のたびに少なくとも 1 回割り当てる。検証で拒否した名前では、エラーの文字列と `io::Error` も作る。
  - 一致したラベルの検証（`validate_problem_index`）も同じ関数を通るので、正規ソース・Stress Helper・別解の所有者として一致したラベルごとに 1 回割り当てる。
  - `parse_source_name` は、受理したときにファイル名をもう 1 回複製する。
  - `next_source_name` の予約名の照合はバイト列のままで割り当てない。ただし既存ソースと候補を `classify` で解析し直すたびに上の割り当てが起き、候補の名前の組み立てと予約番号の集合でも割り当てる。
  - Watch の受信箱で使うときの検討事項は [10 章](#10-後続フェーズで使うときの注意)の M3 にまとめる。
- **公開範囲** — すべて `pub(crate)`。本番の経路から使われるまでは、既存の `attempt`・`user_input` と同じく `#[cfg_attr(not(test), allow(dead_code))]` をモジュール宣言に付ける。モジュール内の項目はすべてテストから使われるので、テストのビルドでは dead_code の警告を抑えていない。

## 5. 連番の生成

- 正規ソースを番号 1 とみなす。同じ問題・同じ言語の正規ソースと連番ソースの最大番号を求める。
- どちらもなければ正規ソース。あれば最大番号 + 1。
- 名前付きソース（`1`、`0`、`02`、`retry` など）は数えない。C++ と Python、問題どうしは独立。
- 途中の番号は埋めない。削除した番号は記録しないので、末尾の番号を消せば再び使われる。永続的なカウンタや管理用のメタデータは持たない。
- `sources` の各要素は、渡された `labels` で解析し直してから数える。古いラベルで解析した値（例: ラベル `A.5` が増える前の「`A` の連番 5」の `A.5.cpp`）は、現在のラベルでの意味（`A.5` の正規ソース）で扱う。

| 現在の C++ ソース | 次に作る名前 |
| --- | --- |
| なし | `D.cpp` |
| `D.cpp` | `D.2.cpp` |
| `D.cpp`、`D.2.cpp` | `D.3.cpp` |
| `D.cpp`、`D.4.cpp` | `D.5.cpp` |
| `D.2.cpp` だけ | `D.3.cpp` |
| `D.retry.cpp` だけ | `D.cpp` |
| `D.02.cpp`、`D.1.cpp` | `D.cpp` |
| `D.py` だけ | `D.cpp` |

## 6. 衝突回避

候補の名前が使えない場合は、番号を 1 ずつ進めて最初の使える名前を返す。次の名前は使えないものとして扱う。

| 予約の理由 | 例 |
| --- | --- |
| `reserved` に ASCII の大小文字を無視して一致する名前がある | `D.2.cpp`、`d.2.cpp`、`D.2.CPP` があれば `D.2.cpp` を作らない。`d.cpp` だけがあれば `D.cpp` ではなく `D.2.cpp` |
| 別の問題の正規ソースの名前と ASCII の大小文字を無視して一致する（ファイルがなくても予約） | ラベル `A` と `A.2`（または `a.2`）があれば、`A` の次の名前に `A.2.cpp` を使わず `A.3.cpp` |
| 解析し直すと別の問題・言語・variant になる | 上の規則で先に除かれるので通常は起こらない。起きた場合も衝突として飛ばす |

- **2 つの集合の区別** — `sources` は最大番号の計算に使う有効なソース（通常は通常ファイルだけを解析したもの）。`reserved` は衝突回避に使うディレクトリの全エントリ名で、通常ファイル、ディレクトリ、シンボリックリンク、そのほかの種類、UTF-8 でない名前を含める。通常ファイルでないエントリは番号の計算に入れないが、同じ名前は作らない。例えばディレクトリの `D.5.cpp` は最大番号を上げず、ディレクトリの `D.2.cpp` は 2 を飛ばさせる。
- **大小文字** — 解析では大小文字を区別する（`d.cpp` はラベル `D` のソースではない）。生成では保守的に ASCII の大小文字を無視して衝突とみなす。大小文字を区別しないファイルシステム（macOS の既定の APFS、Windows の NTFS）と、Windows・macOS の間でのファイルの移動を考慮した規則。
- **UTF-8 でない名前** — `OsStr::as_encoded_bytes` のバイト列で照合する。生成する名前は UTF-8 なので、ASCII の大小文字を無視しても UTF-8 でない名前とは一致しない。照合で失敗や panic はしない。
- **整数の境界** — 番号は `u128`、上限は 32 桁の 9。最大番号 + 1 や衝突回避中の番号が上限を超えたら `NumberExhausted`。加算は `checked_add` で、番号は常に最大番号より大きい値から進むので巻き戻らない。
- **終了** — 衝突で飛ばすのは予約された番号の数だけなので、ループは高々「予約された番号の数 + 1」回で終わるか、上限で止まる。
- **決定性** — 結果は入力の順序に依存しない（最大値と集合の所属だけを使う）。同じ入力には同じ結果を返す。

## 7. ファイルシステム操作との責務境界

M1 の衝突回避は、渡された名前の集合に対する計算上の保証だけです。計算から作成までの間に別のプロセスやエディタが同じ名前を作る競合は防げません。実際に作る段階（M4）は、次を満たす必要があります。

- Contest ディレクトリを、リンクをたどらずに列挙する。種類の判定もリンクをたどらない。
- 通常ファイルだけを `parse_source_name` で解析して `sources` にし、全エントリの名前を `reserved` に渡す。
- 作成は既存の no-clobber の操作（`workspace::create_source_file` の `create_new`、または `safe_file::install_noclobber`）で行う。`SourceName::stem()` が `create_source_file` の `name` になる。
- `AlreadyExists` などで作れなかった場合は、列挙からやり直して名前を計算し直す。回数に上限を設け、超えたらエラーにする。既存のエントリを上書き・置換・削除しない。

次は M1 では考慮していない。作成時の `create_new` が最後の防御になる。

- ASCII 以外の大小文字の違い（Unicode の大文字小文字の対応）と Unicode 正規化（macOS の NFD など）。別解名は ASCII に限るので影響はラベルが ASCII 以外を含む場合に限られる。
- Windows の 8.3 形式の短い名前、Win32 API が末尾のピリオド・空白を取り除く別名、ハードリンクなど、ファイルシステム固有の別名。

## 8. エラー条件

| 関数 | 条件 | 結果 |
| --- | --- | --- |
| `parse_source_name` | 3 章の規則に合わない（UTF-8 でない、安全なパス要素でない、拡張子が違う、ラベルが未知・無効、既知のラベルの Stress Helper、別解名が無効、大小文字の違いを含む） | `None` |
| `next_source_name` | `index` が `labels` にない、または既存のラベル検証を通らない（大小文字だけ違うものも未知とする） | `UnknownProblem` |
| `next_source_name` | 最大番号 + 1、または衝突回避中の番号が 32 桁を超える | `NumberExhausted` |
| `next_source_name` | 組み立てた名前が解析できない | `InconsistentName`。有効なラベルでは起こらない防御用で、panic の代わりに返す |

エラーの表示文字列はファイル名やラベルを含まない。呼び出し側が文脈を付ける。

## 9. 調査文書の提案との違い

| 項目 | [調査](multi-source-and-user-input-study.md)の提案 | M1 で確定した仕様 |
| --- | --- | --- |
| 連番の上限 | 「例えば 9999」 | 32 桁まで（`u128`）。追加の数値上限なし |
| 規則 1「ピリオドで始まらない」 | 明示的な規則 | 採らない。既知のラベルとの照合で同じ効果があり、既存の規則で有効なピリオドで始まるラベルの正規ソースは互換性のため維持する |
| 関数名と戻り値 | `next_source_stem` | `next_source_name`。検証済みの `SourceName` を返し、`stem()` で作成用の名前を取り出す |
| 衝突回避 | 作成時の `AlreadyExists` で列挙からやり直す。ラベル衝突は作成時に飛ばす | 名前の計算の段階で、全エントリ名（通常ファイル以外を含む）と別の問題の正規ソース名を ASCII の大小文字を無視して予約する。作成時のやり直しは M4 に残る |
| 解析の入力 | 文字列のファイル名 | `&OsStr`。UTF-8 でない名前は対象外 |
| Stress Helper | `D_gen.py`、`D_brute.py` を対象外の例に挙げるだけで、判定の順位は定めていない。ピリオドを含むラベル（`A` と `A.2`）では、`A.2_gen.py` が `A` の名前付きソースとして解析される | 3 章の順位 2 で、既知のラベルの Helper と完全一致する名前を除外する。正規ソースとの完全一致はその前に判定する |
| 既存ソースの扱い | 列挙時の解析結果 | 生成時に現在のラベルで解析し直す |

一致している点: 既知のラベルとの照合（調査の P2）、完全一致の優先、最後のピリオドでの分割、別解名の文字種と長さ、`D.1` / `D.02` を名前付きとして連番から除くこと、最大番号 + 1、永続カウンタを持たないこと。

## 10. 後続フェーズで使うときの注意

- **M2（実行要求・Watch）**
  - `RunRequest` には `SourceName`（または `file_name()` と `language()` の組）を持たせる。Executor は物理実行の直前に、現在のメタデータのラベルで `parse_source_name` をやり直し、問題・言語・variant が要求と一致することを確かめてからパスを組み立てる。
  - Watch は `build_watched_sources` / `resolve_watched_source` の完全一致の照合を、`parse_source_name(labels, path.file_name())` に置き換える。親ディレクトリが Contest ディレクトリであることの確認は呼び出し側で行う（この関数はファイル名しか見ない）。
  - CLI の正規ソースは `parse_source_name(labels, "<index>.<ext>")` で作れる。有効なラベルなら必ず正規ソースになる。
  - `HashMap` のキーにするには `Language` への `Hash` の追加が必要。
- **M3（Cross-Contest Watch）** — 受信箱のロック内で `parse_source_name` を呼ぶと、通知 1 件ごとに 4 章の割り当てが起きる（ファイル名の検証で少なくとも 1 回、一致したラベルの検証ごとに 1 回、受理した名前の複製で 1 回）。接続するときは、通知の量とロックの保持時間を計測してから判断する。問題があれば、ロックの外で解析する、既存の検証と同じ規則を割り当てなしで判定する関数を `workspace` に置いて共有する（規則を二重に持たない形にする）、メタデータの読み込み時に検証済みのラベルの集合を渡す、などを検討する。ラベルの集合は Contest ディレクトリごとに持つ。
- **M4（Open Source の一覧と作成）** — 7 章の手順を守る。一覧の並び順（正規 → 連番の昇順 → 名前付きの名前順）は M1 では実装していない。
- **M5（提出）** — 提出対象の識別にも `SourceName` のファイル名を使える。読み取りは Enter 時の 1 回だけという既存の境界は変えない。

## 11. 検証

テストは [src/source_name/tests.rs](../../src/source_name/tests.rs) にある 49 件（最初の実装の 44 件と、レビュー対応で追加した 5 件）。

| 観点 | 主なテスト |
| --- | --- |
| 正常な解析 | `classification_table_from_the_specification`、`labels_are_taken_from_metadata_without_assuming_their_shape`、`labels_with_periods`、`exact_label_match_wins_over_an_alternate_reading`、`alternate_names_of_one_and_thirty_two_characters`、`non_ascii_labels_keep_utf8_byte_boundaries`（追加。`問題`、`問題.β`、`Ω` の正規・連番・名前付きで `index()`・`stem()`・`variant()`・`language()`・`file_name()` と往復を確認。各ラベルはバイト数と文字数が異なる） |
| 判定の順位と Stress Helper | `stress_helpers_of_known_labels_are_excluded_before_alternates`、`only_helpers_of_labels_in_the_metadata_are_excluded`、`a_label_shaped_like_a_helper_keeps_its_primary_source`（すべて追加。ラベルの並び順を入れ替えて確認） |
| 不正な解析 | `invalid_alternate_names_are_rejected`、`path_separators_and_traversal_are_rejected`、`control_characters_are_rejected`、`names_rejected_by_the_existing_path_component_rule_are_rejected`、`names_that_are_not_utf8_are_rejected_without_panicking`、`stress_helpers_are_not_sources`、`editor_and_tool_temporary_files_are_not_sources`、`labels_and_names_differing_only_in_ascii_case_are_not_sources` |
| 連番 | `next_name_table_from_the_specification`、`deleting_sources_never_requires_a_counter`、`languages_are_numbered_independently`、`problems_are_numbered_independently`、`thirty_two_digit_numbers_are_numbered_sources`、`no_number_follows_the_thirty_two_digit_maximum`、`stale_sources_are_read_again_under_the_current_labels`（ラベル追加の方向）、`removed_labels_reclassify_old_primary_sources`（追加。ラベル削除の方向: 旧ラベル `A`・`A.5` で `A.5` の正規ソースだった `A.5.cpp` が、現在のラベル `A` では `A` の連番 5 になり、次の名前は `A.6.cpp`） |
| 衝突 | `another_problems_primary_name_is_never_generated`、`consecutive_reserved_names_are_skipped`、`names_differing_only_in_ascii_case_are_reserved`、`entries_that_are_not_regular_files_are_reserved_but_not_counted`、`reaching_the_limit_while_avoiding_collisions_is_an_error` |
| 不変条件 | `parsing_then_composing_gives_back_the_file_name`、`random_file_names_round_trip_whenever_they_parse`（20,000 件）、`random_directories_satisfy_the_generation_contract`（2,000 ラウンド。生成名の解析結果、予約名との非衝突、最大番号の規則、飛ばした番号がすべて予約済みであること、入力順を入れ替えても同じ結果になることを、小文字化した文字列の比較による独立の判定で確認） |

乱数のテストは固定シードの xorshift で、依存関係を追加していない。

テストが検出力を持つことは、次の変更を一時的に入れて失敗することで確認した。どの確認の後も、元のファイルに戻ったことをバイト単位の比較（レビュー対応では SHA-256）で確かめた。

| 時点 | 一時的な変更 | 失敗したテスト |
| --- | --- | --- |
| 最初の実装 | 別の問題の正規ソース名の予約を外す、予約名の照合で大小文字を区別する、先頭 0 の数字を連番にする、既存ソースを解析し直さない、最初のピリオドで分割する | それぞれ 1〜9 件 |
| レビュー対応 | Stress Helper の除外をしない | `stress_helpers_of_known_labels_are_excluded_before_alternates`、`a_label_shaped_like_a_helper_keeps_its_primary_source` |
| レビュー対応 | Helper の一致を見た時点で対象外にする（正規ソースとの順位の逆転） | `a_label_shaped_like_a_helper_keeps_its_primary_source` |
| レビュー対応 | ラベルの長さをバイト数ではなく文字数で持つ | `non_ascii_labels_keep_utf8_byte_boundaries` |
| レビュー対応 | `next_source_name` で既存ソースを古い `index()` で先に絞り込む | `removed_labels_reclassify_old_primary_sources` |
| レビュー対応 | Helper の所有者のラベル検証を省く | `only_helpers_of_labels_in_the_metadata_are_excluded` |

macOS（arm64、Rust 1.97.1）で実行した結果:

| コマンド | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo check --locked --all-features` | 成功。警告は既存の `src/settings_store.rs` の 1 件だけ |
| `cargo clippy --locked --all-targets --all-features` | 成功。新しいモジュールの警告なし。既存の警告は変更していないファイルのもの |
| `cargo test --locked --all-features --no-fail-fast` | 成功。全体で 2,455 件成功、失敗 0、無視 17（既存の `#[ignore]` の 17 件）。本体の単体テストは 2,369 件成功で、M1 の 49 件を含む |
| `git diff --check` | 成功 |

`Cargo.toml` に feature の定義はないので、`--all-features` と既定の構成は同じ。

## 12. 制限と未検証事項

- Windows と Linux では実行していない。Windows 用の UTF-8 でない名前のテスト補助（`OsStringExt::from_wide`）は macOS ではコンパイルされないため未検証。非 ASCII のラベルのテストも macOS だけで実行した。
- Stress Helper の除外は大小文字を区別する。大小文字を区別しないファイルシステムでは、Stress が `A.2_gen.py` として開くファイルの実際の名前が `A.2_GEN.py` の場合があり、この名前は `A` の名前付きソースとして解析される。M2 で Watch に接続するときに扱いを決める。
- ラベル `A` と `A_gen` が両方ある場合、`A_gen.py` は規則 1 で `A_gen` の正規ソースだが、Stress は同じファイルを `A` の generator として使う。この重なりは既存の命名から来るもので、M1 では変えていない。
- Stress Helper の名前は、TUI の詳細表示（[src/tui/detail.rs](../../src/tui/detail.rs)）の説明文にも文字列として残っている。表示だけでファイルの特定には使わないので、今回は変更していない。
- 本番の経路に接続していないので、実際のディレクトリ・通知・作成との組み合わせは M2 以降で確認する。
- 7 章の Unicode の大小文字・正規化、8.3 形式などの別名は考慮していない。
- マージツールなどが作る `D.orig.cpp`、`D.bak.cpp` は名前付きソースとして解析される（調査 9 章の回帰リスク）。M2 で Watch に接続すると保存で実行されうる。
- `InconsistentName` は有効なラベルでは発生しない防御用で、テストで発生させていない。
