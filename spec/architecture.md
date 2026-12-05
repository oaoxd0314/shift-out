# Architecture

![架構圖](assets/architecture.png)

## 分層

| 層 | 內容 | 規則 |
|---|---|---|
| Presentation | 兩個 client：GPUI Desktop 的各個 view 與畫面狀態、CLI 的參數解析與輸出 | 不直接碰檔案系統，不自己做業務判斷，只透過下面兩層 |
| Application | `shift_out_core::app`：哪些項目可以清、篩選與選取、使用者規則檔的載入與修改、掃描與存檔的協調、一次清除的執行與統計、類別容量的分類、資料檔的位置 | 在 core 裡，兩個 client 共用同一份；不含 UI 型別，不依賴 gpui 與 clap；platform 一律用參數傳入 |
| Core Engine | Scanner、檔案樹（Shared Index）、Junk Detector、Cleanup Engine | 不依賴 GPUI；刪除、磁碟用量這類 OS 操作只透過 `Platform` trait |
| Platform | `Platform` trait 與 macOS 實作 | |
| Persistence | SQLite（清除紀錄）、TOML（內建規則與使用者規則檔）、scan cache（掃描結果的二進位檔） | |

所有東西跑在同一個 process，層與層之間用 Rust 型別與函式呼叫溝通，沒有 IPC。

Core 內的資料流：

    Scanner → FileTree ─→ Disk Analyzer（類別容量在 `app::categories`，瀏覽在 client 內）
                       └→ Junk Detector → Cleanup Engine

掃描一次產生一棵檔案樹，容量分析與垃圾辨識都讀同一份。

## Crate 劃分

    shift-out/
    ├── Cargo.toml
    ├── crates/
    │   ├── core/       package `shift-out-core`：module `app`、`scanner`、`detector`、`cleaner`、`platform`、`storage`、`model`
    │   ├── cli/        package `shift-out-cli`，binary 名稱 `shift-out`
    │   └── desktop/    package `shift-out-desktop`
    ├── rules/          內建規則（TOML），編譯時嵌進 core
    ├── packaging/      Homebrew formula 與 cask 的樣板
    └── spec/

Package 不直接叫 `core`，因為會與 Rust 內建的 `core` 衝突。`cli` 與 `desktop` 都只依賴 `shift-out-core`，彼此不依賴。

## Application 層（`shift_out_core::app`）

業務邏輯只在 core。CLI 與 Desktop 是同一個業務模型的兩種呈現，透過同一組介面使用它，所以每一項能力兩邊都有，行為也相同。Client 只負責呈現：參數解析、輸出格式、畫面狀態、確認的互動。下面這些判斷 client 不自己實作，一律呼叫 `app`：

| Module | 負責的判斷 | 主要介面 |
|---|---|---|
| `app::selection` | 哪些候選項目可以清、篩選條件怎麼選出項目、手動挑選的項目怎麼選、不能選的原因文字、大小與風險字串的解析 | `Filter`、`RiskFilter`、`cleanability`、`is_not_regenerable`、`exclusion_reason`、`managed_command`、`matches`、`select`、`select_among`、`Selection`、`validate_rule_ids`、`parse_size`、`parse_risks`、`parse_risk_level` |
| `app::rules` | 有效規則集（內建規則加使用者規則檔）的載入、fail closed、修改、ignore 路徑的寫法 | `Rules`（`load`、`blocked`、`warnings`、`user_is_empty`、`detect`、`apply`）、`RuleEdit`、`ignore_form` |
| `app::scan` | 掃描、掃描結果的存檔與取用、清除時刪除存檔、清除後的掃描結果（含 hard link 的容量歸屬）與它的存檔、存檔目錄的整理 | `scan`、`ScanSource`、`load_saved_scan`、`forget_saved_scan`、`forget_saved_scan_after`、`scan_after_cleanup`、`save_scan_after_cleanup`、`prune_saved_scans` |
| `app::cleanup` | 一次清除從頭到尾：刪除存檔、執行、寫入清除紀錄、統計各種結果與釋放的容量 | `run_cleanup`、`CleanupRun`（`freed_bytes`）、`summarize`、`Summary`、`Tally` |
| `app::categories` | 類別容量的分類與統計、只算一部分類別時的檔案樹、一個類別裡的資料夾、類別名稱的解析 | `breakdown`、`Usage`、`FilteredView`、`CategorySet`、`Category::parse`、`MAX_FOLDERS` |
| `app::paths` | 清除紀錄、使用者規則檔、scan cache 的預設位置 | `DataPaths::for_home` |

- 選取規則見 [cleanup.md](cleanup.md) 的「選取規則」。`cleanability` 回答一個候選項目能不能被選（不能時回傳原因：Protected、處理方式不是 `Remove`、`not_regenerable` 而沒有明確同意）；`matches` 只看風險、大小、規則 id，用於列出；`select` 是兩者的交集，回傳 `Selection`：被選到的項目（`selected`）、符合篩選但不能清的項目與原因（`excluded`）、有沒有選到 High（`includes_high`），以及被選到的項目裡靠明確同意才選得到的那些（`not_regenerable`，`selected` 的子集）。
- `select_among(candidates, picked, include_not_regenerable)` 用在使用者逐項挑選的情況（Desktop 的勾選框）：`picked` 是索引，每一個都重新套用 `cleanability`，所以被勾選本身不足以進入清除；回傳同一個 `Selection`。`is_not_regenerable` 回答單一項目是不是只有明確同意才能選。
- `exclusion_reason(candidate, include_not_regenerable)` 回傳不能選的原因，一句英文，兩個 client 原樣顯示（CLI 的 `junk` 清單、Desktop 的詳細面板）；能選時是 `None`。`Exclusion::NotRemovable` 底下的處理方式各有自己的句子：managed 項目寫出該用的指令（`managed_command`），inspect only 一句。Client 只在句子後面補上自己的操作方式（CLI 的旗標名稱、Desktop 的開關位置）。
- `parse_risk_level` 讀單一風險等級，接受 `low`、`medium`、`high`、`protected`（`rules set-risk` 用）；`parse_risks` 讀篩選用的清單，不接受 `protected`。
- `Rules::user_is_empty` 回答使用者規則檔是不是什麼都沒改（沒有 override、沒有 ignore、沒有自訂規則）。
- `Rules::load` 是 client 取得規則集的唯一途徑：檔案不存在等於空檔；讀不了、解析失敗或套用失敗（例如 override 內建的 Protected 規則）時進入 blocked 狀態，沒有規則集，`detect` 回傳空清單。警告另外回報，不擋。`Rules::apply` 的順序是修改、確認修改後的檔案載入得回來、存檔；任何一步失敗都不寫檔，blocked 狀態下一律拒絕，所以壞掉的檔案不會被蓋掉。
- `ignore_form` 是 ignore 路徑唯一的正規化：相對路徑以目前目錄展開，去掉 `.` 與結尾的斜線，含 `..` 的路徑拒絕，home 底下的路徑寫成 `~/...`，其他寫成絕對路徑，home 本身維持絕對路徑。
- `app::scan::scan` 以 `ScanSource` 決定來源：`Fresh` 一定走訪磁碟，`PreferSaved` 有存檔就直接回傳存檔、沒有才走訪。走訪完成的掃描會存檔；被取消的掃描回傳 `None`，不存檔。清除時刪除該根目錄的存檔：`app::run_cleanup` 在真正執行的一開始呼叫 `forget_saved_scan`，然後才開始移除項目，所以清除中途被中斷也不會留下過期的存檔。CLI 與 Desktop 都走 `run_cleanup`，不自己呼叫 `forget_saved_scan` 或 `forget_saved_scan_after`。
- `app::save_scan_after_cleanup(paths, scan, report)` 是清除後取得掃描結果的入口（完整定義見 [cleanup.md](cleanup.md) 的「清除後的掃描結果」）：在記憶體中把被刪除與被移到垃圾桶的項目連同子樹從檔案樹拿掉、從每一層祖先扣掉容量，不走訪磁碟，然後存成該根目錄的存檔。回傳 `None` 表示需要重新掃描（dry run、有項目失敗、項目不在樹裡），這時不存檔。CLI 在 `clean --execute` 的 `run_cleanup` 之後呼叫它；Desktop 在移除結束後於背景呼叫它，回傳 `None` 時才用 `app::scan` 加 `ScanSource::Fresh` 重新掃描。兩個 client 都不自己修改檔案樹。
- `prune_saved_scans(paths)` 整理存檔目錄：刪掉掃描根目錄已經不存在的存檔、格式版本不同的存檔，以及存檔中斷留下的暫存檔，回傳刪掉的檔案數；失敗視為 0，不回報。只碰 `DataPaths::scan_cache_dir`。不能在同一個 process 正在存檔時呼叫：CLI 在會掃描的指令（`scan`、`junk`、`clean`）開始時呼叫一次；Desktop 每次啟動呼叫一次，在背景執行，而且每個讀取或寫入存檔的背景工作都先等它完成。
- `app::run_cleanup(plan, platform, paths, root, home, mode, on_progress)` 是執行一次清除的入口（完整定義見 [cleanup.md](cleanup.md) 的「執行一次清除」）：真正執行時先刪除存檔，呼叫 `cleaner::execute`，寫入清除紀錄，回傳 `CleanupRun`（報告、`Summary`、觀測到的可用空間變化、紀錄與存檔的錯誤訊息）。`mode` 是 `RunMode::DryRun(Disposal)` 或 `RunMode::Real(Disposal)`；預設的 disposal 是 `Disposal::default()`，也就是 `Delete`。`summarize(report)` 把報告依結果計數：永久刪除的與移到垃圾桶的分開，前者才是釋放的空間（`CleanupRun::freed_bytes`）。CLI 與 Desktop 的 dry run 與真正執行都走這個函式。
- `detector::detect`、`cleaner::plan`、`cleaner::execute`、`storage::History` 不屬於 `app`；`app` 決定的是傳進去的東西（規則集、被選到的候選項目、檔案樹的來源）。Cleanup Engine 的重新驗證與 denylist 不受 `app` 的任何選項影響，也不受 disposal 影響。
- `app` 的測試在 core 裡，用 tempdir 與假的 `Platform`，不碰真的 Application Support 與垃圾桶。

## 資料模型

檔案樹用 arena：所有節點放在一個 `Vec`，以 `NodeId` 互相參照，不用巢狀物件或共享指標。`FileTree` 的儲存是私有的，`model.rs` 以外的程式只透過下面的方法讀寫。

```rust
pub type NodeId = u32;

pub struct FileTree {
    // 私有：nodes、names、devices（見「節點的儲存」）
    pub root_id: NodeId,                      // 一定是 0
    pub root_path: PathBuf,                   // root 的絕對路徑
    pub hard_links: HardLinks,                // link 數大於 1 的檔案與它們在樹裡的名稱
}

impl FileTree {
    pub fn node_count(&self) -> usize;                    // 不會是 0
    pub fn node(&self, id: NodeId) -> NodeRef<'_>;        // 沒有這個節點就 panic
    pub fn get(&self, id: NodeId) -> Option<NodeRef<'_>>;
    pub fn nodes(&self) -> impl DoubleEndedIterator<Item = NodeRef<'_>> + ExactSizeIterator;
    pub fn children(&self, id: NodeId) -> std::ops::Range<NodeId>;
    pub fn path_of(&self, id: NodeId) -> PathBuf;
    pub fn find(&self, path: &Path) -> Option<NodeId>;
    pub fn set_sizes(&mut self, id: NodeId, logical_size: u64, allocated_size: u64);
    pub fn set_scan_status(&mut self, id: NodeId, status: ScanStatus);
    pub fn check_hard_links(&self) -> Result<(), &'static str>;
    pub fn heap_bytes(&self) -> usize;                    // 各個 buffer 的 capacity 加總
}

// 一個節點的 view（Copy）：樹的參照加上 id，每個方法讀樹的儲存。
impl<'a> NodeRef<'a> {
    pub fn id(self) -> NodeId;
    pub fn parent_id(self) -> Option<NodeId>;             // 只有 root 是 None
    pub fn name(self) -> &'a OsStr;
    pub fn kind(self) -> FileKind;                        // File / Directory / Symlink / Other
    pub fn logical_size(self) -> u64;
    pub fn allocated_size(self) -> u64;
    pub fn modified_at(self) -> Option<SystemTime>;
    pub fn identity(self) -> Option<FileIdentity>;        // device_id + inode
    pub fn scan_status(self) -> ScanStatus;               // Ok / PermissionDenied / Error
    pub fn meta(self) -> NodeMeta;                        // 名稱與位置以外的全部欄位
}

pub struct NodeMeta {
    pub kind: FileKind,
    pub logical_size: u64,
    pub allocated_size: u64,
    pub modified_at: Option<SystemTime>,
    pub identity: Option<FileIdentity>,
    pub scan_status: ScanStatus,
}
```

- 目錄節點的 `logical_size` 與 `allocated_size` 是整棵子樹的加總。
- 檔名是檔案系統給的原始 bytes，以 `&OsStr` 取出，不強制 UTF-8。
- 節點不存完整路徑，需要時沿 `parent_id` 重建（`path_of`）；反向用 `find(path)` 逐層比對名稱。
- `children(id)` 回傳 id 的範圍：同一個節點的子節點 id 連續，所以一個範圍就是全部的子節點，順序是它們被加入的順序。`.len()`、`.is_empty()`、`.start`（有子節點時的第一個）與逐一走訪都直接可用。
- 每一棵 `FileTree` 都成立的性質（由 `FileTreeBuilder` 保證，沒有別的方法能做出一棵樹）：有 root，root 是 node 0，也是唯一沒有 parent 的節點；parent 的 id 比每個 child 小；同一個節點的子節點 id 連續。
- Scanner 產生的樹另外有兩個性質，`FileTree` 本身不檢查：同一個目錄的子節點依名稱排序（逐 byte 比較）；id 一層一層遞增，順序只由檔案樹的內容決定（見「Scanner」）。

### 建立檔案樹

```rust
impl FileTreeBuilder {
    pub fn new(root_path: PathBuf) -> FileTreeBuilder;
    pub fn with_capacity(root_path: PathBuf, nodes: usize, name_bytes: usize) -> FileTreeBuilder;
    pub fn try_push(&mut self, parent: Option<NodeId>, name: &OsStr, meta: NodeMeta)
        -> Result<NodeId, &'static str>;
    pub fn push(&mut self, parent: Option<NodeId>, name: &OsStr, meta: NodeMeta) -> NodeId;
    pub fn len(&self) -> usize;                           // 也是下一個節點會得到的 id
    pub fn is_empty(&self) -> bool;
    pub fn tree(&self) -> &FileTree;                      // 讀取目前建好的部分
    pub fn tree_mut(&mut self) -> &mut FileTree;          // 給 set_sizes、set_scan_status、hard_links
    pub fn finish(self) -> FileTree;
}
```

- 依 id 順序一個一個 `push`，最後 `finish`。Scanner 的 builder、`scan_after_cleanup` 的重建、scan cache 的載入與測試裡手寫的樹都用它；`model.rs` 以外沒有別的建構方式。
- `try_push` 拒絕會破壞上述性質的節點，被拒絕時不留下任何東西：第一個節點必須沒有 parent，其餘的必須指定一個已經存在的 parent；一個節點的子節點必須一個緊接一個加入，中間不能插入別的節點（parent 還沒有子節點，或上一個加入的節點就是它的最後一個子節點）。樹滿了也拒絕：`u32::MAX` 個節點，或名稱共 2^40 bytes。`push` 是同一件事，被拒絕時 panic，給照順序建樹的呼叫端用（scanner、測試）；讀檔案的 scan cache 用 `try_push`。
- 只要求連續，不要求排序，也不要求一層一層：手寫的樹可以用任何讓每個節點的子節點相鄰的順序，名稱順序不限。排序與逐層是 scanner 自己的性質，由 scanner 的測試檢查（`assert_canonical_order`）。
- `finish` 把各個 buffer 縮到剛好的大小（這台機器上大的 buffer 是原地縮小，不搬動資料）；沒有任何節點時 panic。
- 節點加入之後能改的只有兩種 size 與 `scan_status`（scanner 往上加總容量、把讀不到的目錄標上狀態；`scan_after_cleanup` 從祖先扣掉容量），都不影響樹的形狀。
- 測試另外有 `TreeDraft`（`#[cfg(test)]`）：給一條一條路徑描述樹的測試用，節點以任意順序收集，`build` 時一層一層交給 `FileTreeBuilder`。

### 節點的儲存

每個節點在 `Vec<StoredNode>` 裡佔 56 bytes（測試 `model_stored_node_is_56_bytes` 固定這個數字）：

| 欄位 | 大小 | 內容 |
|---|---|---|
| `logical_size` | 8 | |
| `allocated_size` | 8 | |
| `inode` | 8 | identity 的 inode |
| `mtime_secs` | 8 | mtime 的秒數（`i64`，1970 年以前是負數） |
| `mtime_nanos` | 4 | mtime 的奈秒；`u32::MAX` 表示沒有 mtime |
| `parent` | 4 | parent 的 id；`u32::MAX` 表示 root |
| `first_child` | 4 | 第一個子節點的 id |
| `child_count` | 4 | 子節點數 |
| `name_start_low` | 4 | 名稱在名稱 buffer 裡的起點，低 32 bits |
| `name_start_high` | 1 | 起點的高 8 bits（名稱共可用 2^40 bytes） |
| `flags` | 1 | bit 0–1 是 kind，bit 2–3 是 scan status，bit 4 是有沒有 identity |
| padding | 2 | |

不放在節點裡的資料：

- **id**：就是節點在 `Vec` 裡的位置，由 `NodeRef::id` 給出。
- **名稱**：所有節點的名稱依 id 順序接在同一個 `Vec<u8>` 裡。一個節點的名稱從它的起點到下一個節點的起點（最後一個節點到 buffer 結尾），所以不存長度，也沒有長度上限。每個節點不另外配置記憶體。
- **子節點**：`first_child` 與 `child_count` 表示的範圍，不另外存清單。
- **device ID**：存在樹上的一張表 `Vec<(NodeId, u64)>`，每一段連續位於同一個 device 的節點一筆（起始節點、device ID）；查一個節點時取起點不超過它的最後一筆。整棵樹都在同一個 device 上時只有一筆，查詢不需要搜尋；掃描範圍裡每個掛載點（它的節點是另一個 device）多兩筆，跨 volume 的掃描（`cross_volumes`）另外大約是其他 volume 上每個目錄兩筆，這時查詢是一次 binary search。每個節點的 identity 都完整還原。
- **mtime**：秒與奈秒就是 Unix 上 `SystemTime` 本身的表示法，所以 1970 年以前、帶小數秒的時間都原樣保存；「沒有 mtime」用奈秒欄位的特殊值表示。

`FileTree::heap_bytes` 回傳樹佔用的 heap 記憶體（節點、名稱、device 表、root 路徑、hard link 表各個 buffer 的 capacity），是節點數乘以 56 加上名稱的總長度，再加上固定的幾十 bytes 與 hard link 表。

### 每個項目的記憶體

量測（2026-12-05，release build，Apple M3 Pro 11 核心，scanner 的效能測試產生的樹，預設 11 個 reader thread）。「逐節點配置」是每個節點各自持有一個 `OsString` 名稱與一個子節點 `Vec` 的版面（commit 113e282，`FileNode` 96 bytes）；「緊湊」是上面的版面。樹的 bytes 是各個 buffer 的 capacity 加總，每次執行都相同；逐節點配置那一欄括號內是把每一塊小配置進位到 allocator 的 16 bytes 之後的數字。Peak RSS 是整個測試 process 的最高值（flat 與 deep 各 7 次掃描、large 3 次），含測試本身與 reader 的記憶體，flat 與 deep 各單獨執行兩次，large 一次。

| 形狀 | 項目數 | 樹的 bytes：逐節點配置 | 樹的 bytes：緊湊 | 每個項目：逐節點配置 | 每個項目：緊湊 | Peak RSS：逐節點配置 | Peak RSS：緊湊 |
|---|---|---|---|---|---|---|---|
| flat | 200,201 | 34,078,914（35,480,720） | 13,012,741 | 170.2（177.2） | 65.0 | 168.5、166.7 MiB | 40.2、40.1 MiB |
| deep | 204,601 | 34,280,786（35,712,912） | 13,299,221 | 167.5（174.5） | 65.0 | 168.8、167.1 MiB | 42.2、42.0 MiB |
| large | 501,271 | 69,832,020（73,340,720） | 32,582,887 | 139.3（146.3） | 65.0 | 191.9 MiB | 115.2 MiB |

- 這三個形狀的名稱平均 9 bytes，所以每個項目是 56 + 9 = 65 bytes。效能測試要求每個形狀不超過 68 bytes（`MAX_TREE_BYTES_PER_ENTRY`）；`scanner_every_accessor_matches_lstat_and_the_directory_listings` 與 `model_heap_bytes_is_what_the_nodes_need` 在一般的測試裡檢查 `heap_bytes` 剛好是節點數乘以 56 加上名稱與固定項目。
- 逐節點配置的 flat 與 deep 每個項目比 large 多，是因為節點的 `Vec` 以倍數成長，20 萬個節點佔用的是 262,144 個節點的 capacity；緊湊版面在 `finish` 縮到剛好。
- 掃描時間沒有因此改變。同樣的執行，中位數（逐節點配置 → 緊湊）：flat 195.6、194.8 ms → 194.3、195.0 ms；deep 843.2、844.0 ms → 852.7、813.5 ms；large 6,089 ms → 6,156 ms（各一次，3 次掃描的最小值 4,488 → 4,530 ms、最大值 6,306 → 6,158 ms）。
- 真實資料夾沒有重新量測。逐節點配置的版面在 `junk ~/Library`（220 萬個項目）量到的 peak RSS 約 484–486 MB，每個項目約 220 bytes，依比例 775 萬個項目的 home 目錄約 1.7 GB。緊湊版面的樹是每個項目 56 bytes 加上名稱：名稱平均 25 bytes 時，775 萬個項目約 630 MB（平均 9 bytes 約 500 MB，平均 40 bytes 約 745 MB）。這是由版面算出來的估計，名稱的平均長度是假設；process 的 peak RSS 還要加上 reader 超前的資料、hard link 表與 client 自己的記憶體。

- `HardLinks` 是一張另外存放的表，不在節點上加欄位：每個 link 數大於 1 的檔案一筆，內容是檔案系統回報的 link 數，以及這個檔案在樹裡的所有名稱（node id，由小到大）。第一個名稱承載這個檔案的容量，其餘名稱的節點是 0 bytes；檔案的 identity 與大小就是第一個名稱那個節點的值，表裡不重複存。記憶體是每個檔案 12 bytes 加上每個名稱 4 bytes（兩個名稱都在樹裡的檔案是 20 bytes）。存取只透過 `HardLinks::iter`、`len`、`is_empty`、`push`、`shrink_to_fit`、`heap_bytes`；`FileTree::check_hard_links` 檢查表與節點一致。

`JunkCandidate` 與 `CleanupPlan` 分別定義在 [junk-detection.md](junk-detection.md) 與 [cleanup.md](cleanup.md)。

## Scanner

```rust
pub fn scan(
    root: &Path,
    opts: &ScanOptions,                       // cross_volumes: bool，預設 false；threads: usize，預設 0
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
) -> ScanResult;                              // tree、errors、complete
```

- 只讀 metadata：名稱、類型、logical size、allocated size、mtime、device ID、inode。不讀檔案內容。
- 多個 reader thread 讀目錄，一個 builder 建樹。Reader 各自從同一個佇列取目錄，讀完一個目錄（一次 `std::fs::read_dir`，每個項目一次 `symlink_metadata`）就把整個目錄的項目與 metadata 當成一批資料送回；builder 在呼叫 `scan` 的那個 thread 上，是唯一接觸檔案樹的 thread。用 `std::thread::scope` 與標準函式庫的 channel，沒有額外的 crate。「讀一個目錄」是單獨的函式 `read_directory(path, cancel) -> DirListing`，回傳的是純資料（名稱與 metadata、目錄層級的錯誤、個別項目的錯誤、是否被取消），整個 scanner 只有這裡向檔案系統詢問目錄內容。另一種讀法 `getattrlistbulk` 量測後沒有採用（見「用 `getattrlistbulk` 讀目錄：量測結果與決定」）。
- `ScanOptions.threads` 是 reader thread 的數量，0 表示預設值 `scanner::default_threads()`：可用的核心數，最多 16。兩個 client 都用預設值。不論幾個 thread，得到的樹都相同。
- 不跟隨 symlink。掃描根目錄本身如果是 symlink 會被解析（它是呼叫端明確指定的路徑）；底下遇到的 symlink 只記錄成一個節點。
- 預設不跨越 volume：device ID 與根目錄不同的目錄只記錄成一個節點，不往下走。`ScanOptions.cross_volumes` 設為 true 才會進去；兩個 client 都用預設值。
- 目錄的 logical size 是子孫檔案內容長度的加總，目錄自己的 `st_size` 不計；allocated size（`st_blocks × 512`）包含目錄自己的 block，所以總和與 `du` 一致。
- 走訪順序固定，與檔案系統列出目錄內容的順序、thread 完成的先後都無關：每個目錄的項目先依名稱排序（逐 byte 比較，由 reader 做）才成為節點；目錄一層一層建，同一層的目錄依 id 順序，全部建完才建下一層；builder 嚴格照這個順序取用各目錄的結果，先讀完的目錄要等排在它前面的目錄建完。所以 id 先依深度、再依路徑（逐個 component 比較）遞增，同一棵檔案樹每次掃描得到的節點 id、子節點順序與容量都相同，同一個目錄的子節點 id 連續。代價有三個：每個目錄一次排序；隊首的目錄讀得慢時，其他 reader 最多只能超前到下面的上限就要等它；逐層走訪的待讀佇列是樹最寬的一層，而不是深度。
- Reader 超前 builder 的量有上限（backpressure），不隨樹的大小成長：交給 reader 而還沒建進樹裡的目錄最多 256 個；已讀完還在等的項目，或排在 builder 下一個要用的目錄後面、已交出去的目錄預期的項目數，達到 131,072 個時不發出下一個目錄。預期的項目數來自目錄的 link 數（APFS 與 HFS+ 上是項目數加 2），所以在 APFS 上等待中的資料最多是 131,071 個項目加上兩個目錄的內容（builder 正在等的那個，以及跨過上限的那個）；link 數不反映項目數的檔案系統上，是 131,071 個項目加上當時已交出去的目錄（最多 256 個）的內容。Builder 正在等的那個目錄不算超前，所以一個很大的目錄不會讓其他 reader 閒著。每個 reader 同一時間只開啟一個目錄，所以同時開啟的目錄數不超過 thread 數。
- 每個項目的成本：名稱由 reader 配置一次，builder 把它的 bytes 接到樹的名稱 buffer 後面，節點本身不配置記憶體；完整路徑只在需要的地方組出來（reader 每個目錄用一個路徑 buffer，查每個項目時把名稱接上去再拿掉；builder 的待讀佇列只存 node id，只在把目錄交給 reader、記錄錯誤、回報進度時組路徑）；進度間隔的時鐘每 256 個項目讀一次。
- Hard link：link 數大於 1 的檔案（目錄除外）以 device ID + inode 辨認，整棵樹只算一次，算在 id 最小的那個名稱：最淺的名稱；深度相同時取路徑排序在前的。其餘名稱的容量是 0。這條規則只看檔案樹的內容，所以容量算在哪個名稱不會因為掃描而改變，總和仍與 `du` 一致。每個這樣的檔案記在 `FileTree::hard_links`：檔案系統回報的 link 數，以及掃描看到的名稱。link 數比看到的名稱多，表示還有名稱在掃描範圍之外。
- 單一項目或目錄讀取失敗不中止掃描：錯誤記在 `errors`（路徑、是權限不足還是其他錯誤、訊息），讀不到的目錄的 `scan_status` 標成 `PermissionDenied` 或 `Error`，`complete` 變成 false。掃描途中消失的項目直接略過。
- 進度透過 `on_progress` callback 回報，最多每 100 ms 一次，結束時再回報一次。內容是已掃描的項目數、已發現的容量與目前的目錄。事前不知道總數，所以沒有百分比。Callback 只在呼叫 `scan` 的 thread 上被呼叫；builder 在等一個讀得慢的目錄時也照同樣的間隔回報。
- Cooperative cancellation：builder 每開始處理一個目錄前檢查一次 `cancel`，建一個目錄時每 256 個項目再檢查一次，等待 reader 時每 20 ms 檢查一次；reader 開始讀一個目錄前檢查一次，讀的途中每 256 個項目再檢查一次。所以項目很多的目錄也會很快停下。被取消的掃描回傳到目前為止的樹（已建的節點都掛在樹上，容量照常往上加總），`complete` 是 false。`scan` 回傳時所有 reader thread 都已結束（`std::thread::scope` 會等它們）。
- 程式不檢查也不要求 Full Disk Access；沒有授權而讀不到的目錄就是上面的不完整掃描。

實測（2026-12-05，release build，一台機器）：掃描 `~/Library/Caches`（220 萬筆、44.6 GiB）87 秒，allocated 總和與 `du -sk` 完全相同；`junk ~/Library` 的 peak RSS 約 486 MB。這個 peak RSS 是每個節點各自配置名稱與子節點清單的版面量的；節點版面與產生的樹上的量測見「每個項目的記憶體」。

### Scanner 的效能測試

固定的效能測試在 `crates/core/src/scanner/bench.rs`，是一組 `#[ignore]` 的測試，名稱都以 `scanner_bench` 開頭。每一個都在系統暫存目錄下的 tempdir 產生檔案樹，測試結束（包含失敗）時刪除；不掃描任何真實的使用者資料夾。一個指令跑完全部：

```sh
cargo test -p shift-out-core --release -- --ignored --nocapture --test-threads=1 scanner_bench
```

| 形狀 | 測試 | 內容 | 項目數 | 每次執行的掃描次數 |
|---|---|---|---|---|
| flat | `scanner_bench_flat_200k` | 200 個目錄，各 1,000 個空檔 | 200,201 | 7 |
| deep | `scanner_bench_deep_200k` | 40 棵 10 層的二元目錄樹，每個目錄 4 個小檔（其中 2 個有 100 bytes 內容），檔案最深在 root 底下第 11 層 | 204,601 | 7 |
| large | `scanner_bench_large_500k` | 與 deep 相同的形狀，98 棵 | 501,271 | 3 |

每個形狀印出最小、中位數、最大的掃描時間，以中位數換算的每秒項目數，樹本身佔用的 bytes（`FileTree::heap_bytes`，每次執行都相同）與每個項目的 bytes，以及 process 到目前為止的 peak RSS（`getrusage`）。每個項目超過 68 bytes 時測試失敗。Peak RSS 是整個測試 process 的最高值，要取得單一形狀的數字就單獨跑那一個測試（例如把指令最後的 `scanner_bench` 換成 `scanner_bench_deep`）。large 的項目數約是這台機器 vnode cache 上限的兩倍；產生檔案樹約需 30 秒、佔用約 1 GB，用預設的 thread 數整個測試約 2 分鐘，大部分是建立與刪除檔案。下面各表的 large 是用 196 棵（1,002,541 個項目、每次執行 5 次掃描）量的，那個大小每次執行要 10 分鐘左右，所以測試本身用一半的大小。

Baseline（2026-12-05，release build，Apple M3 Pro 11 核心、macOS，機器上同時有其他 process 在執行）。這是單執行緒、每個項目一次 `symlink_metadata` 的走訪。每個形狀單獨執行數次，表中的範圍是各次執行的中位數，括號內是所有掃描的最小與最大值：

| 形狀 | 項目數 | 執行次數 × 掃描次數 | 中位數 | 最小–最大 | 每秒項目數 | Peak RSS |
|---|---|---|---|---|---|---|
| flat | 200,201 | 4 × 7 | 487–518 ms | 479–547 ms | 約 386,000–411,000 | 103–144 MiB |
| deep | 204,601 | 3 × 7 | 2,427–2,497 ms | 2,375–2,744 ms | 約 82,000–84,000 | 54–69 MiB |
| large | 1,002,541 | 2 × 5 | 49.6–52.8 s | 49.2–55.2 s | 約 19,000–20,000 | 148 MiB |

`SCANNER_BENCH_THREADS` 指定要量測的 reader thread 數（逗號分隔，0 代表預設值），例如 `SCANNER_BENCH_THREADS=1,2,4,8,11`；沒有設定時只量預設值。同一棵產生出來的樹依序用每個數量掃描。

三個形狀的每秒項目數相差 20 倍。flat 的 20 萬個項目都在 kernel 的 vnode cache 裡（這台機器的 `kern.maxvnodes` 是 263,168）；deep 的路徑較長、目錄較多；large 的項目數超過 vnode cache 的上限，每個項目的 metadata 都要重新從檔案系統讀出來，速度與上面真實資料夾的實測（每秒約 25,000 個項目）相近。

多個 reader thread 與每個項目的成本（同一台機器、同一天、release build）。每格是一次執行的中位數：flat 與 deep 每次執行 7 次掃描，large（1,002,541 個項目）5 次；每格只執行一次，沒有重複，機器上同時有其他 process。1 個 thread 是一個 reader 加上 builder。「多 thread」那一列是只加入多個 reader 的版本，「最終」是再加上每個項目成本的修改與依預期項目數的 backpressure；空格表示沒有量。

| 形狀 | 版本 | 1 | 2 | 4 | 8 | 11 | 16 |
|---|---|---|---|---|---|---|---|
| flat（200,201） | Baseline | 487–518 ms | | | | | |
| | 多 thread | 489 ms | 316 ms | 175 ms | 200 ms | 201 ms | |
| | 最終 | 456 ms | 298 ms | 171 ms | 197 ms | 197 ms | 199 ms |
| deep（204,601） | Baseline | 2,427–2,497 ms | | | | | |
| | 多 thread | 2,710 ms | 1,453 ms | 886 ms | 825 ms | 845 ms | |
| | 最終 | 2,683 ms | 1,406 ms | 861 ms | 790 ms | 823 ms | 838 ms |
| large（1,002,541） | Baseline | 49.6–52.8 s | | | | | |
| | 多 thread | 58.5 s | 31.1 s | 16.8 s | 10.3 s | 8.9 s | |
| | 最終 | 56.4 s | 31.1 s | 15.8 s | 10.5 s（＊） | 9.8 s | 9.3 s |

（＊）這一格量的是還沒有依預期項目數 backpressure 的程式；最終版本這一格的執行被中止，沒有數字。large 的 11 與 16 個 thread 在另外兩次執行是 9.0 s 與 7.9 s，24 與 32 個 thread 各量過一次是 8.0 s 與 7.8 s：11 個以上的差距在各次執行的變動範圍內。large 的 501,271 個項目版本（現在測試用的大小）用 11 個 thread 量過一次：3 次掃描的中位數 4.9 s。

- 預設的 thread 數是可用的核心數（這台機器 11），最多 16。依據是 large：項目數超過 vnode cache 的樹（home 目錄就是這種）到核心數為止每加 thread 都變快，11 個 thread 約是 baseline 的 5 到 5.6 倍；超過核心數之後的差距不穩定，所以不超過核心數，16 是沒有量過更多核心的機器時的上限。
- 項目都在 cache 裡的小樹（flat、deep）在 4 到 8 個 thread 最快，用全部核心只慢一點（flat 197 ms 對 171 ms），而這種掃描本來就不到一秒。
- 1 個 reader 比 baseline 慢（deep 約 10%、large 約 15%）：逐層走訪讓連續讀到的目錄彼此不相鄰，加上排序與 thread 之間的傳遞。
- 每個項目成本的修改對時間的影響在量測的變動範圍內（flat 1 個 thread 489 ms 對 456 ms）：時間主要花在 system call。配置次數以計數的 allocator 量過一次（1 個 reader；allocator 只用於量測，不在 repository 裡）：flat 每個項目 4.006 次降到 2.007 次，deep（8,185 個目錄、40,921 個項目）5.214 次降到 3.414 次。每個檔案項目剩下的 2 次，一次是節點裡的名稱，一次在 `std::fs::ReadDir` 內部（它自己保存一份名稱），scanner 自己的迴圈是每個檔案項目 1 次；目錄另外每個約 7 次（開啟目錄、路徑、子節點清單、結果的 `Vec`）。這些次數是用每個節點各自配置名稱與子節點清單的版面量的；緊湊版面（見「節點的儲存」）沒有重新計數，它的節點與子節點範圍都不配置記憶體，reader 讀出的名稱在建進樹之後釋放。
- Peak RSS 是整個 process 的最高值，各次執行之間變動很大（flat 在不同執行是 103 到 324 MiB）。large 依序量 1、2、4、8、11 個 thread 時：只加入多個 reader 的版本從 186 MiB 升到 223 MiB，最終版本從 147 MiB 升到 189 MiB（baseline 148 MiB）。

### 用 `getattrlistbulk` 讀目錄：量測結果與決定

`read_directory` 用一次 `read_dir` 加每個項目一次 `symlink_metadata` 讀一個目錄。macOS 另有 `getattrlistbulk`：一次 system call 回傳一批項目的名稱與 metadata。這個讀法實作並量測過（2026-12-05），**沒有採用**：`read_directory` 維持逐項讀取，bulk 的程式不在 repository 裡。

採用的條件是兩項都成立：deep 與 large 在預設的 thread 數（這台機器 11）中位數至少快 15%；任何形狀在 1、4、11 個 thread 都沒有慢超過 5%。兩項都不成立：deep 在 11 個 thread 只快 2.9%，large 在 4 與 11 個 thread 分別慢 11.8% 與 28.7%。

| 形狀 | Thread 數 | 逐項 `lstat` | `getattrlistbulk` | 差異 |
|---|---|---|---|---|
| flat（200,201） | 1 | 493 ms（458、493、500） | 223 ms（223、236、217） | 快 54.8% |
| | 4 | 178 ms（167、180、178） | 74 ms（74、76、72） | 快 58.5% |
| | 11 | 201 ms（197、201、201） | 111 ms（98、111、128） | 快 44.6% |
| deep（204,601） | 1 | 2,759 ms（2,641、2,759、2,761） | 2,266 ms（2,155、2,266、2,348） | 快 17.9% |
| | 4 | 919 ms（851、922、919） | 826 ms（866、826、794） | 快 10.1% |
| | 11 | 841 ms（835、841、847） | 817 ms（817、811、819） | 快 2.9% |
| large（501,271） | 1 | 36.9 s | 30.1 s | 快 18.3% |
| | 4 | 9.88 s | 11.04 s | 慢 11.8% |
| | 11 | 4.98 s | 6.41 s | 慢 28.7% |

量測方式：同一台機器（Apple M3 Pro 11 核心）、release build、`SCANNER_BENCH_THREADS=1,4,11`。flat 與 deep 是兩種讀法交替各執行 3 次，每次執行每個 thread 數掃描 7 次；表中是 3 次執行的中位數取中位數，括號內是各次執行的中位數。large 是兩種讀法各執行 1 次（各自產生一棵樹），每個 thread 數掃描 3 次，表中是那 3 次的中位數；11 個 thread 的 3 次掃描，逐項讀法是 4.97 到 5.08 s，bulk 是 6.37 到 6.41 s。量測期間機器上有其他 process（load average 5 到 8）。

- flat 每個目錄有 1,000 個項目，bulk 省掉每個項目一次的 system call，所以快一倍以上。
- deep 每個目錄只有 6 個項目，開啟目錄、讀到結束、關閉的成本與讀法無關；1 個 thread 快 18%，thread 越多差距越小。
- large 的項目數超過 vnode cache，這是 home 目錄的情況，也是預設 thread 數所依據的形狀：1 個 thread 時 bulk 快 18%，多個 thread 時 bulk 比較慢。原因沒有量測。

量測的那份實作在 APFS 上與 `lstat` 逐欄位相同，測過的項目種類：空檔、一般檔、sparse 檔、有 extended attribute 的檔、有 resource fork 的檔、檔案系統壓縮的檔（`ditto --hfsCompression`）、hard link、symlink（含目標不存在的）、目錄、FIFO、socket、mtime 早於 1970 年的檔。對應如下，日後重新評估時可以直接用：

| `lstat` 的欄位 | `getattrlistbulk` 的 attribute |
|---|---|
| 類型 | `ATTR_CMN_OBJTYPE` |
| `st_size` | 檔案 `ATTR_FILE_DATALENGTH`，目錄 `ATTR_DIR_DATALENGTH` |
| `st_blocks × 512` | 檔案 `ATTR_FILE_ALLOCSIZE`，目錄 `ATTR_DIR_ALLOCSIZE`，進位到 512 的倍數 |
| mtime | `ATTR_CMN_MODTIME` |
| `st_dev` | `ATTR_CMN_DEVID` |
| `st_ino` | `ATTR_CMN_FILEID` |
| `st_nlink` | 檔案 `ATTR_FILE_LINKCOUNT`，目錄 `ATTR_DIR_ENTRYCOUNT` 加 2 |

bulk 的紀錄與 `lstat` 不同的情況，這些項目或目錄要回到逐項讀取，結果才會相同：

- Mount point（`ATTR_DIR_MOUNTSTATUS`）與 firmlink（`ATTR_CMN_FLAGS` 的 `SF_FIRMLINK`，例如 `/Users`）：紀錄描述的是被蓋住的那個目錄，device ID 是上層 volume 的。直接採用會讓掃描跨越 volume。
- 有 `UF_DATAVAULT` flag 的項目（例如 `/private/var/db/DifferentialPrivacy`）：`lstat` 回傳 `EPERM`，bulk 照樣回傳它的 metadata。
- 可以列出但不能 search 的目錄（mode 0400）：bulk 對整個目錄回傳 `EACCES`；逐項讀取得到名稱，以及每個項目各一筆錯誤。
- APFS 以外的檔案系統：exFAT 上空檔的 inode 與部分 mtime 和 `lstat` 不一致；HFS+ 與 FAT32 的小樣本一致，但紀錄裡的 attribute 不完整（HFS+ 是目錄，FAT32 是所有項目），這些項目都要另外 `lstat`。量測的實作只在 APFS 上用 bulk。
- `getattrlistbulk` 只回報寫了幾筆紀錄，不回報寫了幾個 byte，所以每筆紀錄的長度與名稱的位置只能對照整個 buffer 檢查。

## 容量的三種定義

| 名稱 | 意義 |
|---|---|
| Logical size | 檔案內容長度 |
| Allocated size | 檔案系統回報的配置空間 |
| Reclaimable size | 刪除後實際可能釋放的空間 |

三者不能互相代替。影響 reclaimable 的因素：

- **Hard link**：還有其他 link 時，刪掉一個路徑不釋放空間。
- **APFS clone**：不同 inode 仍可能共享區塊，程式不偵測。
- **Snapshot**：刪除的檔案可能仍被 snapshot 保留，刪除成功不等於空間增加。

候選項目的 `estimated_reclaimable_bytes` 型別是 `Option<u64>`，由 `detector::reclaimable_estimates` 算出，是估計值：

- 起點是該節點的 allocated size（整個子樹的加總）。
- Hard link 計入：有多個 link 的檔案只有在它**所有的 link 都在這個候選項目裡面**時才算進去，因為移除候選項目才真的釋放它。只要有一個 link 在候選項目之外（樹裡的別處，或掃描範圍之外，後者由 link 數大於看到的名稱數得知），這個檔案算 0，不論樹把它的容量顯示在哪個名稱。
- 每個候選項目各自判斷：兩個候選項目合起來才包含某個檔案的所有 link 時，兩邊都算 0，所以加總偏低而不會偏高。
- APFS clone 與 snapshot 不計入。

所以同一個資料夾有兩個可能不同的數字：檔案樹上的 allocated size（`scan`、Analyzer 顯示的大小），與候選項目的預估可釋放容量（`junk`、`clean`、Junk 頁面顯示的大小，也是 `--min-size`、排序、清除計畫與清除結果統計所用的數字）。後者不會比前者大。兩個 client 都只讀 core 給的值（`app::reclaimable_bytes(candidate)` 與節點的 `allocated_size`），不自己重算。清除後另外回報觀測到的可用空間變化（見 [cleanup.md](cleanup.md)）。磁碟已用量與掃描總和的差額顯示為「not covered by this scan」，不歸類為垃圾。

## Platform

```rust
pub trait Platform {
    fn disk_usage(&self, path: &Path) -> Result<DiskUsage, PlatformError>;
    fn file_identity(&self, path: &Path) -> Result<FileIdentity, PlatformError>;
    fn move_to_trash(&self, path: &Path) -> Result<(), PlatformError>;
    fn delete_permanently(&self, path: &Path) -> Result<(), PlatformError>;
    fn reveal_in_file_manager(&self, path: &Path) -> Result<(), PlatformError>;
}
```

只有 macOS 實作（`platform::macos::MacOs`）：

| 方法 | 實作 |
|---|---|
| `disk_usage` | `statfs`，回傳 total、free、available bytes |
| `file_identity` | `lstat` 的 device ID 與 inode（symlink 回傳的是 link 本身） |
| `move_to_trash` | `trash` crate 的 NSFileManager 模式；symlink 被移走的是 link 本身，不是目標。不是合法 UTF-8 的路徑直接回傳錯誤，不碰任何檔案（見 [cleanup.md](cleanup.md)） |
| `delete_permanently` | `platform/delete.rs`：以 `openat`、`fstatat`、`unlinkat`、`fdopendir` 相對於已開啟的目錄 descriptor 走訪並刪除；不跟隨 symlink，不進入另一個 volume，不改 file flag，部分失敗時回報已刪掉與刪不掉的數量（保證與限制見 [cleanup.md](cleanup.md) 的「永久刪除」） |
| `reveal_in_file_manager` | `open -R` |

Cleaner 與 client 的流程邏輯只透過這個 trait 做 OS 操作，測試用假的 `Platform` 取代。Cleaner 的入口是 `cleaner::execute(plan, platform, allowed_root, home, mode, on_progress)`：`mode` 是 `RunMode`，決定是不是 dry run 以及通過檢查的項目呼叫 `delete_permanently` 還是 `move_to_trash`；`on_progress` 在每個項目開始前與全部結束後各收到一份 `CleanupProgress`。

## 清除紀錄

`storage::History` 是一個 SQLite 檔，一張表 `cleanup_history`，每個清除項目一筆：plan id、開始時間、是否 dry run、disposal、路徑（原始 bytes）、策略、容量、結果、原因。`open` 遇到沒有 `disposal` 欄位的資料庫時補上這個欄位，既有的列讀成 `Trash`。`record` 把一份報告的所有項目放在同一個 transaction 寫入；`list` 由新到舊列出，解不出來的列會被跳過，不影響其他列。CLI 與 Desktop 共用同一個檔，開啟時設 5 秒的 busy timeout。

## Scan cache

掃描結果存檔，讓 client 不必每次都重掃。檔案格式在 `core` 的 `storage::scan_cache`（`save`、`load`、`remove`、`prune`）；什麼時候存、什麼時候用、什麼時候刪由 `app::scan` 決定，兩個 client 都透過它，共用同一批存檔。

- **位置**：`~/Library/Application Support/shift-out/scan-cache/`，與 `history.db` 同一層。每個掃描根目錄一個檔，檔名是根目錄路徑的 FNV-1a 64-bit hash（`<16 位 hex>.scan`），每次存檔覆蓋。檔案裡也存了根目錄路徑，載入時與要求的根目錄不同就不採用。
- **內容**：整棵 `FileTree`（每個節點的 parent、名稱的原始 bytes、類型、兩種 size、mtime、identity、scan status；hard link 表的每個檔案存 link 數與名稱的 node id，id 以與前一個的差值存）、`ScanError` 清單、`complete`、`scanned_at`。節點 id 不存（id 就是位置），子節點也不存：載入時每個節點依檔案裡的順序交給 `FileTreeBuilder`，直接建成記憶體裡的版面，子節點的範圍由各節點的 parent 得出。Junk 候選項目不存，載入後用 `detect` 重算。
- **隱私**：檔案包含掃描範圍內的所有檔名，所以只留在本機、權限 0600。寫入是先寫同目錄的暫存檔、`fsync`、再 rename，不會留下寫到一半的檔。
- **格式**：自己寫的二進位格式，沒有額外的 crate、不壓縮。開頭是 magic（`SHOUTSCN`）與格式版本（目前 3；版本 3 加入 hard link 表），整數用 LEB128，結尾是 end marker 與 checksum。格式有任何改動都要改版本號；版本不同的檔直接當作沒有存檔，不做遷移。
- **載入時不信任檔案內容**：magic 或版本不對、檔案被截斷、結尾有多餘的 bytes、parent id 超出範圍或不在子節點之前、同一個節點的子節點不連續、旗標或狀態值不認得、長度或筆數超過檔案大小所能容納、hard link 表與節點不一致（名稱不是存在的節點、是目錄、identity 不同、順序不對、同一個節點出現兩次、link 數小於 2、第一個以外的名稱有容量），一律當作沒有存檔（回傳 `None`），不 panic，也不依檔案宣稱的長度配置記憶體。
- **Checksum**：檔案最後 8 bytes 是前面所有 bytes 的 FNV-1a 64-bit hash，存檔時邊寫邊算，載入時邊讀邊算，不符就當作沒有存檔。數值被改掉但結構仍一致的損毀（例如某個 size 變了）靠它擋下；只改到單一 byte 的損毀一定會被發現。它防的是意外損毀，不是防竄改。
- **存檔時的限制**：樹的形狀（root 是 node 0、parent 一定排在 child 前面、子節點連續）由 `FileTree` 本身保證；存檔時檢查的是 `root_id` 是 0，以及 hard link 表通過 `check_hard_links`。不符合就拒絕存檔，不會寫出載入後與原本不同的檔。
- **失效**：重掃同一個根目錄會覆蓋；真正清除（非 dry run）開始時刪除該根目錄的存檔，結束後存回清除後的掃描結果（需要重新掃描時不存）；被取消的掃描不存檔。沒有依時間過期的機制，資料多舊由 UI 顯示的掃描時間告訴使用者。
- **清理（`prune`）**：`prune(dir)` 刪除存檔目錄裡用不到的檔案並回傳刪掉的數量：記錄的根目錄已經不存在的存檔、格式版本不同的存檔、存檔中斷留下的暫存檔（`*.tmp`）。只處理檔名是 `*.scan` 或 `*.tmp`、開頭是 magic 的一般檔案；其他檔案、symlink、子目錄、header 讀不出來的檔、無法確認根目錄是否存在的存檔都不動。根目錄在沒掛上的外接磁碟時也算不存在。不能與同一個目錄的 `save` 同時執行。
- **流程**：`app::scan::scan` 掃完就存檔；`ScanSource::PreferSaved` 或 `load_saved_scan` 取用存檔；`run_cleanup`、`forget_saved_scan` 或 `forget_saved_scan_after` 在真正清除時刪除；`save_scan_after_cleanup` 在清除結束後存回清除後的掃描結果，它的 `scanned_at` 是原本那次掃描的時間。Desktop 在背景 thread 呼叫它們。存檔寫入失敗記在 `Scan.cache_error`，刪除失敗由這些函式回傳訊息（`run_cleanup` 放在 `CleanupRun.saved_scan_error`）；兩者都只顯示訊息，不影響這次的掃描結果。

實測（2026-12-05，release build，100 萬個合成節點，檔名約 27 bytes）：存檔 145–159 ms、載入約 142 ms、檔案 55.9 MB（每個節點約 56 bytes）；其中 checksum 約佔存檔與載入各 60 ms。版本 3 的格式（hard link 表是空的，多 1 byte）量過一次：存檔 166 ms、載入 183 ms、檔案 55.9 MB。

格式與節點在記憶體裡的版面無關：緊湊版面（見「節點的儲存」）寫出的檔與版本 3 逐 byte 相同，版本號仍是 3，兩邊寫的檔互相讀得進來（用 commit 113e282 的 CLI 與緊湊版面的 CLI 掃描同一棵產生的樹，兩個存檔除了掃描時間與 checksum 以外完全相同，各自用對方的存檔列出相同的結果）。緊湊版面量過一次（同一個測試，100 萬零 1 個節點；測試裡目錄先於所有檔案，parent id 較小，所以檔案是 54.8 MB）：存檔 128 ms、載入 128 ms，載入的樹佔 81.0 MB（每個節點 81 bytes，其中名稱 25 bytes）；整個測試 process 同時持有原本的樹與載入的樹，peak RSS 是 173 MB，也就是載入過程在兩棵樹之外多用約 11 MB。

## Desktop 的結構

| Module | 內容 | 有沒有 gpui 型別 |
|---|---|---|
| `main` | 視窗、sidebar、header、掃描與載入存檔的背景 task、確認對話框的圖層與 Escape；資料位置來自 `app::DataPaths::for_home` | 有 |
| `analyzer_view`、`junk_view`、`history_view`、`settings_view`、`ui` | 各畫面的 rendering 與共用元件。`ui` 裡有 design token，以及按鈕、modal 對話框（`modal`）、步驟列（`step_indicator`）、進度條（`progress_bar`）這些自己刻的元件 | 有 |
| `session` | 一次掃描在畫面上的生命週期：候選項目、勾選狀態、篩選條件（一個 `app::Filter`）、Review（dry run）、確認對話框、一次清除的三個步驟（Removing、Updating scan 或 Rescanning、Finding junk）、過期狀態、結果通知與它的逐項結果。能不能勾選、預設勾選、規則的載入與修改都呼叫 `shift_out_core::app`；dry run 與真正的清除都是 `app::run_cleanup`，清除後的掃描結果是 `app::save_scan_after_cleanup` | 沒有 |
| `progress` | 載入畫面的計算：目前是哪個步驟與每個步驟的狀態、進度條的比例（確定或未知）、`Removing 3 of 12` 的文字、路徑從中間截短、未知進度的色塊位置 | 沒有 |
| `quick_select` | 風險 chip、大小篩選、規則篩選的畫面狀態（chip 的數字與狀態、點一下要切換哪些列、哪些列顯示）；選到哪些項目由 `app::select`、顯示哪些列由 `app::matches` 決定 | 沒有 |
| `junk_layout` | Junk Inspector 的版面常數（視窗尺寸、欄寬、列高）、清單寬度與 PATH 欄寬的計算、路徑的中間截斷 | 沒有 |
| `explore` | Disk Analyzer 的畫面狀態（`Explorer`）：被算進去的類別（一個 `app::CategorySet`，每次掃描從全部開始）、目前的目錄、該目錄的旭日圖、區塊名稱與清單（`DirView`）、進入目錄、切換類別、`Include all`、目前目錄從畫面上消失時往上移、breadcrumb、清單的列與第一圈區塊的對應。每個項目的大小與哪些項目列出由 `app::FilteredView` 決定 | 沒有 |
| `sunburst` | 旭日圖的 layout（極座標、角度）、hit testing，以及區塊名稱的位置（`labels`：哪些區塊寫名稱、截短成多長、彼此不重疊） | 沒有 |
| `format` | 容量、時間、路徑的顯示格式；處理方式、結果、disposal 的用詞；確認對話框與結果通知的文字 | 沒有 |

- 沒有 gpui 型別的 module 是純 Rust，有單元測試。
- 元件自己刻，不用 gpui-component。gpui 鎖定 `=0.2.2`，開 `runtime_shaders`（啟動時才編譯 Metal shader，build 不需要完整 Xcode）。
- 掃描、存檔、載入存檔與辨識在 GPUI 的 background executor 執行。Scanner 的進度寫進一個共用的 slot，UI 每 150 ms 讀一次並重畫，不逐項觸發 render。移除的進度（`CleanupProgress`）用同一個做法：worker 的 callback 只把值放進 slot 就繼續，UI 每 100 ms 讀一次。
- Review 的 dry run 在 main thread 執行（每個項目只做幾次檔案狀態檢查），呼叫 `app::run_cleanup` 加 `RunMode::DryRun(Disposal::Delete)`。
- 一次清除在 `session` 裡是一串階段：`List` → `Review` → `Confirm`（對話框開著）→ `Removing` → `Updating` → `FindingJunk` → 新的 session 的 `List`；core 要求重新掃描時，`Updating` 之後是 `Rescanning`。`Session::open_confirm` 開啟對話框，`close_confirm` 回到 `Review`；`Session::confirm(mode)` 只在 `Confirm` 階段有效，交出一個 `CleanupJob` 並進入 `Removing`；job 在 background executor 呼叫 `app::run_cleanup`，結果由 `Session::finish_removal` 收下並進入 `Updating`，同時交出一個 `UpdateJob`（清除所依據的掃描結果與這次的報告；掃描結果以 `Arc<Scan>` 與 session 共用，不複製）。`UpdateJob::run` 在 background executor 呼叫 `app::save_scan_after_cleanup`，拿到更新後的掃描結果就開始辨識（這時 `Session::finding_junk` 進入 `FindingJunk { rescanned: false }`），做成的 session 以 `Session::after(previous)` 接手，帶走篩選條件與結果通知；這條路不呼叫 scanner，新的 session 不是過期狀態，Disk Analyzer 讀的是同一棵更新後的樹。`UpdateJob::run` 回傳 `None`（core 要求重新掃描）時，`Session::rescan_required` 進入 `Rescanning`，`main` 用 `app::scan` 加 `ScanSource::Fresh` 重新掃描，走訪結束、開始辨識時 `Session::finding_junk` 進入 `FindingJunk { rescanned: true }`，新的掃描做成的 session 同樣以 `Session::after(previous)` 接手。重新掃描被停止時 `Session::rescan_stopped` 回到 `List`，session 維持過期；`rescan_stopped` 只在 `Rescanning` 與 `FindingJunk { rescanned: true }` 有作用。步驟列的名稱與能不能停止由 `progress::Run::of(stage)` 決定。
- `Removing`、`Updating`、`Rescanning`、`FindingJunk` 這些階段拒絕第二次清除、Review、開啟對話框、勾選與規則檔的修改，`main` 在這些階段不讓使用者開始掃描、不開啟另一個根目錄。視窗只有 `Removing` 階段不能關閉。
- Desktop 沒有自己的清除流程：不呼叫 `cleaner::execute`，不寫清除紀錄，不刪存檔，這些都在 `app::run_cleanup` 裡；清除後的檔案樹也不自己算，那是 `app::save_scan_after_cleanup`。`RunMode::Real` 在 Desktop 的程式裡只出現兩次，都在確認對話框的按鈕 handler（`junk_view` 的 `confirm_dialog`）：`Delete permanently` 傳 `RunMode::Real(Disposal::Delete)`，`Move to Trash instead` 傳 `RunMode::Real(Disposal::Trash)`。`Session::confirm` 拒絕 dry run 的 mode，`CleanupJob` 只能由它建立，執行一次就消耗掉。
- 確認對話框是視窗根元素的最後一個子元素，絕對定位、蓋滿視窗，`occlude()` 擋掉它後面所有元素的 pointer 事件。視窗根元素持有 focus 並處理 Escape；沒有任何按鍵會確認。
- 清單（目錄內容、候選項目、清除結果、紀錄、規則）用虛擬化的 `uniform_list`。
- 旭日圖畫三圈；角度小於 0.035 rad 的兄弟區塊合併成一個「Other」區塊，被合併的區塊底下不往下走。Layout、區塊名稱與清單只在切換目錄或切換類別開關時重算（切換開關時重建一個 `FilteredView`），滑鼠移動不重算。
- 旭日圖區塊上的名稱由 `sunburst::labels` 決定，是純計算：用估計的字寬（依字元種類），找出置中在區塊中點、一行高的水平方框在區塊內能放多寬；放得下整個名稱就寫整個名稱，放不下就截短加 `…`，少於三個字就不寫。依區塊大小由大到小放，與已經放好的方框相交的就不寫。畫的時候方框會裁掉超出的文字。
- 視窗預設 1280 × 780，最小 1100 × 740。尺寸與 Junk Inspector 各區塊的寬高常數都在 `junk_layout`，測試用同一組常數計算清單可見列數與 PATH 欄寬。

### Desktop 的類別容量條

分類與統計在 core 的 `app::categories`，Desktop 只負責畫。`app::categories::breakdown(tree, home)` 回傳每個類別在掃描範圍內的 allocated bytes，以及組成它的所有資料夾（由大到小，同大小依路徑）。只看路徑分類，先符合的先算：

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
- 「組成資料夾」是整棵子樹都屬於該類別的最上層目錄：Documents 是 home 的直接子目錄；Developer 是 `~/Library/Developer` 與各個 dot 目錄；System Data 是 `~/Library` 的直接子目錄（`Developer` 除外）與系統根目錄。掃描根目錄本身就整個屬於某一類時，它自己是唯一的一筆。只列目錄，不列散檔；allocated size 是 0 的目錄不列。
- 組成資料夾在 `Usage::folders`，每一筆帶 `NodeId`、路徑與 bytes。屬於該類別但不在任何組成資料夾裡的容量（橫跨多個類別的目錄正下方的散檔，以及那些目錄自己佔的 block）只算在 `Usage::bytes` 裡，所以組成資料夾的加總可能小於類別總量。CLI 的 `scan --json` 在每個類別的 `folders` 列出 `Usage::folders` 的前 `MAX_FOLDERS`（10）個。
- `CategorySet` 是一組類別，代表「被算進去的類別」：`all`、`none`、`toggle`、`contains`、`is_all`、`iter`（依 `Category::ALL` 的順序）。`CategorySet::parse` 讀逗號分隔的名稱（每個名稱由 `Category::parse` 讀），`Display` 以同樣的寫法輸出（`developer,system-data`，固定順序）；空集合沒有這種寫法。
- `FilteredView::new(tree, home, included)` 是只算 `included` 這些類別時的檔案樹：目錄還是同一批，大小只算被算進去的部分。兩個 client 用它回答同樣的問題（CLI 的 `scan --category`、`scan --exclude-category`；Desktop 的 Disk Analyzer 的類別開關，旭日圖與清單都從它讀）。它不借用檔案樹，查詢時把同一棵樹傳進去：
  - `total()` 是掃描根目錄被算進去的容量，等於被算進去的各類別在 `breakdown` 裡的總量相加。
  - `size(tree, id)` 是任何節點被算進去的 allocated bytes。整棵子樹同一類的節點不是全算就是 0；橫跨多個類別的目錄（home、`~/Library`、home 的上層）是底下被算進去的部分相加，再加上它自己佔的 block（該目錄本身的類別被算進去時）。
  - `children(tree, id)` 是該目錄要顯示的子項目（檔案與目錄）與各自被算進去的大小，由大到小，同大小依名稱。被算進去的大小不是 0 的子項目才列出；本身就是 0 bytes 的項目（空檔案、空目錄）在它的類別被算進去時也列出，所以全部類別都算進去時，每個節點的大小與每個目錄的子項目和原本的檔案樹完全相同。
  - 子項目加總與目錄大小的差額是目錄自己佔的 block，沒有另外一筆代表它，與原本的檔案樹相同；需要時是 `size(tree, id)` 減掉 `children(tree, id)` 的加總。
  - 建立時從掃描根目錄往下走，走到整棵子樹同一類的節點就停，與 `breakdown` 相同：走到的節點是橫跨多個類別的目錄與它們的直接子項目，數量與檔案樹大小無關。這些節點的結果存起來；更底下的節點在查詢時往上找到最近一個存起來的祖先，成本是深度。一百萬個節點的檔案樹，建立加上列出根目錄的子項目不到 1 ms。
- `Category::parse` 讀類別名稱（`applications`、`documents`、`developer`、`system-data`、`trash`、`other`，不分大小寫），不認得時的錯誤訊息列出所有名稱。
- 容量條的分母是「掃描總和 + Not covered + 可用空間」，磁碟數字用 header 已經取得的那一份 `disk_usage`，不另外再取。
- 這個功能只有檢視與導覽，沒有任何刪除或清除動作。

## 使用的技術

| 用途 | 選擇 |
|---|---|
| UI | gpui `=0.2.2` + `runtime_shaders` |
| 目錄走訪 | `std::fs`（`read_dir`、`symlink_metadata`） |
| 原生整合 | `libc`（`statfs`；永久刪除用的 `openat`、`fstatat`、`unlinkat`、`fdopendir`）、`trash` crate（NSFileManager） |
| 規則 | TOML（`toml`）+ `serde` |
| 持久化 | SQLite（`rusqlite`，bundled）；scan cache 是自己寫的二進位格式 |
| 錯誤處理 | `thiserror` |
| CLI | `clap` |
| 測試 | `cargo test`、`tempfile` |
