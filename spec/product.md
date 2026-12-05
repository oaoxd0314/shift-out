# Product

## 核心訴求

把 Mac 上的 System Data 盡可能減到最少。

DaisyDisk 回答的是「空間去哪了」。這個工具回答的是「哪些東西佔了空間，而且我其實不需要」，並且能安全地把它清掉。

其他功能都為這件事服務。

## System Data 是什麼

macOS 儲存空間設定裡的 System Data 大致是「歸不進 App、文件、照片等類別的其他所有東西」，主要來源：

- `~/Library` 底下的快取、紀錄檔、Application Support、Containers、Developer 資料
- `/Library` 與 `/private/var` 底下的系統層快取、紀錄檔、暫存檔
- APFS local snapshot（Time Machine 產生）
- swap 與 sleepimage
- 垃圾桶內的內容

這代表兩件事：

1. 主戰場是 `~/Library` 與 home 底下開發工具的全域資料夾（`~/.npm`、`~/.cargo` 這類），不是使用者的專案資料夾。
2. 有一部分 System Data 不是檔案掃描看得到的（snapshot、讀不到的目錄）。工具把磁碟已用量與掃描總和的差額顯示為「not covered by this scan」，不歸類為垃圾，也不假裝它不存在。

內建規則涵蓋哪些位置見 [junk-detection.md](junk-detection.md)。

## 永遠不碰的東西

- 專案資料夾內的任何內容：`node_modules`、`target`、`.next`、Nx cache、`__pycache__`、virtual environment、Git worktree。沒有任何內建規則指向專案資料夾。
- 使用者的個人資料夾：`~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music`。規則載入時就拒絕指向這些位置，Cleanup Engine 的 denylist 也再擋一次。
- 系統位置：`/System`、`/usr`、`/bin`、`/sbin`、`/Applications`，以及 `/`、`/Users`、home 本身、`~/Library` 本身。
- `~/Library/Caches`、`~/Library/Containers`、`~/Library/Logs`、`/Library/Logs` 底下名稱是 `com.apple.*` 的項目，留給 macOS 自己管。
- 風險等級是 Protected 的項目。
- 這次掃描的根目錄以外的任何東西。

完整的安全規則見 [cleanup.md](cleanup.md)。

## 不做

- Windows、Linux
- 記憶體清理、系統加速
- 防毒
- AI 判斷垃圾檔案
- 背景常駐、自動清除
- 帳號、雲端同步、任何資料外傳
- 需要 root 的操作、privileged helper、繞過 TCC 或 SIP
- 精確計算 APFS 共享區塊的可回收容量

## 三個領域

| 領域 | 做什麼 | 定位 |
|---|---|---|
| Disk Analyzer | 掃描、容量統計、旭日圖、目錄探索 | 基礎，讓使用者看得到空間分布 |
| Junk Inspector | 辨識可清除項目，附上理由與風險 | 產品的差異所在 |
| Cleanup Engine | 重新驗證後安全清除、回報結果 | 把辨識結果變成真的空間 |

## 兩個 client

- **CLI**（binary 名稱 `shift-out`）：headless 掃描、列出候選項目、執行清除、管理使用者規則檔。
- **GPUI Desktop**（`Shift Out.app`）：旭日圖、候選清單、勾選、Review、確認、紀錄與設定。

兩者共用同一套 core（`shift-out-core`）。業務邏輯只在 core：規則、辨識結果、哪些項目可以選、篩選條件、使用者規則檔的載入與修改、掃描結果存檔、清除的安全檢查，兩邊都是同一份實作（見 [architecture.md](architecture.md) 的「Application 層」）。所以每一項能力兩個 client 都有，差別只在呈現方式。清除紀錄的資料庫、使用者規則檔與掃描結果存檔也是同一份。

### 選取規則

兩個 client 選取清除項目的規則相同，完整定義在 [cleanup.md](cleanup.md) 的「選取規則」：

- 能被選的只有處理方式是 `remove`（移除它的檔案）、而且不是 Protected 的項目。
- `not_regenerable` 的項目（例如紀錄檔）要明確開啟「包含無法重新產生的項目」才能選。
- 風險是篩選條件：預設只選 Low，Medium 與 High 要明確指定；選到 High 時 client 顯示警告。
- 篩選條件是風險、最小容量、規則 id 三者同時成立。

## CLI

| 指令 | 作用 | 旗標 |
|---|---|---|
| `scan [PATH]` | 掃描並列出類別容量、最大的直接子項目（可以用 `--category`、`--exclude-category` 只算一部分類別），以及磁碟已用量、掃描涵蓋量與差額，唯讀 | `--top <N>`（預設 20）、`--category <NAMES>`、`--exclude-category <NAMES>`、`--json`、`--saved-scan` |
| `junk [PATH]` | 列出候選項目、理由、風險、副作用與處理方式，唯讀 | `--json`、`--risk`、`--min-size`、`--rule`、`--include-not-regenerable`、`--saved-scan` |
| `clean [PATH]` | 依風險、大小、規則選出項目並永久刪除，空間立即釋放；加上 `--trash` 則移到垃圾桶；預設是 dry run | `--risk`、`--min-size`、`--rule`、`--include-medium`、`--include-not-regenerable`、`--saved-scan`、`--execute`、`--trash`、`--yes` |
| `rules`、`rules list` | 列出所有規則（id、類別、原本風險、有效風險、是否被 override、是否為使用者自訂）、ignore 清單與規則檔路徑，唯讀；`--json` 的每條規則另有處理方式 `cleanup_strategy` | `--json` |
| `rules set-risk <ID> <RISK>` | 在使用者規則檔裡改一條規則的風險（`low`、`medium`、`high`、`protected`） | |
| `rules reset <ID>` | 移除一條規則的風險 override | |
| `rules ignore <PATH>`、`rules unignore <PATH>` | 把路徑加入、移出 ignore 清單 | |
| `rules path` | 只印出使用者規則檔的路徑 | |
| `history` | 列出過去的清除紀錄，新的在前，dry run 也列出；每一列有該次執行的 disposal（`delete` 或 `trash`） | |

`PATH` 預設是 home。全域旗標：

| 旗標 | 作用 | 預設 |
|---|---|---|
| `--home <DIR>` | 規則裡 `~` 的展開位置，也是預設的掃描根目錄 | `$HOME` |
| `--db <FILE>` | 清除紀錄資料庫 | `<home>/Library/Application Support/shift-out/history.db` |
| `--rules <FILE>` | 使用者規則檔 | `<home>/Library/Application Support/shift-out/rules.local.toml` |
| `--cache-dir <DIR>` | 掃描結果存檔的目錄，每個掃描根目錄一個檔案 | `<home>/Library/Application Support/shift-out/scan-cache` |

`shift-out --help` 列出所有指令、全域旗標與範例；每個指令的 `--help` 列出各旗標可接受的值與預設值。

CLI 的規則、選取、掃描存檔、類別容量與資料檔位置都呼叫 core 的 `shift_out_core::app`，CLI 本身只做參數解析與輸出格式。

### 掃描與存檔

- `scan`、`junk`、`clean` 開始時先整理 `--cache-dir`：刪掉掃描根目錄已經不存在的存檔、格式版本不同的存檔，以及存檔中斷留下的暫存檔。整理失敗不影響指令，也不印訊息。其他指令不碰這個目錄。
- `scan`、`junk`、`clean` 預設每次執行都重新掃描。掃描完成就存檔到 `--cache-dir`，覆蓋同一個根目錄先前的存檔；存檔與 Desktop 共用。存檔寫入失敗只在 stderr 印一行警告，這次的結果照常輸出。
- 加 `--saved-scan` 時，該根目錄有存檔就直接用存檔、不掃描，並印一行 `Using the scan saved 3 hours ago (2026-12-05 10:11:12 UTC); run without --saved-scan to rescan`；沒有存檔就照常掃描並存檔，不印這一行。這一行在 `scan` 與 `junk` 是輸出的第一行，在 `clean` 接在篩選條件那一段之後；`--json` 時印到 stderr。
- `clean --execute` 真正執行清除時先刪除該根目錄的存檔，再開始移除項目；結束後存回清除後的掃描結果（core 在記憶體中扣掉被移除的項目，不重新掃描），所以接下來的 `--saved-scan` 與 Desktop 看到的是清除後的狀態，被移除的項目不在裡面。這一步不印任何東西，存檔寫入失敗時在 stderr 印一行警告。有項目失敗時不存，該根目錄沒有存檔，下一次 `--saved-scan` 照常掃描。dry run 與在確認提示取消的執行都保留存檔。用存檔清除時，每個項目在執行前仍逐項重新驗證（見 [cleanup.md](cleanup.md)）。

### `scan` 的輸出

- `Storage categories:` 區塊在最大項目清單之前：每個非空類別一列，列出大小、佔掃描總量的百分比與類別名稱（Applications、Documents、Developer、System Data、Trash、Other）。掃描根目錄在 home 底下時只會出現適用的類別，例如掃 `~/Library/Caches` 只有 System Data。分類規則見 [architecture.md](architecture.md)。
- `--json` 輸出一個物件：`root`、`from_saved_scan`、`scanned_at`（UTC）、`complete`、`entries`、`bytes`、`categories`（六個類別都列出，各有 `category`、`bytes`、`share_percent` 與最大的資料夾 `folders`，最多 10 個）、`largest`（最大的直接子項目，數量由 `--top` 決定）、`volume`（`used_bytes`、`not_covered_bytes`）。掃描不完整的警告印到 stderr。
- `--category <NAMES>` 只算指定的類別，`--exclude-category <NAMES>` 算指定類別以外的全部。名稱是 `applications`、`documents`、`developer`、`system-data`、`trash`、`other`，不分大小寫，用逗號分隔，旗標也可以重複（`--category developer,system-data` 與 `--category developer --category system-data` 相同）。不認得的名稱是參數錯誤，訊息列出所有名稱；兩個旗標同時使用也是參數錯誤。可以與 `--saved-scan` 併用。兩個旗標都沒有時，輸出就是上面兩點所寫的樣子。
- 有 `--category` 或 `--exclude-category` 時，文字輸出有兩處不同，其餘區塊不變：
  - `Storage categories:` 的每一列在類別名稱前面多一個詞 `included` 或 `excluded`，區塊最後多一列被算進去的總量：`213.0 KB   57.1%  included total (developer,system-data)`，百分比是佔掃描總量，括號裡是被算進去的類別。
  - 最大項目清單的標題是 `Largest 2 of 5 items in the included categories:`。清單是掃描根目錄的直接子項目裡，含有被算進去的類別的那些；每一列是大小、佔被算進去的總量的百分比、名稱，由大到小。大小只算該項目裡屬於被算進去的類別的部分，例如排除 Developer 時 `Library` 的大小不含 `~/Library/Developer`。整個不在被算進去的類別裡的項目不列出。`--top <N>` 決定列幾個（預設 20）。沒有任何項目時印 `Nothing in this scan is in the included categories.`。
  - 各列加總可能小於被算進去的總量，差額是掃描根目錄自己佔的 block（它所屬的類別被算進去時），沒有 `--category` 時的清單也是這樣。
- 有 `--category` 或 `--exclude-category` 時，`--json` 的物件多兩個欄位：`included_categories`（被算進去的類別名稱，依固定順序）與 `included_bytes`；`largest` 是同一份清單，每一筆是 `{name, bytes, share_percent}`，`bytes` 是被算進去的大小。`categories` 不變。
- 只算一部分類別時每個項目的大小與哪些項目列出，是 core 的 `app::FilteredView`，與 Desktop 的 Disk Analyzer 同一份。

### `junk` 的輸出

- 表頭是 `RECLAIM`、`RISK`、`RULE`、`PATH`。每個候選項目一列（預估可回收容量、風險、規則、路徑），下面是 `why:`、`effect:`、`cleanup:`。`cleanup:` 是處理方式：`remove its files`、`managed by …`、`inspect only …`。`clean` 選不到的項目多一行 `not selectable:`，內容是 core 的 `app::exclusion_reason`，與 Desktop 側邊欄的 Not selectable 相同：Protected、managed（寫出該自己執行的指令）、inspect only，或不能重新產生；最後一種在句子後面接 `Add --include-not-regenerable to select it.`，加了 `--include-not-regenerable` 就沒有這一行。

- 候選項目在磁碟上的大小比預估可回收容量大時，該列下面、`why:` 上面多一行 `on disk: <size> (<shared> shared through hard links, stays on disk)`；兩個數字相同時沒有這一行。`<shared>` 是 core 的 `app::shared_bytes`。
- 清單後面的 `Estimated reclaimable by risk:` 是各風險等級的預估可回收容量加總；最後一行寫出 `shift-out clean` 預設會刪除幾個項目，以及 `estimated to free` 多少。
- `--json` 的每個物件有 `estimated_reclaimable_bytes`、`size_on_disk_bytes`、`shared_bytes` 三個數字欄位。
- 兩個數字的定義見 [junk-detection.md](junk-detection.md) 的「候選項目」。

### 篩選

`junk` 與 `clean` 共用三個篩選旗標。`junk` 用來篩選列出的項目（`--json` 也一樣），`clean` 用來篩選要清的項目：

| 旗標 | 作用 | 預設 |
|---|---|---|
| `--risk <LEVELS>` | 逗號分隔的風險等級：`low`、`medium`、`high`（例：`--risk low,medium`）。不接受 `protected`。只能給一次，多個等級用逗號 | `clean`：`low`；`junk`：不篩選 |
| `--min-size <SIZE>` | 預估可回收容量至少這麼大（剛好相等也算）。純數字是 bytes，或加上單位 `KB`、`MB`、`GB`、`TB`，不分大小寫，十進位（1 GB = 1,000,000,000 bytes，與顯示的容量一致），可用小數（`1.5GB`） | 不限 |
| `--rule <ID>` | 只要這個規則 id 的項目，可重複指定。有效規則集（內建加上使用者自訂）裡沒有的 id 直接報錯並以非零結束，不掃描也不清除 | 全部規則 |

### `clean` 的選取規則

選取規則就是上面「選取規則」那一套，這裡只列 CLI 的呈現方式：

- 不論旗標怎麼給，只會選處理方式是 `remove`、而且不是 Protected 的項目。
- 選到的項目怎麼被移除由 disposal 決定：預設永久刪除，`--trash` 移到垃圾桶。`--trash` 不影響選到哪些項目，也不影響任何安全檢查。
- `not_regenerable` 的項目（例如紀錄檔）要加 `--include-not-regenerable` 才會被選。加了之後，篩選條件那一行的下一行註明包含無法重新產生的項目；有選到這類項目時，dry run 的摘要與 `--execute` 的確認提示上方都顯示 `WARNING: N selected item(s) CANNOT BE RECREATED` 並逐一列出這些項目的大小與路徑；警告的後半句是 `Once deleted they are gone for good`，`--trash` 時是 `Once the Trash is emptied they are gone for good`。
- `junk` 的 `--include-not-regenerable` 不影響列出的項目，只影響最後一行「`shift-out clean` 會永久刪除多少」的統計：加了就把 Low 的 `not_regenerable` 項目算進去，並在那一行寫出對應的 `clean` 指令。
- 符合篩選條件但被排除的項目用一行註記，依原因分別列出數量：`protected`、`not removable (managed / inspect only)`、`cannot be recreated`；最後一種同時寫出 `--include-not-regenerable`。例：`2 matching item(s) are not cleaned automatically: 1 not removable (managed / inspect only), 1 cannot be recreated (add --include-not-regenerable to select them); see `shift-out junk`.`
- 內建的 High 規則（裝置備份、Xcode archive、模型、Android 虛擬裝置、Poetry 環境）處理方式都是 `remove`。`--risk high` 會選到其中 `conditional` 的項目（`poetry-virtualenvs`、`ollama-models`、`lmstudio-models`）；`not_regenerable` 的項目（`ios-device-backups`、`xcode-archives`、`android-avd`）還要加 `--include-not-regenerable` 才會被選。
- `--include-medium` 是 `--risk low,medium` 的簡寫，兩者不能同時使用。
- 輸出的第一行列出這次套用的篩選條件（風險、最小容量、規則），dry run 與 `--execute` 都一樣。這一段（篩選條件、使用者規則檔、High 警告）在掃描開始前就印出。
- `--risk` 包含 `high` 時，篩選條件下方顯示明顯的警告；選取結果裡真的有 High 項目時，dry run 的摘要與 `--execute` 的確認提示上方再顯示一次。
- 有給 `--rule` 但沒給 `--risk` 或 `--include-medium`，而且這些規則的候選項目只因為預設的 `low` 而一個都沒選到時，會印一行提示該加哪個 `--risk`。
- dry run 的每個項目標成 `would delete`，摘要是 `DRY RUN: nothing was changed. N of M item(s) would be deleted permanently, estimated to free X.`；`--trash` 時是 `would trash` 與 `would be moved to the Trash, estimated to free X once the Trash is emptied.`。X 是預估可回收容量的加總。
- dry run 與 plan 的每個項目顯示預估可回收容量；磁碟上的大小比它大的項目，下面多一行與 `junk` 相同的 `on disk:`。plan 的最後一行是 `X  estimated to free, N item(s)`，`--trash` 時是 `estimated to free once the Trash is emptied`。真正執行之後的 `Freed:` 是 core 回報的已釋放容量。
- `--execute` 先列出 plan（標題 `Plan: delete permanently`，`--trash` 時是 `Plan: move to the Trash`）與每個項目，再要求輸入 `yes` 確認；`--yes` 跳過這個確認。永久刪除時，確認提示上方有一行大寫的警告 `WARNING: THIS IS PERMANENT AND CANNOT BE UNDONE.`，說明項目不會進垃圾桶，並指出 `--trash`；提示是 `Type `yes` to delete these items permanently:`。`--trash` 時沒有這行警告，提示是 `Type `yes` to move these items to the Trash:`。
- dry run 與真正的執行都寫入清除紀錄。
- 真正執行後的摘要分開列出：選取的容量、已永久刪除的容量與項目數（`deleted permanently, N item(s)`）、跳過與失敗與未執行的數量，接著是 `Freed: X`（被刪除項目在掃描時的容量）與無法復原的說明，以及觀測到的可用空間變化。`--trash` 時列的是已移到垃圾桶的容量與項目數（`moved to the Trash, N item(s)`），沒有 `Freed:`，而是說明清空垃圾桶前空間不會釋放。有項目失敗時以非零結束。
- 真正執行時，stderr 是終端機才會顯示一行進度（`Removing 3/12 …`），結束時清掉；輸出被導向檔案或 pipe 時不顯示。

一行指令掃描並清除的例子：`shift-out clean ~/Library --risk low,medium --min-size 1GB --execute`；移到垃圾桶的寫法：`shift-out clean ~/Library --execute --trash`。

### `history` 的輸出

每個項目一列，新的執行在前：`TIME (UTC)`、`MODE`（`dry-run` 或 `execute`）、`DISPOSAL`（`delete` 或 `trash`）、`OUTCOME`（`deleted`、`would delete`、`trashed`、`would trash`、`skipped`、`FAILED`、`not executed`）、`SIZE`、`PATH`，有原因時接在路徑後面的括號裡。沒有記錄 disposal 的既有紀錄顯示為 `trash`。

### 使用者規則檔

格式與語意見 [junk-detection.md](junk-detection.md) 的「使用者規則檔」。

- `junk` 與 `clean` 的規則集一律是內建規則加上使用者規則檔。檔案壞掉或套用失敗（例如 override 一條內建的 Protected 規則）就直接報錯並以非零結束，錯誤訊息帶檔案路徑，不掃描也不清除。警告（例如 override 指到不存在的 rule id）印到 stderr，照常執行。
- 檔案不是空的時候，`clean` 在 `Filters:` 那行下面多印一行，列出檔案路徑與 override、ignore、額外規則的數量。
- `rules set-risk` 的 id 必須在有效的規則集裡；原本風險是 Protected 的規則一律拒絕，不寫檔。`rules reset` 在沒有 override 時只說明沒有東西可移除。
- `rules ignore` 與 `rules unignore` 的路徑：相對路徑先以目前目錄展開，去掉 `.` 與結尾的斜線；home 底下的路徑存成 `~/...`，其他存絕對路徑；含 `..` 的路徑拒絕。Desktop 的「Never clean this」用同一個寫法。
- 會寫檔的子指令流程都是：載入、修改、確認修改後的檔案載入得回來、存檔、印出改了什麼。沒有東西可改時不寫檔。原本就壞掉的檔案不會被改寫。
- 存檔會重新產生整個檔案，手動編輯時寫的註解與排版會消失。
- 自訂規則（`[[rule]]`）要自己編輯檔案加入，CLI 沒有對應的指令。

## Desktop

視覺參考圖：[assets/ui-concept.png](assets/ui-concept.png)。做出來的版面依照這張圖：深色主題、單一視窗、左側 sidebar、右側上方是 header、Disk Analyzer 的主體是旭日圖。圖上 sidebar 的 Duplicates、Developer、Applications 三項不在 App 裡。

### 版面

- Sidebar 有四項：Disk Analyzer、Junk Inspector，分隔線下方是 History、Settings。
- Header 在每個畫面都有：掃描根目錄的名稱、掃描量與狀態（`Not scanned`、`Scanning…`、`Loading saved scan…`、`Scan completed`、`Scan incomplete`、`Cleaning…`、`Updating scan…`）、資料的時間（例：`Scan completed · Scanned 3 hours ago (saved scan)`）、`Scan` / `Rescan` 按鈕（掃描中變成 `Cancel`，清除進行中不能按），以及一行磁碟用量的文字（Junk Inspector 沒有這一行）。
- 磁碟用量只有文字，沒有容量條：`Volume: … used · … free of …`。Disk Analyzer 的類別容量條在畫面上時，可用空間由它的圖例顯示，這一行是 `Volume: … used of …`，所以已用、可用、Not covered 各只出現一次。Junk Inspector 不顯示這一行，高度留給候選清單。
- 掃描中顯示已掃描的項目數、已發現的容量、經過時間與目前的資料夾，不顯示百分比。
- 取消掃描後畫面回到掃描前的樣子（上一次的掃描結果，或沒有結果的空畫面），header 顯示 `Scan cancelled.`。被取消的掃描不產生結果，也不存檔。

### Disk Analyzer

- 沒有掃描結果時顯示 `Scan Home` 與 `Choose Folder…` 兩個按鈕。
- 類別容量條（類似 macOS 設定的「儲存空間」）：每個非空類別一段（Applications、Documents、Developer、System Data、Trash、Other），接著是「Not covered by this scan」（磁碟已用量減掉掃描總和），最後是「Free」。這是畫面上唯一的磁碟容量條。下面的圖例列出顏色、類別名稱與大小，Not covered 那一項寫成 `Not covered by this scan (other folders, unreadable locations, snapshots)`；每個類別的圖例是一個開關（見下面「類別開關」）。分類規則見 [architecture.md](architecture.md) 的「Desktop 的類別容量條」。
  - 只算掃描範圍內的東西，而且 home 底下的 dot 目錄（`.npm`、`.cargo`、`.cache`…）算在 Developer；macOS 把它們算在 Documents。所以數字不會與 macOS 設定完全一致。
- 類別開關：
  - 這次掃描裡有容量的每個類別，圖例都是一個開關，預設全部算進去。點一下把該類別排除，再點一下算回來。可以同時排除多個。
  - 狀態由圖例最前面的方框表示：打勾（填滿）是算進去，空框是排除；排除的類別，名稱用次要文字色、大小用停用文字色。色點維持類別的顏色，所以狀態不只靠顏色表示。
  - `Not covered by this scan` 與 `Free` 不是開關：沒有方框、沒有 hover、沒有 pointer 游標。
  - 有類別被排除時，圖例最後出現 `Include all`，點一下全部算回來。
  - 容量條上被排除的類別那一段畫成容量條底色，寬度不變，其他段的位置不動。
  - 容量條以下的所有東西只算被算進去的類別：旭日圖的每一圈、圖中央的總量、清單的列與大小、佔比（分母是目前目錄被算進去的大小）。整個屬於被排除類別的資料夾不出現在圖與清單上；同時含有兩種類別的目錄（home、`~/Library`）留著，大小只算被算進去的部分。全部類別都算進去時，每個目錄的大小與子項目就是檔案樹本身的。
  - 排除類別之後，往下鑽的還是實際的目錄，breadcrumb 還是實際的路徑。
  - 目前目錄在切換之後沒有任何被算進去的東西時，畫面移到往上最近一個還在清單上的目錄，最遠到掃描根目錄。
  - 有容量的類別全部被排除時，旭日圖的位置顯示 `No category is included` 與 `Include all` 按鈕，清單是空的。
  - 每次新的掃描、每次開啟另一個根目錄，開關回到全部算進去。
  - 開關是一組「被算進去的類別」，與 CLI 的 `scan --category`、`scan --exclude-category` 是同一組；每個項目的大小與哪些項目列出是 core 的 `app::FilteredView`，兩個 client 同一份。
- 旭日圖（三圈）、breadcrumb、目前目錄的子項目清單（名稱、佔比與大小，由大到小）。圖的中央是目前目錄的名稱與大小。點資料夾（圖上的區塊、清單的列、breadcrumb 的項目）往下鑽或往上回；檔案的區塊與列不能點，沒有 pointer 游標。breadcrumb 以 `›` 分隔，是掃描根目錄到目前目錄的實際路徑。
- 旭日圖的第一圈是目前目錄的子項目，與清單同一批、同一個順序；太窄的兄弟區塊合併成一個中性色的 `Other (N items)` 區塊，它不能點。
- 旭日圖區塊上的名稱：
  - 夠大的區塊上直接寫名稱，文字是水平的，置中在區塊的中點（圈的中間半徑、角度的中間），不彎曲也不旋轉。
  - 名稱比區塊寬時截短並加上 `…`；連三個字加 `…` 都放不下的區塊不寫名稱。能放多寬由圈的厚度、弧長與區塊在圓上的位置決定：在圖的上方與下方文字沿著弧放，在左右兩側文字橫跨圈的厚度。
  - 名稱彼此不重疊；會重疊時，比較小的區塊不寫。
  - 文字用深色（Graphite），在每一個區塊顏色上對比至少 4.5:1。
- 滑過任何區塊（有沒有寫名稱都一樣），圖的中央換成該區塊的名稱、大小與佔比（例：`12.3% of this folder`），圖上方那一行顯示完整的名稱、大小與佔比；滑鼠離開後中央回到目前目錄。被滑過的區塊變亮。
- 圖與清單連動：滑過清單的一列，第一圈對應的區塊變亮，中央顯示它的資訊；滑過第一圈的區塊，清單上對應的列有底色。
- 清單的每一列有「Reveal in Finder」。
- 這個畫面只能看與導覽，沒有任何刪除或清除動作。

### Junk Inspector

流程：候選清單、`Review Cleanup`（dry run）、`Remove N items…`、確認對話框、載入畫面（移除、重新掃描、辨識 junk 三個步驟）、回到候選清單。真正的清除只能從確認對話框的 `Delete permanently` 或 `Move to Trash instead` 觸發。預設是永久刪除，空間立即釋放；移到垃圾桶是對話框裡另外選的做法。

- 版面：左邊由上到下是工具列、篩選條件摘要列（有篩選條件時才有）、候選清單；右邊是寬 300 px 的側邊欄，顯示選中那一列的完整資訊；兩者下方是一列選取總計與 `Review Cleanup`。候選清單佔左欄剩下的全部高度；會捲動的只有候選清單與側邊欄。視窗預設 1280 × 780，最小 1100 × 740。最小視窗下工具列折成兩排，清單顯示 15 列，有篩選條件摘要列時 14 列，PATH 欄寬 142 px；預設視窗下工具列一排，清單顯示 18 列，有篩選條件摘要列時 17 列，PATH 欄寬 322 px。這些數字由 `junk_layout` 的常數算出，畫面用同一組常數。
- 候選清單的欄位：RECLAIMABLE、RISK、RULE、PATH，依 RECLAIMABLE 由大到小。RECLAIMABLE 是預估可回收容量（移除這個項目能釋放多少），不是資料夾在磁碟上的大小；同一個資料夾在 Disk Analyzer 顯示的是後者。排序、大小篩選、風險 chip 的總計、選取總計與 Review 的總計都用預估可回收容量，與 CLI 的 `--min-size` 相同。
  - RULE 欄寬 180 px，放不下的規則名稱結尾是 `…`。
  - PATH 欄放不下整個路徑時從中間截短：保留開頭的幾段與最後一段，中間是 `…`，例如 `~/Library/…/com.spotify.client`；開頭能留幾段就留幾段。連第一段與最後一段都放不下時是 `…/最後一段`，再放不下就是 `…/` 加上最後一段的開頭與第二個 `…`。寬度用估計的字寬計算，與旭日圖區塊名稱是同一套估計。
  - 完整的規則名稱與路徑在側邊欄。
- 可以勾選的項目依照上面的「選取規則」：處理方式是 `remove`、而且不是 Protected。Low、Medium、High 都可以勾選。Protected、inspect-only、managed 的項目列在清單裡但不能勾選，側邊欄會說明原因。
- 掃描完成時自動勾選的是預設選取（`app::select` 加 `Filter::default_for_clean()`）：Low、處理方式是 `remove`、而且不是 `not_regenerable` 的項目。
- 篩選是一個 `app::Filter`（最小容量、規則 id、是否包含 `not_regenerable`），三個條件同時成立；風險等級由風險 chip 在按下時帶入。所以同一組條件下，畫面選到的項目與 CLI 的 `--risk`、`--min-size`、`--rule`、`--include-not-regenerable` 選到的完全相同。三個條件都在 Filters 對話框裡設定。
- 工具列：
  - 風險 chip：每個有可勾選項目的風險等級一個（Low、Medium、High），沒有可勾選項目的等級不顯示。chip 的文字是等級、該等級在目前篩選下可勾選的項目數、預估可回收容量的加總，例如 `Low 2 · 136.5 MB`。chip 左邊的方框是狀態：空框是都沒選，一條橫線是選了一部分，填滿是全選。點一下勾選這些項目；這些項目已經全選時再點則全部取消。chip 只會動到目前篩選顯示、而且可以勾選的列。該等級在目前篩選下沒有可勾選項目時，chip 留在原位，文字是 `Low 0`，不能點。
  - `Clear`：文字按鈕，清空所有勾選，包含被篩選隱藏的項目；沒有勾選時不能按。
  - `Filters` 按鈕在工具列右邊，開啟 Filters 對話框。有篩選條件時文字帶條件的數量（`Filters · 2`，每個規則算一個條件），邊框是強調色。
  - 寬度不夠時 chip 與 `Clear` 折到下一排，`Filters` 留在右上。
- 篩選條件摘要列：有篩選條件時才出現，一行，高 26 px。每個條件一個標籤，文字後面是 `×`：大小（`≥ 1 GB ×`）、每個規則 id（`npm-cache ×`）、`Not regenerable ×`。點標籤移除那個條件，其餘條件不動；移除 `Not regenerable` 與取消「Include items that cannot be regenerated」相同，會取消這類項目的勾選。標籤比這一行寬時左右捲動。右邊是被篩選隱藏但仍勾選的項目數（`3 selected hidden`，有才顯示）與 `Reset`；`Reset` 移除所有條件，不動勾選。
- Filters 對話框：標題 `Filters`，寬 620 px，蓋在整個視窗上，後面的畫面變暗。每個修改立即生效，後面的清單跟著更新，沒有 Apply。
  - `Reclaimable size`：大小篩選 chip，比較的是預估可回收容量：`All`、`≥ 10 MB`、`≥ 100 MB`、`≥ 500 MB`、`≥ 1 GB`、`≥ 5 GB`、`≥ 10 GB`（十進位單位，剛好等於門檻的項目算在內）。使用中的那一個有底色與一個實心方點。重新掃描後沿用原本選的大小。
  - `Rules`：一個清單，最高 280 px，超過的部分上下捲動。第一列是 `All rules`，點它清空規則篩選；接著是這次掃描裡有候選項目的每個規則，一列有方框、規則名稱、規則 id、它在目前大小篩選下的項目數，順序與候選清單相同（最大項目所屬的規則在前）。點一列把規則加入或移出篩選，可以同時選多個。修改規則檔後，已經沒有候選項目的規則會自動從篩選裡移除。
  - `Include items that cannot be regenerated`：一個方框，預設不勾。不勾時 `not_regenerable` 的項目不能勾選，風險 chip 也不會選到，側邊欄說明原因並指出這個選項在 Filters 裡；勾了之後才能勾選，chip 也會算進去。勾它本身不勾選任何項目；取消會取消這些項目的勾選。方框下面有一行說明。候選清單過期時（見下面的過期狀態）這個選項不能改。
  - 最下面一行說明：「Low, Medium and High select only among the rows these filters show. Checked rows that a filter hides stay selected.」
  - 按鈕是 `Reset`（移除所有條件，沒有條件時不能按）與 `Done`。Escape 與在對話框外面按下滑鼠都與 `Done` 相同：關閉對話框，修改保留。這一點與確認對話框不同，確認對話框點外面沒有反應。
  - 對話框只在候選清單上能開啟：掃描中、清除進行中、Review 畫面與確認對話框開著時都不能開，這些情況發生時開著的對話框會關閉。它是畫面狀態，不是清除流程的階段。
- 篩選只決定清單顯示哪些列與 chip 作用的範圍，切換篩選本身不改變勾選；被篩掉但仍勾選的項目照樣算進選取總計與 Review。沒有任何列符合時顯示「No candidates match the reclaimable size and rule filters.」。
- 頁尾：右邊是選取總計與 `Review Cleanup`。選取總計是勾選的項目數與它們的預估可回收容量，例如 `14 selected · 35.7 GB`。
- 側邊欄：沒有選中任何列時是一行「Select a row to see what it is, why it is listed and what cleaning it would do.」，寬度相同。點一列後由上到下是：
  - 規則名稱與風險等級。
  - 完整路徑，折行，不截短。
  - Reclaimable（預估可回收容量）與 Size on disk（磁碟上的大小）兩行；兩個數字不同時多一段 Shared，內容是 core 的 `app::shared_explanation`，例如「3.5 GB is shared with files outside this item through hard links and stays on disk.」。
  - 命中的理由（Why），每個理由一行。
  - Side effect。
  - Regenerable 與 Cleanup。Cleanup 寫的是處理方式，`remove` 的項目是 `Remove its files`，用詞與 CLI 相同。
  - 不能勾選時的原因（Not selectable），標題是警示色。句子來自 core 的 `app::exclusion_reason`，與 CLI 的 `junk` 清單裡 `not selectable:` 那一行相同；managed 項目會寫出該自己執行的指令。原因是不能重新產生時，句子後面接著「Turn on "Include items that cannot be regenerated" in Filters.」。
  - `Reveal in Finder`：在 Finder 顯示這個項目，不改任何東西。
  - `Never clean this`：把該項目的路徑加進使用者規則檔的 ignore 清單（寫法與 CLI 的 `rules ignore` 相同：home 底下的路徑存成 `~/...`，其他存絕對路徑），存檔後立刻重新辨識。按鈕下面有一行說明。候選清單過期時不能按。
  - 內容比側邊欄高時，側邊欄自己上下捲動。
- Review 畫面是永久刪除的 dry run（`app::run_cleanup` 加 `RunMode::DryRun(Disposal::Delete)`）：列出每個項目的結果（`Would delete`，或 `Skipped` 與原因）與副作用，以及一行總計「N of M items would be deleted permanently, estimated to free X.」；按鈕是 `Cancel` 與 danger 樣式的 `Remove N items…`。`Remove N items…` 只開啟確認對話框，不移除任何東西；dry run 沒有任何項目通過檢查時不能按。資料來自上一次啟動留下的存檔時，Review 畫面會顯示掃描時間。
  - 選取裡有 High 項目時（`Selection.includes_high`），清單上方有一個 danger 色邊框的警告框，標題是「Warning: High risk items are selected」。
  - 選取裡有 `not_regenerable` 項目時，清單上方有一個警告框寫出數量（「N of these items cannot be regenerated」），並說明刪除後無法再產生；這些項目各自的那一列第二行以「Cannot be regenerated ·」開頭。
- 確認對話框是 modal：蓋住整個視窗，後面的畫面變暗，sidebar、header 與 Review 畫面都不能點；點對話框外面沒有作用。
  - 標題是「Delete N items permanently?」。
  - 內文第一行以「Estimated to free X.」開頭，接著寫明這些項目會被永久刪除、不進垃圾桶、無法復原。選取裡有 High 項目、有 `not_regenerable` 項目時各多一行以 `Warning:` 開頭的警告。最後一行說明 `Move to Trash instead` 把項目留在垃圾桶，清空垃圾桶前空間不會釋放。
  - 三個按鈕：`Cancel`（回到 Review，什麼都沒變）、`Move to Trash instead`（同一個流程，disposal 是 `Trash`）、`Delete permanently`（danger 樣式，disposal 是 `Delete`）。真正的清除只有這兩個按鈕能啟動。
  - Escape 等同 `Cancel`。沒有預設按鈕，Return 不會確認。
- 按下 `Delete permanently` 或 `Move to Trash instead` 之後，Junk Inspector 整個換成載入畫面，直到回到候選清單：
  - 步驟列有三個步驟：`1 Removing`、`2 Updating scan`、`3 Finding junk`。第二步是在記憶體中把被移除的項目從掃描結果拿掉，不重新掃描磁碟，通常一下子就完成。core 判斷需要重新掃描時（有項目失敗，它可能只被刪掉一部分），第二步的名稱是 `2 Rescanning`，整個根目錄重新掃描一次。每個步驟有一個方框與一行狀態文字：做完的是填滿的方框與 `done`，進行中的是方框裡一個實心方點與 `in progress`，還沒輪到的是空框與 `waiting`。
  - 畫面上只有一條進度條。Removing 時它顯示確定的進度：已處理項目的容量除以 plan 的總容量（plan 的容量是 0 時用項目數），旁邊寫 `Removing 3 of 12` 與百分比，下面是目前項目的路徑（home 寫成 `~`，太長時從中間截短，頭尾都留著）。Updating scan、Rescanning 與 Finding junk 的總量未知，進度條是一個由左往右重複移動的色塊，不顯示百分比；Updating scan 時旁邊寫「Taking the removed items out of the scan; the disk is not scanned again」，Rescanning 時下面是掃描的進度文字（已掃描的項目數、已發現的容量、經過時間、目前的資料夾）。標題依步驟是 `Updating the scan…`、`Rescanning…`、`Finding junk in the updated scan…` 或 `Finding junk in the new scan…`。沒有為了讓步驟看得見而加的延遲。
  - Removing 不能取消，視窗不能關閉。`Stop rescan` 只在重新掃描的那條路上出現（Rescanning，以及它之後的 Finding junk；header 的 `Cancel` 作用相同）：它只停止重新掃描，移除已經完成。Updating scan 與它之後的 Finding junk 沒有可以停止的東西，那裡只有一行「The removal is done. The list comes back as soon as the scan is updated.」。Removing 以外的步驟視窗可以關閉。
  - 三個步驟期間，header 的 `Rescan`、開啟另一個資料夾、Review、勾選、Filters 對話框（包含「Include items that cannot be regenerated」），以及 Settings 的 Reload、Remove 與風險選項都不能用；第二次清除也無法開始。
  - 移除、掃描結果的更新、重新掃描與辨識都在背景執行，視窗照常重畫與回應；移除的進度每 100 ms 讀一次。Review 的 dry run 只做檔案狀態檢查，直接在按下時完成。
- 辨識完成後自動回到候選清單，沒有必經的結果畫面：清單來自更新後的掃描結果（或重新掃描的結果），被移除的項目不在裡面；Disk Analyzer 顯示同一棵樹，容量已經扣掉被移除的項目，沒有「Items were removed after this scan. Rescan to see the current state.」那一行（它只在清除進行中與過期狀態出現）。Header 的掃描時間仍是原本那次掃描的時間，`Rescan` 按鈕照常可以按。勾選是預設選取；大小篩選、規則篩選與「Include items that cannot be regenerated」維持清除前的值（已經沒有候選項目的規則從規則篩選移除）。清單上方有一則結果通知，按 `Dismiss` 關掉：
  - 第一行是 `Deleted N items, X freed`；移到垃圾桶時是 `Moved N items to the Trash; space is freed when the Trash is emptied`。
  - 有項目被跳過、失敗或未執行時多一行，例如 `2 skipped, 1 failed`，旁邊的 `Details` 開啟逐項結果的畫面（每個項目的結果、原因與副作用），畫面上有 `Back`。這個畫面只能從結果通知進入。
  - 取得到時，一行觀測到的可用空間變化；寫入清除紀錄失敗、刪除存檔失敗時各一行錯誤訊息。
- 重新掃描被停止，或沒有產生掃描結果時，回到候選清單的過期狀態：清單還是清除前那次掃描的內容，上方除了結果通知還有 `Rescan` 按鈕與一行「This list is out of date: it is from the scan before the cleanup. Rescan before cleaning again.」。這個狀態下不能勾選、不能 Review、不能清除，直到一次掃描完成；完成後篩選與結果通知同樣保留。

### History

清除紀錄，每個項目一列：時間（UTC）、模式（Dry run 或 Cleanup）、disposal（`Delete` 或 `Trash`，該次執行用的是哪一種，與 CLI 的 `history` 相同）、結果、大小、路徑與原因。Dry run 也列出，CLI 寫入的紀錄也在這裡。

### Settings

編輯使用者規則檔（`rules.local.toml`，見 [junk-detection.md](junk-detection.md)）。沒有文字輸入欄位。

- 顯示檔案路徑、「Reveal in Finder」（檔案不存在時先建立一個空檔）與「Reload」（重新讀檔，給手動編輯過檔案的人用）。自訂 `[[rule]]` 只能手動編輯檔案。
- Ignore 清單，每一項有 `Remove`。
- 規則清單：名稱、id、原本風險、有效風險，以及每條規則的風險選項 `Default`、`Low`、`Medium`、`High`、`Protected`（`Default` 是移除 override）。原本風險是 Protected 的規則沒有選項。使用者自訂的規則標示 user-defined。
- 每次修改都先存檔，再用記憶體裡的檔案樹重新辨識（不重掃），並清空所有勾選、退出進行中的 Review。存檔失敗就顯示錯誤，狀態不變。透過這裡的修改會重寫整個檔案，手寫的註解會消失。
- 清除的三個步驟（移除、重新掃描、辨識 junk）期間不能修改規則：Reload、Remove 與風險選項都不能按，頁面上方顯示「A cleanup is running. The rules can be changed when it has finished.」。

### 使用者規則檔的套用

與 CLI 相同，規則集一律是內建規則加上使用者規則檔。桌面版每次辨識前（掃描完成、載入存檔、Settings 的修改與 Reload）都重新套用使用者規則檔。檔案壞掉或套用失敗時 fail closed：Junk Inspector 與 Settings 顯示錯誤，沒有候選項目，Review 與清除都會被拒絕，也不能從 Settings 修改（避免蓋掉手寫的內容），修好檔案按 Reload 才恢復。警告（例如 override 指到不存在的 rule id）只顯示，不擋。

### 掃描結果存檔（scan cache）

- 掃描完成（不含被取消的）就存檔，每個掃描根目錄一份，重掃會覆蓋。存檔與 CLI 共用：CLI 掃過的根目錄，Desktop 也能直接顯示。
- 每次啟動整理一次存檔目錄，在背景執行，而且在這次啟動第一次讀取或寫入存檔之前完成：刪掉掃描根目錄已經不存在的存檔、格式版本不同的存檔，以及存檔中斷留下的暫存檔。失敗不顯示訊息。
- 啟動時如果 home 有存檔就直接顯示，不掃描；沒有存檔時等使用者按 Scan。用「Choose Folder…」選的資料夾有存檔也直接顯示，沒有才掃。
- Header 的 `(saved scan)` 表示這份資料不是這次啟動掃的。
- 候選項目不存檔，每次都從載入的檔案樹重新辨識。
- 可以直接用存檔的資料清除（清除前會逐項重新驗證，見 [cleanup.md](cleanup.md)）。按下確認後，移除項目前先刪掉存檔，所以清除中途被中斷也不會留下描述清除前狀態的存檔。移除結束後存回清除後的掃描結果，下次啟動直接顯示它；需要重新掃描時，存的是那次重新掃描的結果。

## 視覺識別

品牌色四個，其他顏色都由它們推導，全部定義在 `crates/desktop/src/ui.rs`，view 裡不寫死顏色。

| 名稱 | 色碼 | 用途 |
|---|---|---|
| Graphite | `#17191C` | 頁面背景、icon 底板 |
| Ivory | `#F5F5F0` | 主要文字、icon 圖形 |
| Slate | `#8B919A` | 次要文字 |
| Mint | `#A4D4B4` | 唯一的強調色：主要按鈕、選取狀態、低風險 |

- 語意色：中風險用琥珀色，高風險與確認清除的按鈕用珊瑚紅，Protected 用藍色。
- 類別容量條與旭日圖用一組八個低彩度色，從 Mint 開始。顏色旁邊一律有文字與容量。
- `ui.rs` 的測試會計算對比度：主要文字至少 7:1，次要文字與語意色至少 4.5:1。

App icon 的母版是 `assets/icon.svg`，用 `assets/build-icon.sh` 產生 `assets/Shift.iconset/` 與 `assets/Shift.icns`。App bundle 使用 `Shift.icns`。`assets/Shift.icon` 是 Icon Composer 格式的來源檔。
