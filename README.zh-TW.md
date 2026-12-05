<p align="center">
  <img src="assets/Shift.iconset/icon_128x128@2x.png" width="128" height="128" alt="shift-out icon">
</p>

<h1 align="center">shift-out</h1>

<p align="center"><a href="README.md">English</a> | <a href="README.zh-TW.md">繁體中文</a></p>

找出並清掉佔滿 macOS System Data 的東西。shift-out 掃描你的 home 目錄，列出可以重新產生的快取、紀錄檔與開發工具資料，移除任何東西前會先告訴你每一項的理由、風險與副作用。它有 CLI（`shift-out`）與桌面版（`Shift Out.app`）兩個介面，共用同一套引擎。

## 重點

- 預設是 dry run，在你確認前什麼都不會變。
- 清除是永久刪除，CLI 與桌面版都一樣，空間立即釋放。CLI 加上 `--trash`、或在桌面版的確認對話框按 Move to Trash instead，則移到垃圾桶，清空垃圾桶後空間才會釋放。
- 不碰專案資料夾（`node_modules`、`target`、build output），也不碰 `~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music`。
- 需要用工具自己的指令清理的項目（Docker、pnpm store、模擬器）只會列出來並附上該執行的指令，不會被清除。
- 全部在本機執行，路徑與掃描結果都不會離開你的 Mac。

## 安裝

需要 Apple Silicon 的 Mac。

```sh
brew install oaoxd0314/tap/shift-out          # CLI
brew install --cask oaoxd0314/tap/shift-out   # desktop app
```

也可以下載 dmg：[直接下載](https://github.com/oaoxd0314/shift-out/releases/latest/download/shift-out-aarch64-apple-darwin.dmg)，或到[最新版本頁面](https://github.com/oaoxd0314/shift-out/releases/latest)挑選。dmg 裡的 App 同時附有 CLI，位置在 `Shift Out.app/Contents/MacOS/shift-out`。

App 是 ad-hoc 簽署，沒有經過 notarization，所以 macOS 會擋下第一次開啟。先開一次，再到 System Settings > Privacy & Security（系統設定 > 隱私權與安全性）按 Open Anyway（強制打開）。用 Homebrew 安裝的 CLI 不需要這個步驟。

## CLI

```sh
shift-out scan ~/Library --top 10                                      # where the space goes
shift-out scan --exclude-category documents --top 5                    # the home folder, not counting Documents
shift-out junk ~/Library --risk low,medium --min-size 500MB            # list candidates
shift-out clean ~/Library --risk low,medium --min-size 1GB             # dry run
shift-out clean ~/Library --risk low,medium --min-size 1GB --execute   # scan and delete for good, asks for `yes`
shift-out clean ~/Library --execute --trash                            # move to the Trash instead of deleting
shift-out history                                                      # past cleanup runs
```

`scan` 與 `junk` 是唯讀的，`clean` 沒有 `--execute` 就是 dry run。`clean --execute` 是永久刪除：項目不會進垃圾桶，也無法復原，要你輸入 `yes` 的提示會寫明這一點。加上 `--trash` 則是移到垃圾桶，清空垃圾桶前空間不會釋放。`history` 會顯示每次執行用的是哪一種。路徑預設是 home 目錄，`clean` 不會動到它以外的任何東西。完整清單請看 `shift-out --help` 與 `shift-out <COMMAND> --help`，裡面也有全域旗標 `--home`、`--db`、`--rules`。

完整指令參考：[docs/cli.md](docs/cli.md)（英文）。

| 旗標 | 適用指令 | 意思 | 預設 |
|---|---|---|---|
| `--top <N>` | `scan` | 列出幾個最大的項目 | 20 |
| `--category <NAMES>` | `scan` | 只算這些儲存類別，逗號分隔或重複指定：`applications`、`documents`、`developer`、`system-data`、`trash`、`other`。每個項目的大小只算它在這些類別裡的部分 | 全部類別 |
| `--exclude-category <NAMES>` | `scan` | 算這些以外的所有儲存類別；名稱相同，不能與 `--category` 併用 | 不排除 |
| `--json` | `junk` | 改印 JSON | 關 |
| `--risk <LEVELS>` | `junk`、`clean` | 逗號分隔：`low`、`medium`、`high` | `junk`：全部等級；`clean`：`low` |
| `--min-size <SIZE>` | `junk`、`clean` | bytes，或數字加 `KB`、`MB`、`GB`、`TB`（十進位，例如 `1.5GB`） | 不限 |
| `--rule <ID>` | `junk`、`clean` | 只要這個規則 id，可重複指定 | 全部規則 |
| `--execute` | `clean` | 輸入 `yes` 之後把項目永久刪除 | dry run |
| `--trash` | `clean` | 把項目移到垃圾桶，不刪除；清空垃圾桶前空間不會釋放 | 永久刪除 |
| `--yes` | `clean` | 搭配 `--execute`：跳過確認，給 script 用 | 關 |

## 規則檔

`~/Library/Application Support/shift-out/rules.local.toml` 的內容套用在內建規則之上。它可以改內建規則的風險、讓某個路徑不被列為候選項目、加入你自己的規則。

```toml
# Change the risk of a built-in rule: low | medium | high | protected
[[override]]
rule = "pnpm-cache"
risk = "high"

# Never list this path, or anything under it
[[ignore]]
path = "~/Library/Caches/JetBrains"

# Your own rule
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
strategy = "remove"
requires_confirmation = true
```

```sh
shift-out rules                                       # every rule with its default and effective risk, then the ignored paths
shift-out rules set-risk pnpm-cache high              # override the risk of one rule
shift-out rules reset pnpm-cache                      # back to the default risk
shift-out rules ignore ~/Library/Caches/JetBrains     # never list this path
shift-out rules unignore ~/Library/Caches/JetBrains
shift-out rules path                                  # print the location of the file
```

- 自訂規則（`[[rule]]`）要自己編輯檔案。`rules` 指令會重寫整個檔案，檔案裡的註解可能消失。
- 預設風險是 `protected` 的內建規則不能被 override。自訂規則的目標不能是 `/`、home 目錄，或「重點」列出的六個使用者資料夾。
- 檔案格式有錯時，`junk` 與 `clean` 會報錯結束，App 會停用候選項目與清除，修好檔案才恢復。

## 桌面版

Sidebar 有四個畫面：Disk Analyzer、Junk Inspector、History、Settings。

1. 按 Scan Home，或按 Choose Folder… 選別的資料夾。掃描只讀取，不改任何東西。結果會存下來，下次啟動直接載入；要更新就按 Rescan。
2. Disk Analyzer 顯示各類別的用量、旭日圖與目前資料夾的內容。點圖上的區塊或資料夾往下看。這個畫面不能刪任何東西。
3. Junk Inspector 列出候選項目的 RECLAIMABLE、RISK、RULE、PATH。RECLAIMABLE 是移除這個項目預估能釋放的容量；資料夾裡有檔案被別處 hard link 時，它比資料夾在磁碟上的大小小。點一列，右邊的側邊欄顯示它的完整資訊：規則、完整路徑、兩個數字、Why、Side effect、能否重新產生、清除的方式。側邊欄的 Reveal in Finder 會在 Finder 顯示該項目，Never clean this 會把該路徑加進 ignore 清單。勾選想清的項目，或點清單上方的風險 chip，例如 `Low 2 · 136.5 MB`：等級、涵蓋的項目數、能釋放的容量。chip 上的方框在都沒勾時是空的，勾了一部分時是一條橫線，全勾時填滿。Filters 開啟對話框，裡面有 Reclaimable size 的級距（All、≥ 100 MB、≥ 1 GB）、規則清單與 Include items that cannot be regenerated；每個修改立即生效，按 Done、Escape 或點對話框外面關閉。使用中的每個篩選條件是清單上方的一個標籤（`≥ 1 GB ×`）；點標籤移除它，按 Reset 移除全部。
4. 按 Review Cleanup 看勾選項目的 dry run，再按 Remove N items…。這時會跳出對話框再問一次「Delete N items permanently?」：Delete permanently 永久刪除並立即釋放空間，Move to Trash instead 把項目留在垃圾桶直到你清空它，Cancel 或 Escape 回到 Review。整個 App 只有這兩個按鈕會移除東西。
5. 接著是載入畫面，分成三個步驟：1 Removing、2 Updating scan、3 Finding junk，有一條進度條與目前處理的項目。移除不能取消。第二步在記憶體中把被移除的項目從掃描結果拿掉，不重新掃描磁碟；只有在某個項目失敗時，它才是 2 Rescanning 並重新掃描該資料夾，Stop rescan 會略過這次掃描。完成後回到候選清單，清單來自更新後的掃描結果，篩選條件維持不變，上方有一則通知說明結果，例如「Deleted 12 items, 3.4 GB freed」。有項目被跳過或失敗時，按 Details 看逐項結果。
6. History 列出過去的紀錄與每次執行的 disposal（Delete 或 Trash）。Settings 編輯規則檔：把規則設成 Default、Low、Medium、High 或 Protected，用 Remove 移除 ignore 的路徑，手動改過檔案之後按 Reload。

## 安全

- 每個項目在被移除前都會再檢查一次，不論是永久刪除還是移到垃圾桶：還存在、是同一個檔案、仍在掃描的資料夾內、不是 symlink。任何一項不符就跳過並回報。
- 寫死的 denylist 不能被任何規則覆蓋：`/`、`/Users`、`/System`、`/usr`、`/bin`、`/sbin`、`/Applications`、home 目錄本身、`~/Library` 本身，以及「重點」列出的六個使用者資料夾。
- 規則是宣告式的。規則檔不能執行指令，shift-out 也不會要求 root。
- `clean` 不會選到 protected 的項目、無法重新產生的項目（除非加上 `--include-not-regenerable`），以及清除方式不是移除檔案的項目（由工具自己管理的，以及只列出供檢視的）。
- 刪除不會跟隨 symlink，也不會離開項目所在的 volume：快取資料夾裡的 link 被刪掉的是 link 本身，它指向的東西不動。被鎖定的檔案（`uchg` 或 `schg` flag）不會被動，並會回報。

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

設計與決策都在 [`spec/`](spec/README.md)，以繁體中文撰寫。

## Roadmap

大方向寫在 [`spec/roadmap.md`](spec/roadmap.md)。實作項目在 [GitHub issues](https://github.com/oaoxd0314/shift-out/issues) 追蹤，問題回報與功能建議也請開在那裡。

## 開發

```sh
cargo run --release -p shift-out-cli -- --help
cargo run --release -p shift-out-desktop
cargo test -p shift-out-core -- app cleaner storage detector scanner model delete_permanently_   # keep the filter: the `platform` tests move files into the real Trash
cargo test -p shift-out-cli
cargo test -p shift-out-desktop
```

發版時先改 `Cargo.toml` 的 `version`，執行 `cargo update --workspace`，commit，再執行 `git tag vX.Y.Z && git push origin vX.Y.Z`。CI 會發佈 GitHub Release 並更新 Homebrew tap。

## 授權

[MIT](LICENSE)。作者 Chris Wang。
