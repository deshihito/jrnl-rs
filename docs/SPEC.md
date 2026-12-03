# jrnl Rust 移植 仕様書（jrnl-rs SPEC）

本書は Python 製 CLI 日記アプリ **jrnl**（本家バージョン `4.6`）の挙動を、本家ソースコードと公式ドキュメントから読み取って仕様として固定したものである。jrnl-rs（Rust 移植）の実装は本書を正とし、本家と挙動が食い違う場合は原則として本家に合わせる。

- 対象リビジョン: `ref-jrnl/` に置かれた浅いクローン（`jrnl/__version__.py` で `__version__ = "4.6"`）
- 根拠パスの表記: 特に断らない限り `ref-jrnl/` からの相対パス
- 「未確認」と明記した項目は、ソース/ドキュメントから確定できなかった事項であり、推測で実装してはならない（実装時に本家で実地確認する）
- 本家ライセンスは GPL-3.0（各ソースファイル冒頭の表記および `ref-jrnl/LICENSE.md`）

---

## 0. 全体像

### 0.1 動作モードは2つだけ

jrnl の通常実行は **append モード（書く）** と **search モード（検索して表示/操作する）** のどちらかになる。

判定規則（根拠: `jrnl/controller.py` の `_is_append_mode` / `run`）:

1. 検索フィルタ引数・アクション引数（`--edit` / `--delete` / `--change-time`）・表示引数（`--format` / `--tags` / `--short`）のいずれも無ければ append モード
2. ただし `args.text` があり、かつ `--edit` もある場合は append モード（書いてから編集に入る）
3. append 判定でも、入力テキストが全部タグ（先頭文字が `tagsymbols` のいずれか）だけの単語列なら search モード（タグ検索とみなす）
4. それ以外は search モード

スタンドアロンコマンド（`--help` 等、§3.1）はモード判定の前後で処理され、実行後に終了する。設定ファイル不要なもの（preconfig）は設定ロード前、必要なもの（postconfig）は設定ロード・ジャーナル名解決後に実行される（根拠: `jrnl/controller.py` の `run`、`jrnl/commands.py` 冒頭コメント）。

### 0.2 ジャーナルの種類

保存先パスの形状で自動判定される。ユーザーが種類を明示指定する手段はない（根拠: `jrnl/journals/Journal.py` の `open_journal`、`docs/journal-types.md`）。

| 種類 | 判定条件 | 暗号化 |
|---|---|---|
| 単一ファイル（通常） | `journal` パスがファイル、または存在しないパス | 可 |
| フォルダ | `journal` パスが既存ディレクトリ（DayOne でないもの）、またはパス末尾が区切り文字 | 不可 |
| DayOne Classic | ディレクトリ名が `.dayone` で終わる、または直下に `entries` サブディレクトリがある | 不可 |
| Legacy（jrnl 1.x 形式） | `legacy=True` で開いた場合のみ（通常経路では復号経路からのみ到達。§1.7） | v1 のみ |

フォルダ/DayOne は `can_be_encrypted = False` で、`--encrypt` 対象にするとエラーになる（根拠: `jrnl/journals/FolderJournal.py`、`jrnl/journals/DayOneJournal.py`、`jrnl/commands.py` の `postconfig_encrypt`）。

### 0.3 複数ジャーナル

- 位置引数テキストの**先頭トークン**が設定ファイルの `journals` のキーと一致すれば、そのジャーナルが選択され、そのトークンはテキストから除かれる。末尾の `:` は除いて比較する（例: `jrnl work: ...` / `jrnl work -n 1 --edit`）
- 一致しなければ `default` ジャーナルが使われる
- 根拠: `jrnl/config.py` の `get_journal_name`（`DEFAULT_JOURNAL_KEY = "default"`）

---

## 1. ジャーナルファイルのテキスト形式（単一ファイル形式）

根拠: `jrnl/journals/Journal.py`（`_parse` / `_to_text` / `new_entry`）、`jrnl/journals/Entry.py`（`__str__` / `_parse_text` / `split_title` / `_parse_tags`）

### 1.1 エントリの区切りと基本書式

ジャーナルファイルはプレーンテキスト（UTF-8）で、エントリは次の行で始まる。

```
[<日時文字列>] <タイトル>[ *]
[<本文>]
```

- エントリ開始の正規表現は `(?:^|\n)\[([^\]]+)\] ` ── 行頭または改行の直後に `[` があり、`"] "`（閉じ括弧＋空白）までが日時 blob
- 日時 blob はまず設定 `timeformat` で `strptime` パースを試み、失敗したら自然言語パーサ（§4）でパースする。パースできない日時 blob の行はエントリ開始として扱われない（前のエントリの本文に取り込まれる）
- 日時 blob が1つも見つからない場合、**ファイル全体を「今」の日時を持つ1エントリとして扱う**
- エントリの本文は、次のエントリ開始位置の直前まで（最後のエントリはファイル末尾まで）

書き出し形式（シリアライズ）は `Entry.__str__` が正:

```
[<timeformat で整形した日時>] <タイトル>[ *]\n<本文>
```

- starred の場合、タイトル行の末尾に ` *` を付ける
- 本文が（末尾の空白・改行を除いて）空でなければタイトル行の後に `\n` を挟んで本文を書く
- 各エントリ文字列は末尾に `\n` を持ち、ファイル全体はエントリ文字列を `\n` で連結する（結果としてエントリ間は空行1行で区切られる）
- エントリは常に**日時昇順にソート**して保持・書き出しされる

実例（根拠: `tests/data/journals/simple.journal`）:

```
[2013-06-09 15:39] My first entry.
Everything is alright

[2013-06-10 15:40] Life is good.
But I'm better.
```

### 1.2 日時文字列の形式

- 保存形式は設定 `timeformat`（strftime 形式）に従う。デフォルト設定ファイルでは `"%F %r"`（例: `2013-06-09 03:39:00 PM` 相当。`%F` = `%Y-%m-%d`、`%r` = `%I:%M:%S %p`）
- ただしテストデータや `Journal` クラスの内部デフォルトは `"%Y-%m-%d %H:%M"`（例: `2013-06-09 15:39`）。移植では「設定ファイルのデフォルト値」と「内部フォールバック値」が異なる点に注意（§2.3 の注記も参照）
- `timeformat` を既存ジャーナルに対して変更するとデータ喪失の恐れがある、とドキュメントが警告している（根拠: `docs/reference-config-file.md` の `timeformat`）
- タイムゾーン指定子 `%z` / `%Z` はサポートされない（同上）

### 1.3 タイトルと本文の区切り規則

`split_title`（根拠: `jrnl/journals/Entry.py`）:

1. **改行が最優先**: テキスト（先頭の空白類を除いた位置から）で最初に現れる改行までがタイトル、残りが本文
2. 改行が無い場合、**文終端**で分割する。文終端の定義（`SENTENCE_SPLITTER` 正規表現）:
   - 終端記号 `.` `!` `?` `…` `‼` `⁽` `⁾` `⁇` `⁈` `⁉` `⋯` `﹒` `﹖` の列 ＋ 任意の引用符（`'` `’` `"` `”`）＋ 任意の閉じ括弧（`]` `)`）＋ **必須の空白列**
   - または CJK 終端記号 `！` `．` `？` `｡` `。`（後続の空白は不要）
3. どちらも無ければテキスト全体がタイトルで、本文は空
4. タイトル・本文ともに前後の空白は除去（`strip`）される
5. `fulltext` は `title + " " + body` として定義される

新規エントリ入力時のタイトル/本文の切り分け（`Journal.new_entry`）は上記とは別経路で、区切りは正規表現 `\n|[?!.]+ +\n?` の最初の一致位置。ただし保存後に再パースされる際は `split_title` の規則が効くため、実質の正は `split_title` である。

### 1.4 starred（スター付き）

- 保存時: タイトル行末尾の ` *`（§1.1）
- 読み取り時: エントリテキストの**1行目が `*` で終わっていれば** starred とし、その行から前後の空白と `*` を除去して再パースする（根拠: `Entry._parse_text`）
- 新規入力時の starred 判定（根拠: `Journal.new_entry`）。次のいずれかで starred になる:
  - 日時プレフィックス（`:` の前）が `*` で終わる（例: `jrnl last sunday *: ...`）
  - 1行目が `*` で始まる（例: `jrnl *Best day ...`、`jrnl *: Best day ...`）
  - 1行目が `*` で終わる（例: `jrnl Best day of my life.*`）
  - `*` の周囲に空白がある場合は starred にならない旨がドキュメントに明記されている（根拠: `docs/usage.md` の Starring Entries）

### 1.5 タグ記法

根拠: `jrnl/journals/Entry.py` の `Entry.tag_regex` / `_parse_tags`、`docs/usage.md` の Using Tags。

- 抽出正規表現: `(?<!\S)([<tagsymbols>][-+*#/\w]+)`
  - タグは**単語の先頭**（直前が非空白文字なら不一致）でなければならない
  - タグ記号は設定 `tagsymbols` の各文字（デフォルトは設定ファイルで `"#@"`、§2.3）
  - 記号の後に続くタグ名は `[-+*#/\w]+`（単語文字、ハイフン、プラス、アスタリスク、シャープ、スラッシュ）
- 抽出されたタグは**小文字化**され、エントリ内で重複排除（集合）される。検索も大文字小文字を区別しない
- タグはタイトル・本文の区別なくエントリ全文から抽出される
- 個数制限はない
- 新規エントリ保存時、既存タグと類似した新しいタグ（先頭記号が同じもの同士で `difflib.get_close_matches`、cutoff 0.8、上位3件）があると警告文を表示する。保存はブロックされない（根拠: `jrnl/controller.py` の `_check_similar_tags`）

### 1.6 エントリの同一性（重複判定）

`Entry.__eq__`（根拠: `jrnl/journals/Entry.py`）: タイトル（strip 後）・本文（末尾空白除去後）・日時・starred がすべて一致すれば同一。インポート時の重複排除はこの定義に基づく集合演算で行われる（根拠: `Journal.import_`）。

### 1.7 Legacy 形式（jrnl 1.x）

根拠: `jrnl/journals/Journal.py` の `LegacyJournal`。

- 1.x 形式では日時が角括弧で囲まれていない（行頭がそのまま `timeformat` 形式の日時で始まる）
- 新規保存はできない（読み取り専用）。復号された v1 暗号化ジャーナルを開く経路でのみ使われる（§5）

### 1.8 フォルダ形式

根拠: `jrnl/journals/FolderJournal.py`、`docs/journal-types.md`。

- ディレクトリ構成は `<journal>/YYYY/MM/DD.txt`（年4桁、月2桁 `01`–`12`、日2桁＋`.txt`）
- 1日分の全エントリが同じ `DD.txt` に、単一ファイル形式と同じ書式で入る
- **フォルダ階層の日付が正**であり、エントリヘッダの日時は読み取り時にフォルダの日付で上書きされる（時刻部分のみヘッダ由来）
- 書き込みは変更のあった日付のファイルだけを書き直し、空になったファイルは削除する
- 暗号化不可

### 1.9 DayOne Classic 形式

根拠: `jrnl/journals/DayOneJournal.py`。

- `entries/` 配下の `*.doentry` ファイル（XML plist）を再帰走査する
- 使用キー: `Creation Date`、`Entry Text`、`Starred`、`Time Zone`、`UUID`、`Tags`、`Creator`（`Device Agent` / `Host Name` / `OS Agent` / `Software Agent` / `Generation Date`）、`Location`、`Weather`
- タグは先頭に `tagsymbols` の1文字目を付けて小文字化したものとして扱う
- 編集時は本文末尾に `# <UUID>` 行を付けた形でエディタに渡し、UUID で対応付けする
- 暗号化不可
- **jrnl-rs v1 での扱いは未確認**（本書の必須スコープ外。移植対象に含めるかは別途判断する）

### 1.10 書き込みの安全性

ジャーナルファイルの保存は同一ディレクトリ内の一時ファイル（接頭辞 `.jrnl-`、接尾辞 `.tmp`）へ書いてから `os.replace` で置換する原子的書き込み（根拠: `jrnl/path.py` の `atomic_write`）。移植でも同等の原子性を保つこと。

---

## 2. 設定ファイル

根拠: `jrnl/config.py`、`jrnl/path.py`、`jrnl/install.py`、`docs/reference-config-file.md`

### 2.1 場所

| 対象 | パス |
|---|---|
| 設定ファイル（デフォルト） | `$XDG_CONFIG_HOME/jrnl/jrnl.yaml`。`XDG_CONFIG_HOME` 未設定時は `~/.config/jrnl/jrnl.yaml`（XDG Base Directory の `save_config_path("jrnl")` 経由で解決され、ディレクトリは自動作成される） |
| 設定ファイル（フォールバック） | 上記パスが「ファイルである」等の理由で作れない場合 `~/jrnl.yaml` |
| 旧形式の設定ファイル | デフォルト設定ファイルが存在しない場合、`~/.jrnl_config` があればそれを探す（`find_default_config`） |
| 任意の設定ファイル | `--config-file PATH` / `--cf PATH` で実行ごとに差し替え可能。存在しないパスはエラー |
| デフォルトジャーナル | `$XDG_DATA_HOME/jrnl/journal.txt`（XDG の `save_data_path("jrnl")` 配下。取得できない場合はホームディレクトリ直下） |
| テンプレート置き場 | `$XDG_DATA_HOME/jrnl/templates/`（`--template` の相対名解決先） |
| Windows | ドキュメント上は `%USERPROFILE%\.config\jrnl\jrnl.yaml` が典型（根拠: `docs/reference-config-file.md`） |

設定ファイル名は固定で `jrnl.yaml`（`DEFAULT_CONFIG_NAME`）、デフォルトジャーナル名は `journal.txt`（`DEFAULT_JOURNAL_NAME`）（根拠: `jrnl/path.py`）。

### 2.2 形式と読み込み規則

- YAML 形式。UTF-8
- キーの重複があると警告を表示したうえで、重複を許可して再読み込みする（根拠: `jrnl/config.py` の `load_config`）
- ファイル先頭が `{` で始まる場合は JSON 形式と判定する補助関数がある（`is_config_json`）。ただし通常の読み込み経路で JSON がどう扱われるかは**未確認**
- 保存時、`version` キーは実行中バージョンで常に上書きされる（`save_config`）
- 起動時、デフォルト設定にあって読み込んだ設定に無いキーはデフォルト値で自動補完され、ファイルに書き戻される（`upgrade_config`）
- パス値（`journal` 等）は `~` と環境変数が展開される（`expand_path`）

### 2.3 キー一覧（デフォルト値）

`get_default_config()` が正（根拠: `jrnl/config.py`）。

| キー | デフォルト値 | 説明 |
|---|---|---|
| `version` | 実行中バージョン（現行 `4.6`） | 自動管理。手動変更不要 |
| `journals` | `{default: {journal: <デフォルトジャーナルパス>}}` | ジャーナル定義。§2.4 |
| `editor` | 環境変数 `VISUAL`、無ければ `EDITOR`、無ければ `""`（空） | 外部エディタのコマンド。空だと `--edit` はエラー、対話入力は標準入力プロンプトにフォールバック |
| `encrypt` | `false` | ジャーナルが暗号化されているか。§5 参照。手動で書き換えてはいけない（ドキュメント警告） |
| `template` | `false` | 新規エントリ用テンプレートファイルのパス。`--template` が優先 |
| `default_hour` | `9` | 日付だけ指定されたエントリの時刻（時） |
| `default_minute` | `0` | 同上（分） |
| `timeformat` | `"%F %r"` | 保存・表示の日時形式（strftime）。§1.2 |
| `tagsymbols` | `"#@"` | タグ記号として解釈する文字の集合。§1.5 |
| `highlight` | `true` | 表示時のタグ強調（ドキュメントでは「タグを cyan でハイライト」と説明） |
| `linewrap` | `79` | 出力の折り返し幅。`false` で折り返しなし、`"auto"` で端末幅。数値以外の場合の詳細な扱いは**未確認** |
| `indent_character` | `"|"` | pretty 表示で本文行頭に付ける字下げ文字。空にすると字下げなし |
| `colors` | `{body: none, date: none, tags: none, title: none}` | 表示色。サブキーは `body` / `date` / `tags` / `title`。有効値: `BLACK` `RED` `GREEN` `YELLOW` `BLUE` `MAGENTA` `CYAN` `WHITE` `NONE`（大文字小文字は検証時に区別しない） |
| `display_format` | （デフォルト設定には含まれない） | 既定の表示/エクスポート形式。`--format` 未指定時に使われる（根拠: `jrnl/controller.py` の `_display_search_results`、`docs/reference-config-file.md`） |

注記:

- 初回インストール時に「色を使うか」と聞き、Yes の場合のみ `colors` が `{body: none, date: black, tags: yellow, title: cyan}`（`get_default_colors()`）に差し替わる（根拠: `jrnl/install.py` の `install`）
- `Journal` クラス内部のフォールバックデフォルトは設定ファイルのデフォルトと**異なる**: `timeformat: "%Y-%m-%d %H:%M"`、`tagsymbols: "@"`、`linewrap: 80`（根拠: `jrnl/journals/Journal.py` の `__init__`）。通常は設定ファイル経由で上書きされるため表に出ないが、互換性のため記録する
- `colors` の値が不正な場合、起動時に警告を表示する（`verify_config_colors`）

### 2.4 `journals` の構造とスコーピング

根拠: `jrnl/config.py` の `scope_config` / `update_config`、`docs/reference-config-file.md`。

```yaml
journals:
  default:
    journal: /home/user/journals/default.txt
  work: /home/user/journals/work.txt        # 文字列だけでもよい（パスとして解釈）
  diary:
    journal: /home/user/journals/diary.txt
    encrypt: true                            # トップレベルキーをジャーナル単位で上書き可
    tagsymbols: "@"
```

- 値が文字列ならジャーナルファイルへのパスとして解釈される
- 値が辞書なら `journal` キーがパス、その他すべてのトップレベルキーをそのジャーナルに対してだけ上書きできる（ジャーナル側が優先される）
- `default` という名前のジャーナルが暗黙の既定（`DEFAULT_JOURNAL_KEY`）

### 2.5 初回インストール

設定ファイルが無い状態で起動すると対話的インストールが走る（根拠: `jrnl/install.py` の `install` / `load_or_install_jrnl`）:

1. ジャーナル保存先を質問（空回答でデフォルトパス）。親ディレクトリは自動作成
2. 暗号化するか質問（デフォルト No）
3. 色を使うか質問（デフォルト Yes）→ §2.3 の注記の色セットを適用
4. 設定ファイルを保存

---

## 3. CLI コマンド・フラグ全一覧

根拠: `jrnl/args.py`（引数定義の正）、`jrnl/commands.py`、`jrnl/controller.py`、`docs/reference-command-line.md`

引数の慣習（根拠: `docs/usage.md`）: 単一ダッシュ（`-on` 等）は**検索フィルタ**、二重ダッシュ（`--format` 等）は**表示・操作の制御**。位置引数 `text` はジャーナル名（§0.3）・タグ列・新規エントリ本文のいずれにもなる。

### 3.1 スタンドアロンコマンド（1回に1つだけ、実行後終了）

| フラグ | 種別 | 挙動 |
|---|---|---|
| `--help` / `-h` | preconfig | ヘルプを表示 |
| `--version` / `-v` | preconfig | バージョンとライセンス情報を表示 |
| `--diagnostic` | preconfig（ヘルプ非表示） | バージョン・Python・OS 情報を表示（移植では Rust/ビルド情報に読み替える。表示文面の互換要否は**未確認**） |
| `--list` / `--ls` | postconfig | 設定ファイルの場所と全ジャーナルの一覧を表示。`--format json` / `--format yaml` で形式変更可 |
| `-ls` | postconfig（非推奨） | `--list` の旧名。非推奨警告付きで動作 |
| `--encrypt` | postconfig | 選択中ジャーナルをパスワードで暗号化（既に暗号化済みなら新パスワードで再暗号化）。`--file FILENAME` で別ファイルへ出力も可。その場合設定は変更されない |
| `--decrypt` | postconfig | 選択中ジャーナルを平文に戻す。`--file FILENAME` で別ファイルへ出力も可。暗号化されていないジャーナルではエラー |
| `--import` | postconfig | 他ジャーナルからエントリを取り込む。入力は `--file FILENAME`（省略時は標準入力）、形式は `--format`（デフォルト `jrnl`、§6.3）。同一エントリは重複排除される |
| `--file FILENAME` / `-i FILENAME` | 補助 | `--import` の入力先 / `--encrypt`・`--decrypt` の出力先。表示系では出力先ファイルとしても使う（§3.4） |
| `--debug` | 全体 | トラブルシュート用のデバッグ情報を出す |

### 3.2 書く（append モード）

根拠: `jrnl/controller.py` の `append_mode`、`jrnl/journals/Journal.py` の `new_entry`、`docs/usage.md`

| 使い方 | 挙動 |
|---|---|
| `jrnl <テキスト>` | テキストを新規エントリとして追加。先頭の「日時: 」プレフィックスと starred 記法は §1.4 / §4 の規則で解釈される |
| `jrnl`（引数なし） | `editor` 設定があれば外部エディタを開く。無ければ標準入力プロンプトで入力を受ける |
| `jrnl < file`（パイプ/リダイレクト） | 標準入力の内容をエントリとして追加（引数テキストより優先順位は下。引数テキストがある場合はそちらが優先） |
| `--template PATH` | テンプレートファイルを使ってエディタを開く。パスはローカル/絶対/`$XDG_DATA_HOME/jrnl/templates/` 相対で解決。設定 `template` より優先。テンプレートと無変更のまま保存するとエラー（変更なし扱い） |
| `jrnl <テキスト> --edit` | テキストを下書きとしてエディタを開き、編集結果を保存する |
| 入力テキスト内のリテラル `\n` | 改行に変換される（`new_entry` が `\n` / `\n ` を置換する） |

- 入力が空（空白のみ）の場合はエラーで終了し、保存しない
- 保存先ジャーナルが `default` 以外の場合、「エントリを追加した」旨にジャーナル名を含むメッセージを表示する
- 類似タグ警告は §1.5 の通り

エントリ本文の例（根拠: `jrnl/args.py` の Writing グループ説明、`docs/usage.md`）:

```
jrnl yesterday: I was walking and I found this big log.
jrnl Then I rolled the log over.                      # 日時省略時は「今」
jrnl *And underneath was a tiny little stick.         # starred
jrnl "saturday at 2am: *Then I was like 'That log had a child!'"
```

### 3.3 読む/検索（search モードのフィルタ）

根拠: `jrnl/args.py` の Searching グループ、`jrnl/journals/Journal.py` の `filter`、`jrnl/controller.py` の `_filter_journal_entries`

| フラグ | dest | 挙動 |
|---|---|---|
| （位置引数のタグ列） | tags | エントリ本文中のタグで絞り込む。デフォルトは OR（いずれかを含む） |
| `-on DATE` | on_date | その日のエントリだけ。内部では `-from DATE -to DATE` と等価に展開される |
| `-today-in-history` | today_in_history | 今日と同じ月日の、年を問わないエントリ |
| `-month DATE` | month | DATE の**月**に一致するエントリ（年・日は無視） |
| `-day DATE` | day | DATE の**日**に一致するエントリ（年・月は無視） |
| `-year DATE` | year | DATE の**年**に一致するエントリ |
| `-from DATE` | start_date | DATE 以降（その日時を含む） |
| `-to DATE` / `-until DATE` | end_date | DATE 以前（その日を含む。日付のみの場合はその日の 23:59:59 まで。§4.3） |
| `-contains TEXT` | contains | タイトルまたは本文に TEXT を含む（大文字小文字を区別しない `casefold` 比較）。複数回指定可 |
| `-and` | strict | タグ・`-contains` の一致条件を OR から AND に変える |
| `-starred` | starred | starred エントリだけ |
| `-tagged` | tagged | タグを1つ以上持つエントリだけ |
| `-n NUMBER` / `-<NUMBER>` | limit | 絞り込み後の**末尾** NUMBER 件だけ残す（例: `-n 3` と `-3` は等価） |
| `-not TAG` | excluded | そのタグを持つエントリを除外。複数回指定可（`IgnoreNoneAppendAction`） |
| `-not -starred` | exclude_starred | starred エントリを除外 |
| `-not -tagged` | exclude_tagged | タグ付きエントリを除外 |
| `-not`（引数なし、他に除外指定なし） | ─ | エラー: `argument -not: expected 1 argument` |

フィルタの組み合わせ規則:

- 異なる種類のフィルタ同士はすべて AND で効く（例: タグ AND 期間 AND starred）
- 同種内（タグ同士、`-contains` 同士）はデフォルト OR、`-and` で AND
- `-month` / `-day` / `-year` は内部で `"{month or 1}.{day or 1}.{year or 1}"` という文字列を作って日付パースし、該当要素だけを比較する（根拠: `Journal.filter`）
- 検索条件が何も無い search モード（例: `jrnl --format json` だけ）は全件が対象

結果表示の前に対象件数のメッセージが出る（0件なら「見つからない」旨。表示フォーマット利用時、この種のメッセージは標準エラー側に出る旨がドキュメントにある。根拠: `docs/formats.md` の注記）。

### 3.4 検索結果への操作・表示（Searching Options）

根拠: `jrnl/args.py` の Searching Options グループ、`jrnl/controller.py` の `_perform_actions_on_search_results` / `_display_search_results`

| フラグ | 挙動 |
|---|---|
| `--edit` | 選択エントリを `editor` で開いて編集。`editor` 未設定ならエラー。編集画面ではエントリ追加・削除も可能（§1 の書式で再パースし、追加/削除/変更件数を集計）。対象外のエントリは保持される |
| `--delete` | 選択エントリを1件ずつ確認（デフォルト No）しながら対話削除 |
| `--change-time [DATE]` | 選択エントリの日時を DATE（省略時は `now`）へ変更。1件ずつ確認する |
| `--format TYPE` / `--export TYPE` | 選択エントリを指定形式で表示する。TYPE は §6.1 の一覧。`--file FILENAME`（または `-o FILENAME`）を併用するとファイルへ書き出す（対象が既存ディレクトリならエントリごとに分割出力。§6.2） |
| `--tags` | `--format tags` の別名。全タグと出現回数を表示 |
| `--short` / `-s` | 日時とタイトルだけ表示（`--format short` 相当） |
| （何もなし） | pretty 形式（デフォルト表示）で表示。設定 `display_format` があればそれが既定形式になる |

アクション（`--change-time` / `--delete` / `--edit`）が指定された場合は通常表示は行われず、変更件数（追加/削除/変更）のサマリが表示される。

### 3.5 設定まわりの上書き

根拠: `jrnl/args.py` の Config file override / alternate config グループ、`jrnl/override.py`

| フラグ | 挙動 |
|---|---|
| `--config-override KEY VALUE` / `--co KEY VALUE` | その実行だけ設定値を上書き。複数回指定可。ネストしたキーはドット記法（例: `colors.title`）。VALUE は YAML として解釈される（`KEY: VALUE` を YAML ロードする） |
| `--config-file PATH` / `--cf PATH` | その実行だけ別の設定ファイルを使う |

使用例（根拠: `jrnl/args.py` のヘルプ文）:

```
jrnl --config-override editor "nano"
jrnl --config-override colors.body blue --config-override colors.title green
jrnl --config-file /home/user1/work_config.yaml
```

---

## 4. 日付指定の文法

根拠: `jrnl/time.py`（`parse` / `__get_pdt_calendar`）、`docs/usage.md` の Specifying Date and Time

### 4.1 パースの二段構え

`time.parse` は次の順で解釈を試みる。

1. **`dateutil.parser`**（柔軟な日付パーサ）でパース。デフォルト日時は番兵値 `FAKE_YEAR = 9999` を使って「年/時刻が指定されたか」を検出する
2. 失敗したら **`parsedatetime`**（自然言語パーサ）でパース。設定は `usePyICU=False`、`VERSION_CONTEXT_STYLE`、**`DOWParseStyle = -1`**（曜日名は「今日か、直近のその曜日」を指す）

どちらのライブラリが受理する文字列の**完全な文法は各ライブラリ依存**であり、本家ソースからは列挙できない。したがって本節は「本家が明示している例」と「`time.parse` 自身の後処理規則」を仕様とし、受理範囲の完全再現は**未確認**（移植時は同等ライブラリの選定と差分テストが必要）。

### 4.2 明示されている例

根拠: `docs/usage.md`、`jrnl/args.py` の Writing 説明、`docs/reference-command-line.md`

| 例 | 意味 |
|---|---|
| `now` | 現在日時 |
| `today` / `yesterday` | 今日 / 昨日 |
| `at 6am` / `today at 3am` / `saturday at 2am` | 時刻指定 |
| `last monday` / `last thursday` / `last sunday` | 直近のその曜日 |
| `sunday` / `Tuesday`（曜日名のみ） | 今日か直近のその曜日（`DOWParseStyle = -1`） |
| `sunday at noon` | 曜日の正午 |
| `2 march 2012` / `7 apr` | 日・月名・（年） |
| `5/20/1998 at 23:42` | 数値日付＋時刻 |
| `2020-05-22T15:55-04:00` | ISO 8601（タイムゾーン付き） |
| `2021-08-01` | ISO 日付 |
| `last year` / `march`（`-from` / `-to` の例） | 相対年 / 月名のみ |
| `1950` / `2004`（フィルタ例） | 年のみ → その年の1月1日として扱う経路がある（§4.3） |

エントリ入力時の日時プレフィックスは「1行目の最初の `": "` より前」が候補になり、パースできれば日時として採用され、本文からは取り除かれる。パースできなければプレフィックスは本文の一部として残る（根拠: `Journal.new_entry`）。

### 4.3 `time.parse` の後処理規則（本家独自部分）

根拠: `jrnl/time.py`

- 空文字列・`None` は `None` を返す（＝日付として無効）
- 日付だけが確定し時刻が無い場合:
  - 通常は設定 `default_hour` / `default_minute`（秒は 0）を補う
  - `inclusive=True`（`-to` / `-until` の終端）の場合は **23:59:59** を補う
- 年が指定されなかった場合、現在の年を補う
- 結果が**4週間（28日）より未来**で、年が明示されていなかった場合、年を1つ戻す（曜日指定などが来年の同曜日になるのを防ぐヒューリスティクス）
- 年のみの文字列（整数として解釈可能）はその年の1月1日 00:00 を返す
- 日付も時刻も得られなかった場合は `None`
- 「月末日が範囲外」エラー（例: 2月31日相当）の場合はデフォルト日を1日戻して再試行する
- ジャーナル既存テキストの日時 blob パース時（`bracketed=True`）、6文字以下の文字列はパース対象にしない（Markdown 脚注などを誤認しないため）

### 4.4 検索フィルタとの関係

- `-from` は `inclusive=False`、`-to` / `-until` は `inclusive=True` でパースされる（根拠: `Journal.filter` が `time.parse(end_date, inclusive=True)` を使う）
- `-on DATE` は開始・終了の両方に同じ DATE を入れるため、「その日の 00:00:00（default_hour 補完後の値）から 23:59:59 まで」になる点に注意。開始側は `default_hour`/`default_minute` で補完される

---

## 5. 暗号化ジャーナル（概要のみ／jrnl-rs v1 スコープ外）

> **本節の方式は jrnl-rs v1 の実装スコープ外とする。** ここでは本家ファイルとの相互運用のために必要な「形式の識別」と「将来対応時の要点」だけを記録する。暗号化された本家ジャーナルを v1 で開く場合の挙動（エラーにする等）は別途決めること。

根拠: `jrnl/encryption/__init__.py`、`jrnl/encryption/Jrnlv3Encryption.py`、`Jrnlv2Encryption.py`、`Jrnlv1Encryption.py`、`docs/encryption.md`

### 5.1 設定との関係

- 設定 `encrypt` が falsy → 平文（`NoEncryption`）
- 設定 `encrypt` が truthy → 書き込みは常に **v3 形式**（`determine_encryption_method_for_writing`）
- 設定 `encrypt` が文字列 `"jrnlv1"` → 復号時に v1 として解釈するヒントになる
- フォルダ形式・DayOne 形式は暗号化不可（§0.2）

### 5.2 形式の識別（復号時の判定順）

根拠: `jrnl/encryption/__init__.py` の `detect_decryption_method`

1. 設定 `encrypt` が `False` → 平文
2. 先頭マジック `JRNLv3` → v3
3. 設定が `"jrnlv1"` → v1
4. 先頭が `gAAAAA`（Fernet トークンの接頭辞） → v2
5. それ以外 → v1（タグなしバイナリへのフォールバック）

### 5.3 各形式の概要

| 形式 | 位置づけ | 方式 |
|---|---|---|
| v3 | 現在の書き込み形式 | ファイル構成: `JRNLv3`（6バイト）＋ `header_len`（uint16 BE、最大 64KB）＋ ヘッダ（Base64 化 JSON、`salt` = Base64url の16バイト乱数ソルトを含む）＋ Fernet トークン。鍵は PBKDF2-HMAC-SHA256（反復 100,000 回、32バイト）を Base64url 化したもの。初期の v3 にはヘッダが Base64 化されていない生 JSON の亜種があり、読み取り時はフォールバックで対応する |
| v2 | 読み取り専用 | 全体が Fernet トークン（`gAAAAA` 始まり）。鍵は PBKDF2-HMAC-SHA256（反復 100,000 回）だが**ソルトが固定値**（既知の脆弱性 GHSA-rhx6-37mm-5q9r のため読み取りのみ）。`_encrypt` は `NotImplementedError` |
| v1 | 読み取り専用 | AES-CBC。鍵 = パスワードの SHA-256 ハッシュ、IV = 先頭16バイト、パディングは PKCS#7（古代版は空白パディング）。`_encrypt` は `NotImplementedError`。平文は 1.x 形式（角括弧なし日時、§1.7） |

### 5.4 アップグレードとパスワード

- v1/v2 形式のジャーナルを開いて書き込むと、自動的に v3 へ再暗号化され、設定の `encrypt: true` が永続化される。利用者には警告メッセージが出る（根拠: `jrnl/journals/Journal.py` の `_decrypt` / `_encrypt`）
- パスワードは OS キーチェーン（keyring）に保存するよう促す仕組みがある（根拠: `docs/encryption.md`、`jrnl/keyring.py`）。保存フローと取得優先順位の詳細は**未確認**
- パスワードを失うと復旧手段はない（根拠: `docs/encryption.md`）

---

## 6. プラグイン / エクスポート・インポート形式

根拠: `jrnl/plugins/__init__.py`、`jrnl/plugins/*.py`、`docs/formats.md`

### 6.1 エクスポート形式一覧

本家ではエクスポータは `jrnl/plugins/__init__.py` に**静的に登録**されたクラスのみ（動的プラグイン読み込みのコードは確認できない。ドキュメントは「プラグインで追加できる」と述べるが、その機構は**未確認**）。

`--format TYPE` / `--export TYPE` で選べる名前は `EXPORT_FORMATS` = 次の15種（ソート済み）:
`boxed`, `calendar`, `dates`, `fancy`, `heatmap`, `json`, `markdown`, `md`, `pretty`, `short`, `tags`, `text`, `txt`, `xml`, `yaml`

| 名前 | 実体 | 概要 |
|---|---|---|
| `pretty` | エクスポータではない（`None` 登録） | デフォルト表示。日時＋タイトル行、本文は `indent_character` で字下げし `linewrap` で折り返し、色付けあり（根拠: `Entry.pprint`） |
| `short` | エクスポータではない（`None` 登録） | pretty から本文を除いたもの。`--short` と等価 |
| `fancy` / `boxed` | `FancyExporter` | Unicode 罫線でエントリを囲む表示形式 |
| `calendar` / `heatmap` | `CalendarHeatmapExporter` | 月別カレンダーで記録頻度を色分け表示するレポート。単一エントリの出力は不可（`NotImplementedError`） |
| `dates` | `DatesExporter` | `日付, 件数` の行一覧（ヒートマップ等の素材用）。単一エントリの出力は不可 |
| `tags` | `TagExporter` | タグと出現回数の一覧。書式は `{タグ:20} : {件数}`、件数降順。タグが無ければ `[No tags found in journal.]`。`--tags` と等価 |
| `json` | `JSONExporter` | §6.4 |
| `markdown` / `md` | `MarkdownExporter` | 年（`#`）→月名（`##`）でグループ化し、各エントリを `### <日時> <タイトル>` 見出し＋本文で出力。本文中の見出しレベルは1段ずらす |
| `text` / `txt` | `TextExporter` | ジャーナルの保存形式そのまま（§1）。インポートとの往復に使う |
| `xml` | `XMLExporter` | `<journal>` 配下に `<entries>`（各 `<entry date="<ISO形式>" starred="...">`、子要素 `<tag name="..."/>`、テキストは fulltext）と `<tags>`（`<tag name="...">件数</tag>`）を持つ XML |
| `yaml` | `YAMLExporter` | YAML フロントマター付き Markdown（拡張子は `md`）。**出力先ディレクトリ必須**で、単一ファイル出力はエラー（`YamlMustBeDirectory`）。フロントマターは `title` / `date`（timeformat 形式）/ `starred` / `tags`（記号を除きカンマ区切り）、本文は `body: |` のブロック |

### 6.2 `--file` による出力先の規則

根拠: `jrnl/plugins/text_exporter.py` の `TextExporter.export`

- `--file` 未指定: 標準出力へ文字列を返す
- `--file` がファイル名: そのファイル1つに書き出す
- `--file` が**既存ディレクトリ**: エントリごとに1ファイルへ分割。各ファイル名は `<YYYY-MM-DD>_<タイトルを slug 化>.<形式の拡張子>`。slug 化は NFKD 正規化→記号除去→小文字化→空白/ハイフン列を `-` に圧縮。ファイル名が長すぎる場合はタイトルを半分に切り詰めて再試行する
- 拡張子は形式ごとに固定（json: `json`、md/markdown: `md`、text/txt/fancy/boxed: `txt`、xml: `xml`、yaml: `md`、tags: `tags`、dates: `dates`、calendar/heatmap: `cal`）

### 6.3 インポート形式

- `IMPORT_FORMATS` は **`jrnl` のみ**（根拠: `jrnl/plugins/__init__.py`、`jrnl/plugins/jrnl_importer.py`）
- 入力は §1 のジャーナルテキスト形式。取り込んだエントリは既存とマージされ、§1.6 の同一性で重複排除されたうえで日時順にソートされる
- `--import` 実行時に取り込み件数のサマリを表示し、ジャーナルを書き戻す

### 6.4 JSON 形式の構造

根拠: `jrnl/plugins/json_exporter.py`

```json
{
  "tags": { "@tag": 1 },
  "entries": [
    {
      "title": "This is the first sample entry",
      "body": "This is the sample body text of the first sample entry.",
      "date": "2020-06-28",
      "time": "18:22",
      "tags": ["@tag"],
      "starred": false
    }
  ]
}
```

- `tags` はジャーナル全体（検索結果全体）のタグ→出現回数の辞書
- `date` は `%Y-%m-%d`、`time` は `%H:%M` で、`timeformat` 設定には依存しない
- DayOne 由来エントリでは任意で `uuid` と `creator`（`device_agent` / `generation_date` / `host_name` / `os_agent` / `software_agent`）が追加される
- 全体出力はインデント2の JSON

---

## 7. 未確認事項の一覧

実装着手前に本家で実地確認すべきもの:

1. 設定ファイルの JSON 形式サポート（`is_config_json` の実際の使われ方）— §2.2
2. `linewrap` に数値・`false`・`"auto"` 以外を与えた場合の挙動 — §2.3
3. `--diagnostic` の出力文面を移植でどこまで一致させるか — §3.1
4. 日付パーサの受理範囲の完全な文法（`dateutil` / `parsedatetime` 依存部分）— §4.1
5. keyring へのパスワード保存フローと取得優先順位 — §5.4
6. DayOne 形式を jrnl-rs のスコープに含めるか — §1.9
7. 外部プラグインによる形式追加の機構の有無 — §6.1
8. エディタ連携時の一時ファイルの命名・拡張子規則（`jrnl/editor.py` の詳細は本書では未精読。`docs/privacy-and-security.md` に一時ファイルの記述あり）
