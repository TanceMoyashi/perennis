# perennis

[English](#english) | [日本語](#日本語)

## English

**perennis** is an SSD write-monitoring and lifetime-estimation tool for Linux,
with a WebUI. It is a Linux-native re-implementation of the concepts behind
[SsdReady](https://github.com/crea7or/ssdready) (CEZEO software Ltd., MIT),
extended with SMART health inspection and fio-based speed tests.

> Version 0.3.1 rewrote the implementation from Rust to D (LDC) with no
> behavior changes. The database format, configuration, WebUI and CLI are
> identical to 0.2.1, and an existing 0.2.x database is used as-is.
> See `PORTING.md` for details.

### Features

- Per-drive write totals from `/proc/diskstats` deltas, cross-checked against
  NVMe Data Units Written
- SMART inspection (via `smartctl -j`): full attribute table, NVMe health log
  (Percentage Used, Data Units Written, temperature, power-on hours, ...)
- Per-process write accounting from `/proc/<pid>/io` deltas
  (who writes how much; see the note below)
- Lifetime estimation: per-drive TBW setting (keyed by serial number),
  falling back to the original SsdReady assumption (capacity × 600)
- Speed tests with fio (sequential / random, read / write) with hard caps
  and an explicit confirmation step for write tests
- WebUI with English / Japanese switching (Japanese by default)

> Note: per-process figures measure *write demand* (bytes dirtied by the
> process), not bytes that reached the device. Device totals from diskstats
> and NVMe counters are the authoritative device-side numbers; the two do
> not have to agree.

### Components

One D binary, three roles:

| Subcommand | Role |
|---|---|
| `perennis collectord` | Root daemon: periodic collection, SMART reads, fio execution, control socket |
| `perennis serve` | Unprivileged WebUI server (LAN bind + token auth) |
| `perennis status` / `drives` / `estimate` | Read-only CLI |

### Requirements

- Linux, LDC and dub (to build), SQLite 3 runtime library (`libsqlite3.so.0`),
  `smartctl` (smartmontools)
- `fio` (only for speed tests), `nvme` (optional)

### Quick start

```sh
dub build -b release
sudo install -m 0755 perennis /usr/local/bin/perennis
sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin perennis
sudo install -d -m 0750 -o perennis -g perennis /etc/perennis
sudo install -m 0600 -o perennis -g perennis config.example.toml /etc/perennis/config.toml
# edit /etc/perennis/config.toml (set webui.token)
sudo cp systemd/perennis-collectord.service systemd/perennis-webui.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now perennis-collectord perennis-webui
```

Then open `http://<host>:8790/?t=<your-token>`.

Use a trusted LAN or a TLS proxy. The built-in server uses HTTP. Protect the
configuration directory. Settings are saved as regenerated TOML. Daily buckets
use a fixed local offset at startup, without DST transitions. Speed tests can
repeat writes for the entire runtime. If the target cannot be mapped, the
overlapping samples of all drives are excluded from averages.

### License

Apache License 2.0. See `LICENSE` and `NOTICE` (attribution to the
original SsdReady / CEZEO software Ltd., MIT).

---

## 日本語

**perennis** は、Linux 向けの SSD 書き込み監視・寿命推定ツールです。WebUI を備えています。
[SsdReady](https://github.com/crea7or/ssdready)（CEZEO software Ltd.、MIT）の発想と仕様を
Linux ネイティブに再実装し、SMART による健康状態の確認と fio によるスピードテストを追加しました。

> バージョン 0.3.1 では、実装言語を Rust から D（LDC）へ書き換えました。振る舞いは
> 変えていません。データベース形式・設定・WebUI・CLI は 0.2.1 と同一で、
> 0.2.x のデータベースはそのまま使えます。詳細は `PORTING.md` を参照してください。

### 機能

- `/proc/diskstats` の差分によるドライブ別書き込み総量（NVMe の Data Units Written と突き合わせ）
- SMART 確認（`smartctl -j` 経由）：属性表の全件表示、NVMe ヘルスログ
  （Percentage Used、Data Units Written、温度、通電時間など）
- `/proc/<pid>/io` の差分によるプロセス別書き込み集計（誰がどれだけ書いたか。下記の注記参照）
- 寿命推定：ドライブ別 TBW 設定（シリアル番号キー）。未設定時は本家 SsdReady の仮定式
  （容量×600）へフォールバック
- fio によるスピードテスト（シーケンシャル／ランダム、読み取り／書き込み）。
  上限（ハードキャップ）と、書き込みテストの明示確認つき
- WebUI は英語／日本語の切り替え式（既定は日本語）

> 注記：プロセス別の数値は「デバイスへ到達した量」ではなく「プロセスが引き起こした
> 書き込み需要量」です。到達量の正は diskstats と NVMe カウンタ側であり、
> 両者の合計が一致しないのは正常です。

### 構成

D の単一バイナリで、役割はサブコマンドで分けます。

| サブコマンド | 役割 |
|---|---|
| `perennis collectord` | root デーモン：定期収集、SMART 取得、fio 実行、制御ソケット |
| `perennis serve` | 非特権の WebUI サーバ（LAN バインド＋トークン認証） |
| `perennis status` / `drives` / `estimate` | 読み取り系 CLI |

### 動作要件

- Linux、LDC と dub（ビルド用）、SQLite 3 の実行時ライブラリ（`libsqlite3.so.0`）、
  `smartctl`（smartmontools）
- `fio`（スピードテスト用）、`nvme`（任意）

### クイックスタート

```sh
dub build -b release
sudo install -m 0755 perennis /usr/local/bin/perennis
sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin perennis
sudo install -d -m 0750 -o perennis -g perennis /etc/perennis
sudo install -m 0600 -o perennis -g perennis config.example.toml /etc/perennis/config.toml
# /etc/perennis/config.toml を編集（webui.token を設定）
sudo cp systemd/perennis-collectord.service systemd/perennis-webui.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now perennis-collectord perennis-webui
```

その後 `http://<ホスト>:8790/?t=<トークン>` を開いてください。

内蔵サーバーは HTTP のため、信頼できる LAN または TLS プロキシを利用し、設定ディレクトリを保護してください。
設定の保存時は TOML を再生成します。日次集計には起動時のローカル時差を固定して使い、夏時間の変化は扱いません。
速度テストでは実行時間中に書き込みが反復されます。対象ドライブを特定できない場合は全ドライブの該当区間を平均から除外します。

### ライセンス

Apache License 2.0。`LICENSE` と `NOTICE`（本家 SsdReady／CEZEO software Ltd. への
MIT 帰属表示）を参照してください。
