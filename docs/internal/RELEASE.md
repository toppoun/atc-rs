# リリース手順

開発者向けの、atc-rs のリリース手順の正本です。構成の根拠は次のファイルです。手順と食い違う場合は、ファイルを確認してからこの文書を直してください。

| ファイル | 役割 |
| --- | --- |
| [verify.yml](../../.github/workflows/verify.yml) | CI と Release で共通の検証（Reusable Workflow） |
| [ci.yml](../../.github/workflows/ci.yml) | タグを作らない検証。全ブランチへの push、Pull Request、手動実行 |
| [release.yml](../../.github/workflows/release.yml) | タグの push で検証、パッケージ作成、GitHub Release の作成 |
| [check_license_inventory.py](../../.github/scripts/check_license_inventory.py) | 依存ライセンス一覧の照合 |

タグの作成・移動・削除、push、Release の作成・削除は、ユーザーが行います。エージェントは自動で行いません。

## 流れ

1. [リリース前の確認](#リリース前の確認)
2. [バージョン更新](#バージョン更新)をコミットし、`master` に push する
3. そのコミットの [CI](#リリース前-ci) が Windows・macOS で成功したことを確認する
4. 同じコミットに [annotated tag を作成して push](#手動リリース) する
5. Release Workflow の成功後、[公開後の確認](#公開後の確認)をする
6. [Scoop と Homebrew を更新](#scoop-と-homebrew-の更新)する

## リリース前の確認

```bash
git status
git branch --show-current
git fetch origin
git log --oneline origin/master..HEAD
git log --oneline HEAD..origin/master
git rev-parse HEAD
```

- 作業ツリーに、意図しない変更や未追跡ファイルがない
- 対象は `master` のコミットで、`origin/master` と一致している（push 前なら、差分がリリースに含める内容だけである）
- 対象コミットの SHA を控える。以降の CI とタグはこの SHA で確認する
- 公開を妨げる未解決の不具合がない。直近の調査・検証記録は[内部資料の索引](README.md)から確認する
- Windows・macOS の検証状況を確認する。ローカルの結果と CI の結果は区別する。ローカルで成功しても、CI ランナーで失敗することがある（[rc14 の例](rc14-ci-failure-investigation.md)）
- 既知の制約と未検証事項を確認し、公開してよいか判断する

## バージョン更新

バージョンの更新と公開の準備は、ユーザーが明示的に依頼した場合だけ行います。

1. [Cargo.toml](../../Cargo.toml) の `[package]` の `version` を更新する
2. `Cargo.lock` のルートパッケージを更新する。依存は更新しない

   ```bash
   cargo update --workspace
   ```

3. `cargo-about` 0.9.2 を用意する（CI と同じバージョン）

   ```bash
   cargo install cargo-about --version 0.9.2 --locked --features cli
   ```

4. 依存ライセンス一覧を再生成する。一覧には `atc-rs` 自身のバージョンも載るので、依存が同じでも必要

   ```bash
   cargo about generate about.hbs -o THIRD_PARTY_LICENSES.html
   ```

5. 照合する（Windows は `python3` の代わりに `python`）

   ```bash
   cargo about generate about.hbs -o target/THIRD_PARTY_LICENSES.check.html
   ```

   ```bash
   python3 .github/scripts/check_license_inventory.py THIRD_PARTY_LICENSES.html target/THIRD_PARTY_LICENSES.check.html
   ```

6. バージョン表記と差分を確認する

   ```bash
   git grep -n "<旧バージョン>"
   ```

   ```bash
   git diff --stat
   ```

   通常、変わるのは `Cargo.toml`、`Cargo.lock`、`THIRD_PARTY_LICENSES.html` の 3 ファイルです。内部資料の過去の記録に残る旧バージョンは書き換えません。`atc --version` は Cargo のパッケージバージョンを表示します。

照合が比較するのは、クレート名・バージョン・掲載回数だけです。ライセンス本文の変化は差分で確認してください。手書きの [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) は、同梱する第三者コードを変えた場合に更新します。

## リリース前 CI

### 起動方法

| 方法 | 検証されるコミット |
| --- | --- |
| ブランチへの push（`master` と開発ブランチ） | push した先頭のコミット |
| Pull Request | Pull Request を base に統合した一時的なマージコミット |
| 手動実行 | 選んだブランチまたはタグの先頭 |

手動実行は、GitHub の Actions → **CI** → **Run workflow** でブランチを選びます。`gh` がある場合は次でも実行できます。

```bash
gh workflow run ci.yml --ref <ブランチ>
```

手動実行は、`ci.yml` が既定ブランチ（`master`）にあり、選ぶ ref にも含まれる場合に使えます。任意のコミットを検証するには、そのコミットを指すブランチを push してから実行します。

タグの push では CI は動きません。タグは Release Workflow が検証します。

実行中の CI を後から打ち切るのは、同じ Pull Request の更新と、`master` 以外の同じブランチへの新しい push だけです。別のブランチや別の Pull Request の実行は打ち切りません。`master` への push と手動実行は、それぞれ最後まで実行します。

GitHub Actions の concurrency group は大文字・小文字を区別しません。`feat/Foo` と `feat/foo` のように大文字・小文字だけが違うブランチは同じ group になり、一方の push が他方の実行を打ち切ります。ブランチ名は小文字で統一してください。

同じリポジトリのブランチから Pull Request を出すと、push と Pull Request の両方で CI が動きます。push はブランチの先頭、Pull Request は base との一時的なマージコミットを検証するので、どちらも残します。

### 検証内容

1. `validate`（Ubuntu）: `cargo-about` 0.9.2 で依存ライセンス一覧を照合する
2. `validate` の成功後、`Windows x86_64` と `macOS Apple Silicon` を並行して実行する
   - ホストのアーキテクチャの確認
   - `cargo fmt --all -- --check`
   - `cargo check --locked --all-features`
   - `cargo clippy --locked --all-targets --all-features`（警告はエラーにしない）
   - `cargo test --locked --all-features --no-fail-fast`
   - VS Code の拡張機能のテスト（`node --test`）
   - macOS だけ: 変数の型の読み方のテスト（`python -B src/debugger/adapter/values_core_tests.py`）を、Python 3.9 で動かす。Apple の LLDB に入っている Python が 3.9 のため
   - リリースビルド。Windows は `x86_64-pc-windows-msvc`（静的 CRT）、macOS は `aarch64-apple-darwin`
   - 生成したバイナリのアーキテクチャの確認

CI は配布用アーカイブを作らず、タグの照合、アップロード、公開もしません。これらは Release Workflow だけで実行します。

Rust は実行時点の stable を使い、バージョンを固定していません。ローカルより新しい版で結果が変わることがあります。

### 結果の確認

- 実行の画面で、コミット SHA がタグを付ける予定の SHA と一致する
- `validate`、`Windows x86_64`、`macOS Apple Silicon` の 3 ジョブがすべて成功している
- Pull Request の結果はマージコミットのものです。タグを付ける前に、`master` の push または手動実行の結果を確認する

### CI が失敗したとき

1. 失敗したジョブとステップを特定し、ログのテスト名とエラーを確認する
2. ランナーのイメージと `rustc -vV`（ホスト確認のステップ）を確認する
3. 手元で同じコマンドを実行する。ライセンスの照合は「Missing」「Extra」に出たクレートを確認する
4. 手元で再現しない場合は、OS、権限、ファイルシステム、パス長、タイミングの差を調べる。製品の不具合、テストの移植性、不安定なテストを区別する
5. 調査せずにテストを無効化したり、条件を緩めたりしない

一時的な失敗（ダウンロードやランナーの障害など）と判断できる場合は、**Re-run failed jobs** で同じコミットを再実行します。再実行で成功しただけのテストの失敗は、不安定性として記録してください。

## 手動リリース

### 対象コミットの確認

```bash
git fetch origin --tags
git status
git rev-parse origin/master
git show <SHA>:Cargo.toml
git tag -l "v<バージョン>"
git ls-remote --tags origin "v<バージョン>"
```

- `<SHA>` の CI が両 OS で成功している
- `<SHA>` の `Cargo.toml` のバージョンがリリースするバージョンである
- 同じ名前のタグが、ローカルにもリモートにもない。ある場合は[リリースに失敗したとき](#リリースに失敗したとき)を読む

### タグの命名と作成

タグ名は `v` + Cargo のパッケージバージョンで、完全に一致させます。例: バージョン `0.1.0-rc.14` のタグは `v0.1.0-rc.14` です。一致しないと Release Workflow が失敗します。

annotated tag を、SHA を指定して作成します。

```bash
git tag -a v0.1.0-rc.14 -m "Release v0.1.0-rc.14" <SHA>
```

```bash
git rev-parse "v0.1.0-rc.14^{commit}"
```

表示が `<SHA>` と一致することを確認してから、そのタグだけを push します。

```bash
git push origin v0.1.0-rc.14
```

タグを push すると公開処理が始まります。Release の作成前に手動の承認はありません。

### Release Workflow の確認

Actions → **Release** で、タグ名とコミット SHA を確認します。ジョブは次の順です。

1. `validate`: タグと Cargo のバージョンの一致、依存ライセンス一覧の照合
2. `Windows x86_64` と `macOS Apple Silicon`: CI と同じ検証とビルド、配布用アーカイブの作成
3. `GitHub Release`: `SHA256SUMS` の生成と Release の作成。このジョブだけが `contents: write` を持つ

CI が成功していても、Release Workflow は全テストを改めて実行します。タグが指すコミットの Workflow ファイルが使われます。

## 公開後の確認

### GitHub Release

- Draft ではなく公開されている
- バージョンに `-` を含む場合は **Pre-release** で、Latest になっていない。含まない場合は prerelease ではない（`+` 以降のビルドメタデータは判定に含めない）
- 次の 3 ファイルがある（`<tag>` は `v0.1.0-rc.14` の形）

| ファイル | 内容 |
| --- | --- |
| `atc-<tag>-windows-x86_64.zip` | `atc.exe`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_LICENSES.html` |
| `atc-<tag>-macos-aarch64.tar.gz` | `atc`、`LICENSE`、`THIRD_PARTY_NOTICES.md`、`THIRD_PARTY_LICENSES.html` |
| `SHA256SUMS` | 上の 2 ファイルの SHA-256 |

自動生成されたリリースノートも確認します。

### ダウンロードした配布物

3 ファイルを空のディレクトリにダウンロードして確認します。

macOS:

```bash
shasum -a 256 -c SHA256SUMS
```

```bash
tar -tzf atc-v0.1.0-rc.14-macos-aarch64.tar.gz
```

```bash
tar -xzf atc-v0.1.0-rc.14-macos-aarch64.tar.gz
```

```bash
./atc --version
```

Windows（PowerShell）。ハッシュは `SHA256SUMS` の値と目で照合します。

```powershell
Get-FileHash atc-v0.1.0-rc.14-windows-x86_64.zip -Algorithm SHA256
```

```powershell
Get-Content SHA256SUMS
```

```powershell
Expand-Archive atc-v0.1.0-rc.14-windows-x86_64.zip -DestinationPath atc-check
```

```powershell
.\atc-check\atc.exe --version
```

`--version` は `atc <バージョン>` を表示します。

### Scoop と Homebrew の更新

[インストール手順](../installation.md)が案内する配布先は、別リポジトリです。Release Workflow は更新しないので、公開後に手動で更新します。

| リポジトリ | ファイル | 更新する値 |
| --- | --- | --- |
| [toppoun/scoop-atc](https://github.com/toppoun/scoop-atc) | `bucket/atc.json` | `version`、`url`、`hash`（Windows の ZIP の SHA-256） |
| [toppoun/homebrew-atc](https://github.com/toppoun/homebrew-atc) | `Formula/atc.rb` | `url`、`version`、`sha256`（macOS の tar.gz の SHA-256） |

### インストールと基本動作

更新の push 後、インストール済みの環境で確認します。

Windows:

```powershell
scoop update
scoop update atc
atc --version
```

macOS:

```bash
brew update
brew upgrade atc
atc --version
```

新規インストールは[インストール手順](../installation.md)のコマンドを使います。両 OS で `atc doctor` を実行し、テスト用の Workspace で Contest を開いて `atc test` が動くことを確認します。

## リリースに失敗したとき

最初に、タグと Release の現状を確認します。Releases の画面で、公開済みか Draft が残っていないかも確認してください。

```bash
git ls-remote --tags origin "v<バージョン>*"
```

annotated tag は 2 行表示されます。`^{}` の行が指しているコミットです。

### CI だけが失敗し、タグを作成していない

修正をコミットして `master` に push し、新しいコミットの CI を確認します。バージョンを変える必要はありません。一時的な失敗なら **Re-run failed jobs** で再実行します。

### タグがあり、Release がない

**同じコミットで直る一時的な失敗**の場合は、その Release の実行を **Re-run failed jobs** で再実行します。タグは変えません。再実行できる期間は GitHub の制限を受けます。

`GitHub Release` ジョブが途中で失敗した場合は、Draft や一部のファイルだけの Release が残っていないか確認してから再実行します。残っている場合の削除は、ユーザーが判断して行います。

**コード、テスト、Workflow の修正が必要な失敗**の場合、再実行では直りません（再実行はタグが指す同じコミットを使います）。次のどちらかをユーザーが選びます。

| 方法 | 内容 | 影響 |
| --- | --- | --- |
| 新しいバージョンで出す（基本） | [バージョン更新](#バージョン更新)から進め、新しいタグを作る。失敗したタグは残す | タグを書き換えない。バージョン番号に欠番ができる |
| 同じバージョンのタグを付け直す（例外） | 既存のタグを削除し、修正後のコミットに作り直して push する | 公開済みの参照を書き換える。取得済みの clone には古いタグが残り、`cargo install --tag` などの利用者は同じ名前で別の内容を得る |

付け直しは通常の手順にしません。選ぶ場合は、Release が一度も公開されていないこと、Scoop・Homebrew がそのタグを参照していないことを確認し、影響を理解したうえでユーザー自身が実行します。作り直す前に、修正後のコミットで CI の成功を確認してください。

### Release が公開済み

- タグを移動・削除しない。配布物を差し替えない（利用者の手元や Scoop・Homebrew のハッシュと一致しなくなる）
- 修正は新しいバージョンとして公開する
- 重大な問題がある場合は、リリースノートへの注意書き、Scoop・Homebrew を以前のバージョンに戻すこと、Release の取り下げをユーザーが判断する
