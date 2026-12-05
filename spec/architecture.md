# Architecture

架構圖見 [../README.md](../README.md)，原圖在 [assets/architecture.png](assets/architecture.png)。

## 分層

| 層 | 內容 | 規則 |
|---|---|---|
| Presentation | GPUI Desktop、Rust CLI | 只依賴 Application Layer |
| Application | Scan session、狀態、清除流程的協調 | 不含 UI 程式碼 |
| Core Engine | Scanner、Shared Index、Disk Analyzer、Junk Detector、Cleanup Engine | 不依賴 GPUI，不直接呼叫 OS-specific API |
| Platform | POSIX 與 macOS FFI | 透過 trait 提供給 Core |
| Persistence | SQLite（設定、清除紀錄）、TOML（規則）、scan cache（掃描結果的二進位檔） | |

所有東西跑在同一個 process，層與層之間用 Rust 型別、channel 與 async task 溝通，沒有 IPC。

Core 內的資料流：

    Scanner → Shared File System Index → Disk Analyzer ─┐
                                       → Junk Detector ─┴→ Cleanup Engine

掃描一次產生索引，分析與辨識都讀同一份。需要讀檔案內容的分析（重複檔案）另外按需執行。

## Crate 劃分

先用三個 crate，邊界穩定後再拆：

    shift-out/
    ├── Cargo.toml
    ├── crates/
    │   ├── core/       package `shift-out-core`；scanner、detector、cleaner、platform、storage 以 module 存在
    │   ├── cli/        package `shift-out-cli`，binary 名稱 `shift-out`
    │   └── desktop/    package `shift-out-desktop`
    ├── rules/          TOML 規則檔
    └── spec/

Package 不直接叫 `core`，因為會與 Rust 內建的 `core` 衝突。

Application Layer 一開始放在 `core` 內的一個 module。當 `core` 內某個 module 需要獨立測試或編譯時間變成問題時再拆 crate。

## 資料模型

檔案樹用 arena：所有節點放在一個 `Vec`，以 `NodeId` 互相參照，不用巢狀物件或共享指標。

```rust
pub type NodeId = u32;

pub struct FileNode {
    pub id: NodeId,
    pub parent_id: Option<NodeId>,
    pub name: OsString,
    pub kind: FileKind,              // File / Directory / Symlink / Other
    pub logical_size: u64,
    pub allocated_size: u64,
    pub modified_at: Option<SystemTime>,
    pub identity: Option<FileIdentity>,  // device_id + inode
    pub scan_status: ScanStatus,
}

pub struct FileTree {
    pub nodes: Vec<FileNode>,                 // nodes[id].id == id
    pub root_id: NodeId,
    pub root_path: PathBuf,                   // root 的絕對路徑
    pub children_index: Vec<Vec<NodeId>>,     // children_index[id] = id 的子節點
}
```

目錄節點的 `logical_size` 與 `allocated_size` 是整棵子樹的加總。

- 檔名用 `OsString`，不強制 UTF-8。
- 節點不存完整路徑，需要時沿 `parent_id` 重建（`path_of`）；反向用 `find(path)` 逐層比對名稱。
- UI 透過不可變 snapshot 或共享所有權讀取檔案樹，不在每次更新時複製。

`JunkCandidate` 與 `CleanupPlan` 分別定義在 [junk-detection.md](junk-detection.md) 與 [cleanup.md](cleanup.md)。

## Scan cache

掃描結果存檔，讓 Desktop 不必每次啟動都重掃。實作在 `core` 的 `storage::scan_cache`（`save` / `load` / `remove`），只有 Desktop 使用，CLI 不用。

- **位置**：`~/Library/Application Support/shift-out/scan-cache/`，與 `history.db` 同一層。每個掃描根目錄一個檔，檔名是根目錄路徑的 FNV-1a 64-bit hash（`<16 位 hex>.scan`），每次存檔覆蓋。檔案裡也存了根目錄路徑，載入時與要求的根目錄不同就不採用。
- **內容**：整棵 `FileTree`（每個節點的 parent、名稱的原始 bytes、類型、兩種 size、mtime、identity、scan status）、`ScanError` 清單、`complete`、`scanned_at`。節點 id 不存（id 就是位置），`children_index` 載入時由 `parent_id` 重建。Junk 候選項目不存，載入後用 `detect` 重算。
- **隱私**：檔案包含掃描範圍內的所有檔名，所以只留在本機、權限 0600。寫入是先寫同目錄的暫存檔、`fsync`、再 rename，不會留下寫到一半的檔。
- **格式**：自己寫的二進位格式，沒有額外的 crate、不壓縮。開頭是 magic（`SHOUTSCN`）與格式版本（目前 1），整數用 LEB128，結尾有 end marker。格式有任何改動都要改版本號；版本不同的檔直接當作沒有存檔，不做遷移。
- **載入時不信任檔案內容**：magic 或版本不對、檔案被截斷、結尾有多餘的 bytes、parent id 超出範圍或不在子節點之前、旗標或狀態值不認得、長度或筆數超過檔案大小所能容納，一律當作沒有存檔（回傳 `None`），不 panic，也不依檔案宣稱的長度配置記憶體。沒有 checksum，所以數值被改掉但結構仍一致的損毀偵測不到。
- **存檔時的限制**：只接受 scanner 產生的那種樹（root 是 node 0、parent 一定排在 child 前面、`children_index` 依 id 遞增）。不符合就拒絕存檔，不會寫出載入後與原本不同的檔。
- **失效**：重掃同一個根目錄會覆蓋；真正清除（非 dry run）之後刪除該根目錄的存檔；被取消的掃描不存檔。沒有依時間過期的機制，資料多舊由 UI 顯示的掃描時間告訴使用者。
- **Desktop 的流程**：`session::scanned`（掃完後存檔並建立 session）與 `session::open`（有存檔就回傳 session，沒有就回報需要掃描）都在背景 thread 執行。存檔寫入或刪除失敗只顯示訊息，不影響這次的掃描結果。

實測（2026-12-05，release build，100 萬個合成節點，檔名約 27 bytes）：存檔 71–97 ms、載入約 83 ms、檔案 55.9 MB（每個節點約 56 bytes）。

## Scanner

- 在背景 worker 執行，不阻塞 UI thread。
- 只讀 metadata：名稱、類型、logical size、allocated size、mtime、device ID、inode、權限狀態。不讀檔案內容。
- 預設不跟隨 symlink，不跨越 volume。
  - 掃描根目錄本身如果是 symlink 會被解析（它是使用者明確指定的路徑）；底下遇到的 symlink 一律不跟隨。
  - 不跨 volume 的規則已實作（`ScanOptions.cross_volumes`，比對 device ID），但沒有測試涵蓋。
- 目錄的 logical size 是子孫檔案內容長度的加總，目錄自己的 `st_size` 不計；allocated size 則包含目錄自己的 block，所以總和與 `du` 一致。
- 目前是單執行緒走訪（`std::fs::read_dir`）。
- 單一檔案失敗不中止掃描；權限不足的目錄明確標示，掃描結果區分完整與不完整。
- 透過 bounded channel 批次回報進度，UI 每秒更新 5–10 次，不逐檔觸發 render。
- 支援 cooperative cancellation。
- 進度不顯示百分比（事前不知道總數），顯示已掃描數量、已發現容量、目前目錄、經過時間。

走訪策略先用 `std::fs::read_dir` 建立正確性基準，再 benchmark `walkdir`、`jwalk`、`getattrlistbulk`。不預設平行一定比較快。

## 容量的三種定義

| 名稱 | 意義 |
|---|---|
| Logical size | 檔案內容長度 |
| Allocated size | 檔案系統回報的配置空間 |
| Reclaimable size | 刪除後實際可能釋放的空間 |

三者不能互相代替。影響 reclaimable 的因素：

- **Hard link**：用 device ID + inode 去重，避免重複計算；還有其他 link 時，刪掉一個路徑不釋放空間。
- **APFS clone**：不同 inode 仍可能共享區塊，不承諾精確計算。
- **Snapshot**：刪除的檔案可能仍被 snapshot 保留，刪除成功不等於空間增加。

因此 reclaimable 允許是未知（`Option<u64>`）。磁碟已用量與掃描總和的差額標為 Unaccounted Space，不歸類為垃圾。

## Platform

```rust
pub trait Platform {
    fn disk_usage(&self, path: &Path) -> Result<DiskUsage, PlatformError>;
    fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError>;
    fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError>;
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), PlatformError>;
}
```

只實作 macOS。Full Disk Access 由使用者在系統設定授權，沒有授權時以不完整掃描回報。

## 技術選型

| 用途 | 選擇 |
|---|---|
| UI | GPUI `=0.2.2` + `runtime_shaders`，不用 gpui-component |
| 目錄走訪 | `std::fs` 起步，benchmark 後決定 |
| 平行處理 | Rayon（尚未使用，目前單執行緒） |
| 事件 | Bounded channel |
| 原生整合 | libc、`trash` crate（NSFileManager） |
| 規則 | TOML + Serde |
| 持久化 | SQLite（rusqlite）；scan cache 是自己寫的二進位格式 |
| 內容雜湊 | BLAKE3（只用於重複檔案偵測） |
| 錯誤處理 | thiserror |
| Logging | tracing（預設不記錄完整路徑；尚未加入） |
| CLI | clap |
| 測試與 benchmark | cargo test、tempfile；Criterion 尚未加入 |

## 效能目標

工程上的初始目標，有 benchmark baseline 後再調整。

| 指標 | 目標 |
|---|---|
| 掃描速度 | 與相同範圍的 `du` 相當 |
| 記憶體 | 100 萬筆節點低於 300 MiB |
| UI | 60 FPS |
| 取消延遲 | 低於 500 ms |
| 一般掃描讀取檔案內容 | 0 次 |

實測（2026-12-05，release build，單執行緒）：

| 項目 | 結果 |
|---|---|
| 掃描 `~/Library/Caches`（220 萬筆、44.6 GiB） | 87 秒；allocated 總和與 `du -sk` 完全相同 |
| `junk ~/Library` 的記憶體 | peak RSS 約 486 MB，超過「100 萬筆低於 300 MiB」的目標 |

已經找到但還沒做的便宜改善：

- 子節點改成一段連續的 id 範圍，取代 `Vec<Vec<NodeId>>`。
- 檔名集中放在一個共用的 byte arena，不要每個節點一個 `OsString`。

## Desktop 的大量資料處理

- 檔案清單虛擬化，樹狀結構延遲展開。
- 旭日圖設最小弧度門檻，太小的區塊合併顯示；幾何結果快取。
- 旭日圖的 layout 計算（極座標、角度、hit testing）與 GPUI rendering 分開，可以單獨測試。

實作現況：

- 旭日圖 layout（`sunburst`）、目錄瀏覽與選取（`explore`）、類別統計（`categories`）、掃描、scan cache 的存取與清除的 session 邏輯（`session`）是不含 gpui 型別的純 Rust module，有單元測試。Rendering 只在 `main` 與各 `*_view` module。
- 真正的清除（`dry_run = false` 的 `cleaner::execute`）在 Desktop 只有一個呼叫點（`Session::confirm`），只能從 Review 畫面的確認按鈕走到。
- 已知限制：清除目前在 main thread 執行，執行期間視窗會凍結。掃描是在背景執行。
- 元件自己刻，不用 gpui-component。gpui 鎖定 `=0.2.2`，開 `runtime_shaders`（啟動時才編譯 Metal shader，build 不需要完整 Xcode）。

### Desktop 的類別容量條

`categories::breakdown(tree, home)` 回傳每個類別在掃描範圍內的 allocated bytes，以及組成它的最大資料夾（最多 10 個，由大到小）。只看路徑分類，先符合的先算：

| 類別 | 路徑 |
|---|---|
| Applications | `/Applications`、`~/Applications` |
| Trash | `~/.Trash` |
| Developer | `~/Library/Developer`，以及 home 正下方除了 `.Trash` 以外的每個 dot 目錄（`.npm`、`.cargo`、`.cache`、`.local`…） |
| System Data | `~/Library` 的其餘部分；`/Library`、`/private`、`/System` |
| Documents | home 底下的其他所有東西（`~/code`、`~/Documents`、`~/Pictures` 都在這裡，與 macOS 的算法相同） |
| Other | 掃描範圍內、在 home 之外又不符合上面任何一條的東西 |

- 與 macOS 的差異：macOS 把 home 底下的 dot 目錄算在 Documents，這裡算在 Developer，所以數字不會與 macOS 設定完全一致。home 正下方的 dot 檔案（不是目錄，例如 `.zshrc`）仍算 Documents。
- 從掃描根目錄往下走，一個節點的整棵子樹類別確定後就不再往下，不會走訪每個節點。掃描根目錄可以是 home、home 裡的資料夾或 `/`。
- 橫跨多個類別的目錄（`/`、`/Users`、home、`~/Library`）自己佔的 block 算在該目錄本身的類別（依序是 Other、Other、Documents、System Data），所以各類別加總等於掃描根目錄的 allocated size。
- 「組成資料夾」是整棵子樹都屬於該類別的最上層目錄：Documents 是 home 的直接子目錄；Developer 是 `~/Library/Developer` 與各個 dot 目錄；System Data 是 `~/Library` 的直接子目錄（`Developer` 除外）與系統根目錄。掃描根目錄本身就整個屬於某一類時，它自己是唯一的一筆。只列目錄，不列散檔。
- 容量條的分母是「掃描總和 + Not covered + 可用空間」，磁碟數字用 header 已經取得的那一份 `disk_usage`，不另外再取。
- 這個功能只有檢視與導覽，沒有任何刪除或清除動作。
