# Product

## 核心訴求

把 Mac 上的 System Data 盡可能減到最少。

DaisyDisk 回答的是「空間去哪了」。這個工具要回答的是「哪些東西佔了空間，而且我其實不需要」，並且能安全地把它清掉。

其他功能都為這件事服務。一個功能如果不能幫忙找出或清掉 System Data，就排在後面。

## System Data 是什麼

macOS 儲存空間設定裡的 System Data 大致是「歸不進 App、文件、照片等類別的其他所有東西」，主要來源：

- `~/Library` 底下的快取、紀錄檔、Application Support、Containers、Developer 資料
- `/Library` 與 `/private/var` 底下的系統層快取、紀錄檔、暫存檔
- APFS local snapshot（Time Machine 產生）
- swap 與 sleepimage
- 垃圾桶內尚未清空的內容

這代表兩件事：

1. 主戰場是 `~/Library`，不是使用者的專案資料夾。專案資料夾內的內容（`node_modules`、`target`、`.next`、Nx cache、`__pycache__`、virtual environment、Git worktree）不算 System Data，這個工具不清。
2. 有一部分 System Data 不是檔案掃描看得到的（snapshot、受限目錄）。工具必須把這塊差額標成 Unaccounted Space 顯示出來，不能假裝不存在。

具體清除目標見 [junk-detection.md](junk-detection.md)。

## 三個領域

| 領域 | 做什麼 | 定位 |
|---|---|---|
| Disk Analyzer | 掃描、容量統計、旭日圖、目錄探索 | 基礎，讓使用者看得到空間分布 |
| Junk Inspector | 辨識可清除項目，附上理由與風險 | 產品的差異所在 |
| Cleanup Engine | 安全清除、回報實際回收的空間 | 把辨識結果變成真的空間 |

Developer Inspector 是 Junk Inspector 裡針對開發工具的一組規則與一個專屬畫面，不是第四個引擎。

## 兩個 client

- **CLI**：headless 掃描、列出候選項目、執行清除。先做，用來驗證引擎，也可以單獨使用。
- **GPUI Desktop**：旭日圖與檢視、勾選、確認的完整介面。

兩者只透過 Application Layer 使用引擎，功能上 CLI 做得到的 Desktop 都做得到，反之不必然。

CLI（binary 名稱 `shift-out`）的指令：

| 指令 | 作用 | 旗標 |
|---|---|---|
| `scan [PATH]` | 掃描並列出最大的項目，唯讀 | |
| `junk [PATH]` | 列出候選項目、理由、風險、副作用，唯讀 | `--json` |
| `clean [PATH]` | 把低風險項目移到垃圾桶；預設是 dry run | `--include-medium`、`--execute`、`--yes` |
| `history` | 列出過去的清除紀錄 | |

`PATH` 預設是 home。全域旗標：`--home`（規則裡 `~` 的展開位置與預設掃描根目錄）、`--db`（清除紀錄資料庫）。`--execute` 會要求輸入 `yes` 確認，`--yes` 跳過這個確認。

## UI 構想

參考圖：[assets/ui-concept.png](assets/ui-concept.png)

- 深色主題，單一視窗，左側 sidebar，右側主內容。
- Sidebar：Disk Analyzer、Junk Inspector、Duplicates、Developer、Applications，分隔線下方是 History、Settings。
- 主內容上方：磁碟名稱、容量與掃描狀態（例：`512 GB SSD · Scan completed`）、重新掃描按鈕、一條依類別分色的容量條。
- Disk Analyzer 主體是旭日圖，中心顯示已用容量；點擊區塊往下鑽，搭配 breadcrumb 返回。

這是起點，不是定稿。

目前做出來的：

- Sidebar 有四項：Disk Analyzer、Junk Inspector，分隔線下方是 History、Settings。Duplicates、Developer、Applications 都還沒做。
- Disk Analyzer：旭日圖、breadcrumb、目前目錄的子項目清單。只能看，不能刪。
- Disk Analyzer 上方有一條類別容量條（類似 macOS 設定的「儲存空間」）：每個非空類別一段，接著是「Not covered by this scan」（磁碟已用量減掉掃描總和），剩下是可用空間。下面的圖例列出顏色、類別名稱與大小；點圖例會在右側列出該類別最大的資料夾（最多 10 個），點資料夾會把旭日圖切到那裡，再點一次圖例取消選取。分類規則見 [architecture.md](architecture.md) 的「Desktop 的類別容量條」。
  - 只算掃描範圍內的東西，而且 home 底下的 dot 目錄（`.npm`、`.cargo`、`.cache`…）算在 Developer；macOS 把它們算在 Documents。所以數字不會與 macOS 設定完全一致。
- Junk Inspector 的流程：候選清單 → Review Cleanup（dry run）→ 明確確認 → 結果 → 重新掃描。真正的清除只能從確認按鈕觸發；清除後這次掃描視為過期，必須重新掃描才能再清。
  - 候選清單上方有快速選取 chip：每個有可勾選項目的風險等級一個（Low、Medium），顯示等級、可勾選的項目數與總大小，以及目前狀態（方框圖示加上文字 none / some / all selected）。點一下勾選該等級所有可勾選項目；已經全選時再點則全部取消。旁邊的 Clear 清空所有勾選。chip 只會動到原本就能勾選的項目。
  - 大小篩選 chip：All、≥ 1 GB、≥ 100 MB（十進位單位）。只決定清單顯示哪些列，不改變勾選；被篩掉但仍勾選的項目照樣算進選取總計與 Review，並在總計旁顯示「N selected items hidden by filter」。
  - 候選項目的詳細面板有「Never clean this」：把該項目的路徑加進使用者規則檔的 ignore 清單（home 底下的路徑存成 `~/...`，其他存絕對路徑），存檔後立刻重新辨識。
- History：清除紀錄，dry run 也列出。
- Settings：編輯使用者規則檔（`rules.local.toml`，見 [junk-detection.md](junk-detection.md)）。沒有文字輸入欄位。
  - 顯示檔案路徑、「Reveal in Finder」（檔案還不存在時先建立一個空檔）與「Reload」（重新讀檔，給手動編輯之後用）。自訂 `[[rule]]` 只能手動編輯檔案。
  - 規則清單：名稱、id、原本風險、有效風險，以及每條規則的風險選項 Default / Low / Medium / High / Protected（Default 是移除 override）。原本風險是 Protected 的規則沒有選項。使用者自訂的規則標示 user-defined。
  - Ignore 清單，每一項有 Remove。
  - 每次修改都先存檔，再用記憶體裡的檔案樹重新辨識（不重掃），並清空所有勾選、退出進行中的 Review。存檔失敗就顯示錯誤，狀態不變。
- 桌面版每次辨識前（掃描完成、載入存檔、Settings 的修改與 Reload）都重新套用使用者規則檔。檔案壞掉或 `with_user` 回傳錯誤時 fail closed：Junk Inspector 與 Settings 顯示錯誤，沒有候選項目，Review 與清除都會被拒絕，也不能從 Settings 修改（避免蓋掉手寫的內容），修好檔案按 Reload 才恢復。警告（例如 override 指到不存在的 rule id）只顯示，不擋。
- 掃描結果會存在本機（scan cache），下次啟動不用重掃：
  - 掃描完成（不含被取消的）就存檔，每個掃描根目錄一份，重掃會覆蓋。
  - 啟動時如果預設根目錄（home）有存檔就直接顯示，不掃描；沒有存檔時維持原本行為，等使用者按 Scan。用「Choose Folder…」選的資料夾有存檔也直接顯示，沒有才掃。
  - Header 的掃描狀態後面顯示資料是什麼時候的，例如 `Scan completed · Scanned 3 hours ago (saved scan)`；`(saved scan)` 表示這份資料不是這次啟動掃的。Rescan 按鈕照舊，會重掃並覆蓋存檔。
  - 候選項目不存檔，每次都從載入的檔案樹重新辨識。
  - 可以直接用存檔的資料清除（清除前會逐項重新驗證，見 [cleanup.md](cleanup.md)）；資料不是這次啟動掃的時候，Review 畫面會顯示掃描時間。真正清除之後存檔會刪掉。
  - CLI 不使用 scan cache，每次都重掃。

## 不做

- 清除專案資料夾內的任何內容（`node_modules`、`target`、`.next`、Nx cache、`__pycache__`、virtual environment、Git worktree）
- Windows、Linux
- 記憶體清理、系統加速
- 防毒
- AI 判斷垃圾檔案
- 背景常駐、自動清除
- 帳號、雲端同步
- 需要 root 的操作、繞過 TCC 或 SIP
- 精確計算 APFS 共享區塊的可回收容量
