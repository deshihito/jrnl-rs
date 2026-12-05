<p align="center">
<img src="assets/wordmark.svg" width="320" alt="jrnl-rs" />
</p>

<p align="center">
<a href="https://github.com/deshihito/jrnl-rs/actions/workflows/ci.yml"><img src="https://github.com/deshihito/jrnl-rs/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI" /></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-green.svg" alt="License: GPL-3.0-only" /></a>
</p>

<p align="center">
<a href="README.md">English</a>
| <strong>日本語</strong>
</p>

jrnl-rs は [jrnl](https://github.com/jrnl-org/jrnl) の Rust による
再実装です。

jrnl は、エントリをプレーンテキストファイルに保存するコマンドライン
の日誌アプリケーションです。jrnl-rs は同じファイル形式を読み書きし、
同じ YAML 設定を読み、以下に挙げる機能については同じコマンドライン
フラグを受け付けます。既存の jrnl のジャーナルは変換なしで使えます。

## 要点（In a Nutshell）

新しいエントリを作るには、次のように入力します:

```sh
jrnl 2026-12-01 09:00: Called in sick. Used the time to clean the house and write my book.
```

`2026-12-01 09:00:` は jrnl-rs によってタイムスタンプとして解釈
されます。最初の文末記号（`.`、`?`、`!` のいずれか）までがタイトル、
残りが本文として解釈されます。ジャーナルファイルでは、結果は次の
ようになります（既定の `timeformat`、`"%F %r"` の場合）:

```
[2026-12-01 09:00:00 AM] Called in sick.
Used the time to clean the house and write my book.
```

引数なしで `jrnl` を呼ぶと、新しいエントリを作成します。設定された
エディタを開き、エディタが未設定の場合は端末（パイプ時は標準入力）
からエントリを読み取ります。

## ドキュメント

本家 jrnl のドキュメント（https://jrnl.sh）には、jrnl-rs が共有する
ジャーナル形式、設定、コマンドラインインターフェースが記載されて
います。この再実装の互換範囲は下記の[互換性](#互換性)に挙げ、
実装上の注記は `docs/SPEC.md` にあります。

## インストール

Rust ツールチェーンが必要です。

```
cargo build --release
# binary: target/release/jrnl
```

または:

```
cargo install --path .
```

## 使い方

```
jrnl Wrote an entry today. @tag
jrnl -n 10
jrnl @tag
jrnl -from 2026-01-01 -to 2026-01-31
jrnl --tags
```

設定は jrnl と同じ場所から読みます:
`$XDG_CONFIG_HOME/jrnl/jrnl.yaml`、なければ `~/.jrnl_config`。
複数のジャーナル（設定の `journals:`）とジャーナルごとの上書きに
対応します。

## 互換性

実装済み:

- エントリの書き込み（引数、`date:` プレフィックス、標準入力）、
  複数ジャーナル。引数なしの `jrnl` は jrnl と完全に同じ動作で、
  設定されたエディタ、未設定時は端末プロンプトまたはパイプされた
  標準入力から新しいエントリを作成し、空のパイプは jrnl の
  「No entry to save, because no text was received」エラーになる
- 表示: `-n`、`--short`、jrnl の出力と同一の pretty 形式
- フィルタ: `-on`、`-from` / `-to`、`-month` / `-day` / `-year`、
  `-today-in-history`、タグ検索、`-contains`、`-and`、`-not`、
  `-starred`、`-tagged`
- 編集: `--edit`、`--delete`、`--change-time`、`--template`、
  エントリ本文が与えられない場合に設定されたエディタを開くこと
- エクスポート形式（`--format`、設定の `display_format` 経由も可）:
  boxed、calendar、dates、fancy、heatmap、json、markdown、md、
  pretty、short、tags、text、txt、xml、yaml。`--file` は単一ファイル
  へ、ディレクトリが与えられた場合はエントリごとに1ファイルへ書く
- 日付: `last monday`、`3 days ago`、`jan 12` のような自然言語の
  入力を、jrnl と同じ方法で解釈
- `--tags`、`--list`、`--diagnostic`、`--config-override`
- 設定ファイルの自動アップグレード: 既定キーが欠けた設定（または
  古い `version` の設定）は読み込み時に補完して書き戻され、jrnl の
  「Configuration updated」の通知が表示される
- 引数パースは jrnl の argparse の全面について一致する。未知の
  フラグ、オプション値の不足、`--config-override` の引数の数、
  不正な `-n` / `--format` の値、曖昧な省略形と一意な省略形、
  短いオプションのクラスタと値の連結（`-sn 3`、`-oFILE`）、
  負数、`--` の扱いはすべて jrnl のエラーメッセージと終了コード
  2 を返す。`--help` と `--version` は jrnl のテキストを表示する。
  jrnl v4.6 との120ケースの差分プローブ（`--list` の各形式を含む）
  とケースごとの単体テストで検証済み
- `calendar` / `heatmap` エクスポートは、jrnl の rich コンソールと
  同様に端末の幅と色対応に従う（パイプ時は80桁・色なし）
- ジャーナルファイル形式。設定された `timeformat`（既定は
  `"%F %r"`）で書かれるタイムスタンプを含む
- 暗号化ジャーナル: jrnl v3 形式を読み書きし、旧 v1・v2 ファイルは
  読み込んで次の保存時に v3 へアップグレードする。`--encrypt` と
  `--decrypt` に対応。パスワードは OS キーリングが利用できる場合は
  そこから取得し（サービス `jrnl`、ユーザー名 = ジャーナル名）、
  新しいパスワードの保存は jrnl と同じ方法で提案され、バックエンド
  が存在しない場合は jrnl の「Keyring backend not found」パネルが
  表示される。それ以外の場合は端末でパスワードの入力を求める。
  実在の Secret Service バックエンド（gnome-keyring）に対する相互
  運用は jrnl v4.6 と双方向で検証済み: jrnl が保存したパスワードを
  jrnl-rs が取得でき、jrnl-rs が保存したパスワードを jrnl が取得
  できる
- `--import` は別の jrnl ファイルからエントリを取り込み
  （`--file`、または標準入力）、jrnl と同様に重複をスキップする
- フォルダ形式ジャーナル: `YYYY/MM/DD.txt` ファイルのディレクトリを
  1つのジャーナルとして読み書きする。フォルダ構成が各エントリの
  日付を決め、保存時は変更されたエントリの日付だけが書き直される
  （jrnl と同じ）
- DayOne 形式ジャーナル: `.dayone` パッケージ（XML plist の
  `.doentry` ファイル）を読み書きし、UUID、タイムゾーン、タグ、
  スター付きフラグ、Creator 属性を含む。保存時は変更されたエントリ
  のファイルだけが書き直され、削除されたエントリのファイルは除去
  される。形式は jrnl と同じ方法でジャーナルのパスから検出される。
  フォルダ形式と DayOne 形式のジャーナルは暗号化できない

jrnl 自身が非決定的、またはクラッシュする箇所の挙動も再現して
います:

- `json`・`xml`・`yaml` エクスポートのタグ順序は、jrnl の
  Python `set` の反復順序に従い、ハッシュランダム化のため
  実行ごとに変わります。jrnl-rs は CPython の set 順序
  （SipHash-1-3 と set テーブルアルゴリズム）をエミュレートし、
  `PYTHONHASHSEED` も CPython と同じ方法で解釈します。固定
  シードでは jrnl v4.6 とバイト単位で一致します（シード 0, 1,
  7, 42, 999, 2024, 31337, 123456 で検証済み）。シードなしでは
  jrnl と同様にプロセスごとに順序が変わります。残る部分差分
  は1点のみです: 数値でない、または範囲外の `PYTHONHASHSEED`
  は CPython では致命的エラーですが、jrnl-rs はランダムな
  シークレットへのフォールバックとします
- `xml` エクスポートでは、スター付きエントリが1件でもあると
  jrnl がクラッシュします（`AttributeError: 'bool' object has
  no attribute 'replace'`、終了コード 1、jrnl の例外パネル、
  出力ファイルなし）。jrnl-rs はこのクラッシュをパネルの
  テキストまで含めて正確に再現します。分割ファイル
  （`--file <ディレクトリ>`）の `xml` エクスポートは、最初の
  エントリのファイルを空で作成した後、すべてのエントリで
  jrnl がクラッシュします（`TypeError: node contents must be
  a string`）。これも再現します
- 日付パースは jrnl のパイプライン（dateutil、次に
  parsedatetime、最後に jrnl の4週間ヒューリスティクス）と
  100件の差分プローブで一致します。ドット形式の日付も含み、
  `-3.5`（`jrnl -on -3.5` など）は、jrnl と同じ「次の出現＋
  ヒューリスティクス」の規則で年が決まる3月5日として読まれ
  ます。パースできない `-on` / `-from` / `-to` の値は、jrnl と
  同様にフィルタ条件として黙って無視されます

## ベンチマーク

呼び出しごとの壁時計時間の中央値。ジャーナルは1,000エントリ、
同一マシン。完全な方法と結果は [BENCHMARK.md](BENCHMARK.md) に
あります。

| ケース | jrnl v4.6 (Python) | jrnl-rs |
|---|---|---|
| 表示 `-n 10` | 286.6 ms | 6.1 ms |
| タグ検索 | 314.0 ms | 9.8 ms |
| エントリ1件の書き込み | 328.9 ms | 5.8 ms |

ピークメモリ (RSS): 25,308–25,608 KiB (Python) 対
11,424–11,472 KiB (Rust)。リリースバイナリサイズ: 9.24 MB、
単一ファイル。

jrnl v4.6 との出力の等価性は、BENCHMARK.md に挙げた読み取り系
コマンドについてバイト単位で検証済みで、ファイル互換性は双方向で
検証済みです。

## テスト

```
cargo test
```

89件のテスト。jrnl 自身のテスト用ジャーナルファイルを使う往復
パーステストを含みます。

## コントリビュート

Issue と pull request は https://github.com/deshihito/jrnl-rs で
受け付けます。変更を提出する前にテストスイート（`cargo test`）を
実行してください。

jrnl-rs は独立した再実装です。本家 jrnl は jrnl コントリビューター
によって https://github.com/jrnl-org/jrnl で開発されています。

## ライセンス

GPL-3.0-only。jrnl と同じライセンスです。
