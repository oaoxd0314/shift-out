# shift-out

macOS 的 System Data 清理工具，用 Rust 寫成，有 CLI（`shift-out`）與桌面版（`Shift Out.app`）兩個介面，共用同一套引擎。

它找出可以重新產生的快取、紀錄檔與開發工具的全域資料，列出每一項的理由、風險與副作用，讓你決定要不要清。它不碰專案資料夾裡的內容（`node_modules`、`target`、build output），也不碰 `~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music`。清除是把項目移到垃圾桶，而且一定先經過 dry run 與確認。

## 安裝 / Download

只支援 Apple Silicon（aarch64）的 Mac。

### 下載 dmg

- 最新版本頁面：<https://github.com/oaoxd0314/shift-out/releases/latest>
- 直接下載：<https://github.com/oaoxd0314/shift-out/releases/latest/download/shift-out-aarch64-apple-darwin.dmg>

dmg 裡是 `Shift Out.app`，另外附一份 CLI，位置在 `Shift Out.app/Contents/MacOS/shift-out`。

### Homebrew

```sh
# CLI
brew install oaoxd0314/tap/shift-out

# 桌面版
brew install --cask oaoxd0314/tap/shift-out

# 升級
brew upgrade
```

> 注意：Homebrew formula 與 dmg 裡的 CLI 從 v0.1.0 的下一個版本開始提供。v0.1.0 只有 dmg，裡面只有桌面版。

### 第一次開啟桌面版

桌面版是 ad-hoc 簽署，沒有經過 Apple notarization，所以 macOS 會擋下第一次開啟。請到「系統設定 → 隱私權與安全性」按「強制打開」。用 Homebrew formula 安裝的 CLI 不受影響。

### 從原始碼建置

```sh
cargo run --release -p shift-out-cli -- --help
cargo run --release -p shift-out-desktop
```

## CLI 使用方式

```sh
shift-out --help             # 所有指令、全域旗標與範例
shift-out <COMMAND> --help   # 單一指令的旗標與預設值
```

| 指令 | 作用 |
|---|---|
| `scan [PATH]` | 掃描並列出空間用在哪裡，唯讀。`--top <N>` 決定列出幾個最大的直接子項目，預設 20 |
| `junk [PATH]` | 列出候選項目與各自的理由、風險、副作用，唯讀。`--json` 改印 JSON |
| `clean [PATH]` | 依風險、大小、規則選出項目並移到垃圾桶。沒有 `--execute` 就是 dry run |
| `rules` | 顯示生效中的規則，編輯你的規則檔（見下一節） |
| `history` | 列出過去的清除紀錄，新的在前 |

`PATH` 預設是 home 目錄。`clean` 不會動到 `PATH` 以外的任何東西。

### 篩選

`junk` 與 `clean` 共用三個篩選旗標：

| 旗標 | 作用 | 預設 |
|---|---|---|
| `--risk <LEVELS>` | 逗號分隔的風險等級：`low`、`medium`、`high` | `junk`：全部等級；`clean`：`low` |
| `--min-size <SIZE>` | 預估可回收容量至少這麼大。純數字是 bytes，或加單位 `KB`、`MB`、`GB`、`TB`（十進位，`1GB` = 1,000,000,000 bytes），可用小數如 `1.5GB` | 不限 |
| `--rule <ID>` | 只要這個規則 id 的項目，可重複指定；不存在的 id 會報錯。id 是 `junk --json` 的 `rule_id` 欄位 | 全部規則 |

`clean` 另有 `--include-medium`，是 `--risk low,medium` 的簡寫，不能與 `--risk` 同時使用。

### Dry run 與執行

`clean` 預設是 dry run：只顯示會移到垃圾桶的項目，不改任何東西。

```sh
# 只看，不動
shift-out junk ~/Library --risk low,medium --min-size 500MB

# dry run
shift-out clean ~/Library --risk low,medium --min-size 1GB

# 掃描並清除，一行完成；執行前會要求輸入 yes
shift-out clean ~/Library --risk low,medium --min-size 1GB --execute

# 給 script 用：跳過確認
shift-out clean --rule app-caches --rule homebrew-cache --execute --yes
```

`--execute` 才會真的把選到的項目移到垃圾桶，執行前要你輸入 `yes`；`--yes` 搭配 `--execute` 使用，跳過這個確認。

不論篩選條件怎麼給，`clean` 永遠不會選到：Protected 的項目、清除方式不是「移到垃圾桶」的項目、無法重新產生的項目。

### 全域旗標

| 旗標 | 作用 | 預設 |
|---|---|---|
| `--home <DIR>` | home 目錄：規則裡 `~` 的展開位置，也是預設的掃描根目錄 | `$HOME` |
| `--db <FILE>` | 清除紀錄資料庫 | `<home>/Library/Application Support/shift-out/history.db` |
| `--rules <FILE>` | 你的規則檔 | `<home>/Library/Application Support/shift-out/rules.local.toml` |

## 設定風險規則（`rules.local.toml`）

規則檔在 `~/Library/Application Support/shift-out/rules.local.toml`，內容套用在內建規則之上。檔案不存在等同沒有設定。它可以改一條內建規則的風險（`[[override]]`）、讓某個路徑與它底下的東西永遠不被列為候選項目（`[[ignore]]`）、加入自己的規則（`[[rule]]`）。

完整範例：

```toml
# 改內建規則的風險：low | medium | high | protected
[[override]]
rule = "pnpm-cache"
risk = "high"

# 這個路徑與它底下的東西永遠不列為候選項目
[[ignore]]
path = "~/Library/Caches/JetBrains"

# 自訂規則，欄位與內建規則相同
[[rule]]
id = "my-tool-cache"
name = "My Tool Cache"
category = "cache"
enabled = true

[rule.match]
path = "~/.mytool/cache"

[rule.assessment]
risk = "low"
regenerability = "regenerable"
reason = "Cache of my own tool"
side_effect = "Rebuilt on next run"

[rule.cleanup]
strategy = "move_to_trash"
requires_confirmation = true
```

### 用 CLI 編輯

```sh
shift-out rules                                      # 等同 rules list：每條規則的原本風險與有效風險，以及 ignore 清單
shift-out rules --json                               # 同上，印 JSON
shift-out rules set-risk pnpm-cache high             # 改一條規則的風險
shift-out rules reset pnpm-cache                     # 移除 override，回到原本風險
shift-out rules ignore ~/Library/Caches/JetBrains    # 永遠不把這個路徑列為候選項目
shift-out rules unignore ~/Library/Caches/JetBrains  # 從 ignore 清單移除
shift-out rules path                                 # 印出規則檔的位置
```

自訂規則（`[[rule]]`）沒有對應的指令，要自己編輯檔案。

### 用桌面版編輯

Sidebar 的 Settings 畫面顯示規則檔路徑、每條規則的原本風險與有效風險，以及 ignore 清單。每條規則可以選 Default、Low、Medium、High、Protected（Default 是移除 override）；ignore 清單的每一項有 Remove。手動編輯檔案之後按 Reload 重新讀取，Reveal in Finder 會在 Finder 裡顯示這個檔案。

### 安全限制

- 原本風險是 Protected 的內建規則不能被 override。
- 自訂規則的目標不能是 `/`、home 本身，或 `~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` 與其底下的路徑；路徑不能含 `..`。
- 規則只能宣告比對條件與評估結果，未知欄位是載入錯誤，所以規則檔帶不了任何指令。
- 檔案格式錯誤時不會被當成空的設定忽略：CLI 的 `junk` 與 `clean` 直接報錯結束，桌面版停用候選項目辨識與清除，修好檔案才恢復。
- 從 CLI 或桌面版存檔會重新產生整個檔案，手寫的註解與排版可能消失。

## 桌面版使用方式

Sidebar 有四個畫面：Disk Analyzer、Junk Inspector、History、Settings。

1. **掃描**：第一次開啟時按 Scan Home 掃描 home 目錄，或按 Choose Folder… 選別的資料夾。掃描只讀取，不改任何東西。掃描結果會存在本機，下次啟動直接載入，不用重掃；要更新資料就按視窗上方的 Rescan。
2. **Disk Analyzer**：上方是依類別分色的容量條，下面是旭日圖與目前資料夾的內容清單。點旭日圖的區塊或清單裡的資料夾往下鑽，用 breadcrumb 回到上層。這個畫面只能看，不能刪。
3. **Junk Inspector**：列出候選項目的 SIZE、RISK、RULE、PATH；點一列可以看到理由（Why）與副作用（Side effect）。清單上方的 Select chip 可以一次勾選或取消某個風險等級（Low、Medium）的所有項目，Clear 清空勾選；Size chip（All、≥ 1 GB、≥ 100 MB）篩選顯示的列。詳細面板的 Never clean this 會把該路徑加進規則檔的 ignore 清單。
4. **Review Cleanup**：勾選之後按 Review Cleanup，先跑一次 dry run，列出每個項目會發生什麼事。這一步不改任何東西。
5. **確認**：在 Review 畫面按 `Move N items to Trash`。整個 App 只有這個按鈕會把東西移到垃圾桶；按 Cancel 就什麼都不做。清除之後要 Rescan 才能再清一次。
6. **History**：過去的清除紀錄，dry run 也會列出。
7. **Settings**：編輯規則檔，見上一節。

## 安全設計

- **預設是 dry run**。CLI 沒有 `--execute` 就不動任何東西；桌面版一定先經過 Review 才能確認。
- **移到垃圾桶，不是永久刪除**。移到垃圾桶本身不會釋放空間，清空垃圾桶之後空間才真的回來。Finder 的「放回原處」不保證可用。
- **執行前逐項重新驗證**。每個項目在被動到之前都會再確認一次：檔案還在、device ID 與 inode 沒變、路徑仍在掃描根目錄內、沒有被換成 symlink。任何一項不符就跳過並回報原因。
- **寫死的 denylist**。`/`、`/Users`、`/System`、`/usr`、`/bin`、`/sbin`、`/Applications`、home 本身、`~/Library` 本身，以及 `~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` 寫死在程式裡，任何規則都無法覆蓋。
- **規則是宣告式的**。規則檔不能帶 shell 指令，也不要求 root。
- **全部在本機執行**。不上傳任何路徑或掃描結果。

## 架構

```mermaid
flowchart TD
    subgraph Presentation
        Desktop["GPUI Desktop"]
        CLI["Rust CLI"]
    end

    App["Application Layer<br/>Session · State · Workflow Orchestration"]

    subgraph Core["Core Engine"]
        Scanner["File System Scanner<br/>Traversal · Metadata · Aggregation"]
        Index["Shared File System Index<br/>Arena-based File Tree"]
        Analyzer["Disk Analyzer<br/>Space Accounting"]
        Detector["Junk Detector<br/>Rule Engine"]
        Cleaner["Cleanup Engine<br/>Plan · Validate · Execute · Verify"]

        Scanner --> Index
        Index --> Analyzer
        Index --> Detector
        Analyzer --> Cleaner
        Detector --> Cleaner
    end

    Platform["Platform Layer<br/>POSIX / macOS FFI"]
    Persistence["Persistence<br/>SQLite / TOML"]
    OS["macOS / APFS<br/>File System · Disk I/O · Permissions"]

    Desktop <--> App
    CLI <--> App
    App <--> Core
    Core <--> Platform
    Core <--> Persistence
    Platform <--> OS
```

掃描一次，產生一份共用的檔案索引；Disk Analyzer 與 Junk Detector 都讀同一份索引，最後都匯入 Cleanup Engine。

所有設計、決策與進度都在 [`spec/`](spec/README.md)，那裡是唯一的 source of truth。

## 發版

改 `Cargo.toml` 的 `version`，commit 之後打 tag 並 push：

```sh
git tag vX.Y.Z && git push origin vX.Y.Z
```

CI 會發佈 GitHub Release 並更新 Homebrew tap。
