# Cleanup

清除是破壞性操作，安全優先於效率。清除的目的是釋放空間，所以預設把項目永久刪除。

## 流程

    選取候選項目 → Cleanup Plan → Dry Run → 使用者確認
        → 逐項重新驗證 → 永久刪除（或移到垃圾桶） → 回報結果 → 寫入清除紀錄

```rust
pub struct CleanupPlan {
    pub id: CleanupPlanId,
    pub items: Vec<CleanupItem>,
    pub estimated_bytes: Option<u64>,
    pub created_at: SystemTime,
}

pub struct CleanupItem {
    pub path: PathBuf,
    pub identity: Option<FileIdentity>,
    pub kind: FileKind,
    pub strategy: CleanupStrategy,
    pub risk: RiskLevel,
    pub bytes: u64,
}

pub enum Disposal { Delete, Trash }          // 預設 Delete

pub enum RunMode { DryRun(Disposal), Real(Disposal) }

pub struct CleanupProgress {
    pub done: usize,                 // 已處理完的項目數，不論結果
    pub total: usize,
    pub current: Option<PathBuf>,    // 即將處理的項目；最後一次呼叫是 None
    pub bytes_done: u64,
    pub bytes_total: u64,
}

pub fn plan(tree: &FileTree, selected: &[JunkCandidate]) -> CleanupPlan;

pub fn execute(
    plan: &CleanupPlan,
    platform: &dyn Platform,
    allowed_root: &Path,
    home: &Path,
    mode: RunMode,
    on_progress: &mut dyn FnMut(CleanupProgress),
) -> CleanupReport;
```

- `plan` 為每個選取的候選項目記下掃描當時的 file identity（device ID + inode）、類型、路徑、處理方式、風險與容量。同一個路徑被選兩次只留一筆；祖先與子孫同時被選時只留祖先。
- Dry Run 與實際執行是同一個 `execute`，只差 `mode`，所以 dry run 顯示的結果就是同一套檢查的結果。
- `allowed_root` 是這次掃描的根目錄，範圍外的東西一律不動。
- 項目依序處理，一個項目的結果不影響其他項目。
- `on_progress` 在每個項目開始處理前呼叫一次，全部結束後再呼叫一次（`done == total`、`current` 是 `None`），dry run 也一樣。被跳過、失敗、未執行的項目同樣計入 `done`。`bytes_done` 與 `bytes_total` 用 plan 裡每個項目的預估容量。Callback 只收到一份資料，沒有回傳值，影響不了清除的內容。
- `CleanupReport` 記錄 plan id、是否 dry run、disposal、每個項目的結果與開始時間。

### Disposal

`Disposal` 決定通過所有檢查的項目怎麼被移除，是一次執行的參數，不是規則的屬性：

| Disposal | 做什麼 | 空間 |
|---|---|---|
| `Delete`（預設） | 永久刪除，不經過垃圾桶，無法復原 | 立即釋放 |
| `Trash` | 移到垃圾桶 | 清空垃圾桶後才釋放 |

規則只宣告一個項目能不能用「移除它的檔案」來清（處理方式 `Remove`，見 [junk-detection.md](junk-detection.md)）。兩種 disposal 走的檢查完全相同、順序相同，只有最後一步不同；選擇 `Delete` 不會跳過任何一項檢查。

CLI 預設是 `Delete`，`--trash` 改用 `Trash`。

Desktop 預設也是 `Delete`：確認對話框的 `Delete permanently` 用 `Delete`，同一個對話框的 `Move to Trash instead` 用 `Trash`。

每個項目的結果是 `ItemOutcome`：

| 結果 | 意義 |
|---|---|
| `Deleted` | 已永久刪除 |
| `WouldDelete` | dry run：通過所有檢查，真正執行時會永久刪除 |
| `Trashed` | 已移到垃圾桶 |
| `WouldTrash` | dry run：通過所有檢查，真正執行時會移到垃圾桶 |
| `Skipped(原因)` | 沒通過檢查，沒有動它 |
| `Failed(原因)` | 通過檢查，但刪除或移到垃圾桶失敗；刪到一半的項目也是這個結果，原因裡寫明 `partly removed` |
| `NotExecuted(原因)` | 處理方式不是這個版本會執行的 |

## 選取規則

哪些候選項目可以進入 plan，由 core 的 `app::selection` 決定，CLI 與 Desktop 用的是同一份（見 [architecture.md](architecture.md) 的「Application 層」）。

1. **可以清的項目**：處理方式是 `Remove`，而且風險不是 Protected。其他的（`ManagedOperation`、`InspectOnly`、Protected）任何人用任何方式都選不到，篩選條件與手動勾選都一樣。
2. **`not_regenerable`**（例如紀錄檔）：預設排除。呼叫端明確開啟 `include_not_regenerable` 才能選；沒有開啟時，篩選條件與手動勾選都選不到。CLI 是 `--include-not-regenerable`，Desktop 是 Junk Inspector 的「Include items that cannot be regenerated」開關。
3. **風險是篩選條件**，不是硬性限制：Low、Medium、High 都可以清，選取結果只包含呼叫端要求的風險等級。預設只有 Low。High 一定要明確要求；選取結果裡有 High 項目時會被標記（`Selection.includes_high`），client 據此顯示警告。
4. **篩選條件以 AND 組合**：風險等級、最小容量、規則 id（可不指定）三者同時成立。容量用候選項目的預估可回收容量，未知的容量當作 0。最小容量可以是任何 byte 數（client 可以提供預設選項），剛好相等也算，單位是十進位（1 GB = 1,000,000,000 bytes）。
5. **不存在的規則 id** 是錯誤，錯誤訊息列出有效規則集裡的所有 id；不會變成一個空的選取結果。
6. **使用者規則檔**：規則集是內建規則加上使用者規則檔，fail closed：檔案格式錯誤或 override 被拒絕時沒有候選項目，也不能清除。警告會顯示，但不擋。修改是先驗證再存檔：會讓檔案載入不回來的修改不會被寫入，壞掉的檔案也不會被修改蓋掉。
7. **掃描結果存檔**：跑完（沒有被取消）的掃描會存檔；client 可以要求用存檔代替掃描；真正清除（非 dry run）開始時刪除該根目錄的存檔，清除結束後把扣掉被移除項目的掃描結果存回去（見「清除後的掃描結果」）。磁碟的狀態無法確定時不存，該根目錄就沒有存檔。

符合篩選條件但不能清的項目會連同原因一起回報（Protected、處理方式不是 `Remove`、`not_regenerable`），client 用它說明為什麼沒有選到。

這些規則只決定什麼會進入 plan。進入 plan 的每個項目在執行前仍要通過下面的重新驗證。選取規則與 disposal 無關：能被永久刪除的項目與能被移到垃圾桶的項目是同一批。

## 規則

- 唯一會執行的處理方式是 `Remove`。
- `ManagedOperation`（Docker、pnpm、npm、simulator、local snapshot、清空垃圾桶）與 `InspectOnly` 的項目一律回報 `NotExecuted`，什麼都不做。選取規則也不會讓這些項目進入 plan。
- 永久刪除不可復原。真正的清除一定要有明確的確認：CLI 是 `--execute` 加上輸入 `yes`（或 `--yes`），確認提示用大寫寫明這是永久刪除、無法復原；Desktop 是 Review 畫面的 `Remove N items…` 開啟的確認對話框，對話框寫明項目會被永久刪除、不進垃圾桶、無法復原，按下 `Delete permanently`（或 `Move to Trash instead`）才開始。
- 不要求 root，沒有 privileged helper。刪不掉或移不動的項目（例如權限不足）回報 `Failed`。
- Protected 項目一律拒絕（`Skipped`）。
- 失敗的操作不自動重試。
- 清除失敗不會讓程式中止：錯誤都變成該項目的結果。

### 永久刪除（`Platform::delete_permanently`）

`MacOs::delete_permanently(path)` 刪除一個檔案、一個 symlink，或一個目錄與它裡面的所有東西。實作在 `platform/delete.rs`，用 `libc` 的 `openat`、`fstatat`、`unlinkat`、`fdopendir`，保證如下：

- **不跟隨 symlink**。Symlink 被刪掉的是 link 本身，目標不動。目錄裡的 symlink 也一樣，不論它指向檔案、樹外的目錄、祖先目錄或不存在的位置。
- **走訪不會被導向別處**。項目的 parent 目錄先被開啟一次，之後所有動作都相對於已開啟的目錄 descriptor，不再經過路徑。進入子目錄一律用 `openat` 加 `O_NOFOLLOW | O_DIRECTORY`，開啟後再確認它的 device ID 與 inode 和剛才 `fstatat` 看到的相同。走訪途中把目錄換成 symlink，結果是該筆開啟失敗並記為無法移除，不會進入 symlink 指向的地方。
- **不跨越 mount point**。項目本身是 mount point（device ID 與 parent 不同）時直接拒絕，什麼都不動。走訪途中遇到 device ID 與項目不同的子目錄，不進入、留在原地，並回報 `it is on another volume, left in place`。
- **Hard link**：只移除這一個名稱。同一個 inode 的其他名稱與內容不受影響，那些空間也不會釋放。
- **唯讀的檔案與目錄**：唯讀檔案照常刪除（刪除檔案需要的是所在目錄的寫入權限）。樹裡面擁有者沒有 `rwx` 的目錄（例如 Go module cache 的唯讀目錄），刪除它的內容前先用 `fchmod` 對已開啟的 descriptor 加上擁有者的 `rwx`。項目所在的 parent 目錄與樹外的任何東西都不會被改權限；parent 唯讀時該項目回報失敗。擁有者沒有讀取權限而開不了的目錄回報失敗，不嘗試改它。
- **不改 file flag**。帶有 `uchg`、`schg`、`uappnd`、`sappnd` 的項目（或它所在的目錄帶有這些 flag）刪不掉，錯誤訊息寫明 `it is locked (the uchg or schg file flag is set …)`，flag 維持原狀。
- **路徑以原始 bytes 傳給系統**。路徑與目錄內的名稱都不做任何文字轉換（只有錯誤訊息用到顯示用的字串），所以不是合法 UTF-8 的路徑指的就是它自己，不需要拒絕。APFS 不允許建立這種檔名；在允許的檔案系統上它會被照常刪除。
- **不存在的路徑**回傳 I/O 錯誤（not found），什麼都不動。不指向項目的路徑（以 `..` 結尾、`/`）還沒開啟任何東西就拒絕。
- **部分失敗**：一筆刪不掉不會中止走訪，其餘的照常刪除；還有東西留在裡面的目錄本身不刪。結束時回傳錯誤，訊息格式是 `<path>: partly removed: N item(s) inside it are gone, M could not be removed: <前三筆的路徑與原因>`。一筆都沒刪掉時是 `<path>: not removed: …`。Cleaner 把這個錯誤記成該項目的 `Failed`，原因就是這段文字，接著處理下一個項目。
- 目錄的名稱先全部讀出再逐一刪除，不在讀取目錄的同時刪除其中的項目。
- 每一層目錄在走訪期間佔用一個 file descriptor；深度超過 process 的 descriptor 上限的樹，超出的部分回報失敗。

`std::fs::remove_dir_all` 在 macOS 上同樣以 `openat`、`fdopendir`、`unlinkat`、`lstat` 實作，文件記載它防範 symlink TOCTOU race（Rust 1.100.1）。這裡不用它，是因為它不檢查 device ID、遇到第一個錯誤就停、也不處理唯讀目錄。

### 移到垃圾桶（`Platform::move_to_trash`）

- 用 NSFileManager，不會跳 Finder 的權限詢問。Finder 的「放回原處」可能無法使用，UI 不承諾可以放回。
- 路徑不是合法 UTF-8 的項目不會被移到垃圾桶。`trash` crate 會把這種路徑做 percent-encoding 後當成字面路徑交給 NSFileManager，指到的是另一個名字的檔案，所以 `MacOs::move_to_trash` 還沒做任何檔案系統呼叫就拒絕它並回傳錯誤；parent 解析 symlink 後的路徑不是合法 UTF-8 時也一樣。Cleaner 把這個錯誤記成該項目的 `Failed`，其他項目照常處理。APFS 不允許建立這種檔名，這條規則是為了其他檔案系統的 volume。

## 執行前重新驗證

掃描與清除之間檔案可能已經變了，執行前逐項確認，依這個順序。兩種 disposal 都完整執行這五步，每一步都先於刪除與移動：

1. 風險不是 Protected。
2. 處理方式是 `Remove`。
3. 路徑的字面檢查：是絕對路徑、不含 `..`、不是 `allowed_root` 本身或它的祖先、不在 denylist。
4. 位置檢查：項目的 parent 解析 symlink 後的真實位置必須在 `allowed_root` 的真實位置底下，並對真實位置再查兩次 denylist：一次用「真實 parent + 路徑裡寫的最後一段」，一次用「真實 parent + 項目在磁碟上的名稱」。這一步擋掉 parent 被換成指向別處的 symlink，也擋掉最後一段用另一種寫法指到受保護資料夾的路徑。
5. Identity 檢查：項目還在、device ID 與 inode 和掃描時相同、類型（檔案、目錄、symlink）和掃描時相同。掃描時沒有記到 identity 的項目直接跳過。

任何一項不符就跳過該項目（`Skipped`）並回報原因。

Denylist 寫死在程式裡，規則、使用者規則檔、plan 與 disposal 都無法覆蓋：

| 範圍 | 路徑 |
|---|---|
| 完全相符 | `/`、`/Users`、home 本身、`~/Library` |
| 本身與底下所有內容 | `/System`、`/usr`、`/bin`、`/sbin`、`/Applications`、`~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` |

Home 同時以傳入的路徑與解析 symlink 後的路徑比對。

Denylist 的每一次比對（完全相符與 prefix、系統路徑與 home 路徑、字面檢查與位置檢查）都不分大小寫：路徑的每一段先轉成小寫再比。macOS 的 volume 預設不分大小寫，`~/documents` 與 `~/Documents` 是同一個資料夾。在區分大小寫的 volume 上，只有大小寫不同的另一個資料夾也會被拒絕。`allowed_root` 本身與祖先的檢查同樣不分大小寫。

項目在磁碟上的名稱不取自 plan 裡的路徑：讀取真實 parent 的目錄內容，找出 device ID 與 inode 和項目相同的那一筆（比對時不跟隨 symlink），用它的名稱。檔案系統視為相同、但轉小寫後不同的寫法（Unicode 正規化形式不同、`ſ` 與 `s`）因此也會比對到 denylist。同一個目錄裡有多個名稱指向同一個 inode（hard link）時，每個名稱都要通過 denylist。找不到名稱（目錄無法讀取、項目是 mount point、項目在檢查途中被移走）就跳過該項目並回報原因；項目已經不存在時回報它不存在。

重新驗證以路徑操作，刪除與移到垃圾桶則從路徑重新開啟項目的 parent，兩者之間仍有一段很短的時間差。永久刪除在開啟 parent 之後就不再經過路徑。

### 用存檔的掃描結果清除

兩個 client 都可以用先前留下的掃描存檔（scan cache，見 [architecture.md](architecture.md)）直接清除，不強制先重掃：Desktop 啟動時載入存檔，CLI 用 `--saved-scan`。這件事安全與否完全靠上面的重新驗證：存檔裡的 identity 與類型就是掃描當時記下的，`execute` 逐項拿它們與磁碟現況比對，掃描後被刪掉、被換掉或變成 symlink 的項目會被跳過，存檔多舊都一樣。存檔過期只會讓更多項目被跳過、容量數字不準，不會讓清除範圍變大。

- 資料來自存檔時，client 顯示掃描時間（Desktop 在 Review 畫面，CLI 在輸出裡）。
- 真正清除（非 dry run）時先刪除該根目錄的存檔，再開始移除項目；dry run 不刪。這確保下次不會拿清除前的資料出來用，清除中途被中斷也一樣。
- 清除結束後，兩個 client 都呼叫 `app::save_scan_after_cleanup`：存回去的是清除後的掃描結果，下一次 `--saved-scan` 或開啟 Desktop 看到的就是清除後的狀態。有項目失敗時不存，該根目錄沒有存檔，下一次照常掃描。
- 存檔刪除失敗只顯示訊息；留下來的舊存檔下次仍會經過同樣的重新驗證。
- Desktop 在移除結束後自動重新掃描同一個根目錄，再辨識一次 junk。從按下確認到這次重新掃描完成為止，畫面上的掃描視為過期，不能用來清除；重新掃描被停止時維持過期，要等一次掃描完成。

## 執行一次清除（`app::run_cleanup`）

一次清除從頭到尾的步驟在 core 的一個函式裡，client 呼叫它，不自己組合這些步驟：

```rust
pub fn run_cleanup(
    plan: &CleanupPlan,
    platform: &dyn Platform,
    paths: &DataPaths,
    root: &Path,                 // 這次掃描的根目錄，也是 allowed_root
    home: &Path,
    mode: RunMode,
    on_progress: &mut dyn FnMut(CleanupProgress),
) -> CleanupRun;

pub struct CleanupRun {
    pub report: CleanupReport,
    pub summary: Summary,
    pub available_change: Option<i128>,   // 清除後的 available bytes 減清除前
    pub history_error: Option<String>,
    pub saved_scan_error: Option<String>,
}

pub struct Summary {
    pub selected: Tally,      // plan 裡的所有項目
    pub deleted: Tally,       // 永久刪除（dry run：會被永久刪除）
    pub trashed: Tally,       // 移到垃圾桶（dry run：會被移到垃圾桶）
    pub skipped: usize,
    pub failed: usize,
    pub not_executed: usize,
}

pub struct Tally { pub items: usize, pub bytes: u64 }
```

依序做這些事：

1. 真正執行時先刪除 `root` 的掃描存檔；dry run 保留。
2. 真正執行時取一次磁碟的 available bytes。
3. `cleaner::execute`。
4. 真正執行時再取一次 available bytes。
5. 把報告寫入清除紀錄（dry run 也寫）。

寫入紀錄或刪除存檔失敗不影響清除的結果，錯誤訊息放在 `history_error`、`saved_scan_error`。`summarize(report)` 單獨算出 `Summary`。`CleanupRun::freed_bytes()` 是這次真正釋放的容量：真正執行時被永久刪除的項目容量加總；dry run 與移到垃圾桶的部分是 0。

### 清除後的掃描結果

清除只移除幾個項目，其餘的檔案樹與掃描當時相同。清除後的掃描結果由 core 在記憶體中從原本的掃描結果算出來，不走訪磁碟（home 目錄約 770 萬個項目，走訪一次約 5 分鐘）。CLI 與 Desktop 在 `run_cleanup` 回傳後呼叫同一個函式：

```rust
// shift_out_core::app
pub fn scan_after_cleanup(scan: &Scan, report: &CleanupReport) -> Option<Scan>;

pub fn save_scan_after_cleanup(
    paths: &DataPaths,
    scan: &Scan,
    report: &CleanupReport,
) -> Option<Scan>;
```

`scan` 是這次清除所依據的掃描結果，`report` 是 `CleanupRun.report`。`scan_after_cleanup` 只做計算；`save_scan_after_cleanup` 是 client 呼叫的那一個：算出結果後存成該根目錄的存檔（`run_cleanup` 在開始時刪掉的那一份），存檔失敗寫在回傳的 `Scan.cache_error`，與掃描的存檔失敗相同，結果照樣回傳。

- 結果是 `Deleted` 或 `Trashed` 的項目連同整個子樹離開檔案樹，它的 `logical_size` 與 `allocated_size` 從每一層祖先扣掉，一路到 root。
- Hard link 照 scanner 的規則更新，結果與重新走訪磁碟相同：被移除子樹裡的名稱從 `FileTree::hard_links` 拿掉；承載容量的那個名稱被移除而檔案還有其他名稱留在樹裡時，留下來的名稱中 id 最小的那個接手容量，它的節點與每一層祖先都加回這些 bytes。Link 數扣掉被永久刪除的名稱數；被移到垃圾桶的名稱仍然是一個 link，不扣。只剩一個 link 的檔案離開這張表，成為一般檔案。
- `Skipped`、`NotExecuted`、`WouldDelete`、`WouldTrash` 的項目不動。
- 回傳的樹與 scanner 產生的形狀相同：id 就是位置（沒有空號）、parent 排在 child 前面、同一層的順序不變、`children_index` 與 `parent_id` 一致，所以 `storage::scan_cache::save` 接受它，其他程式也把它當成一般的掃描結果。被移除的節點不留在 arena 裡。
- `scanned_at`、`complete`、`from_saved` 照原本的值：沒被移除的部分仍然是那次掃描看到的樣子，資料不會顯得比實際新。`errors` 裡路徑在被移除子樹內的項目拿掉，其餘保留。
- 回傳 `None` 表示需要重新掃描，函式不猜：報告是 dry run；有任何項目是 `Failed`（它可能只被刪掉一部分，實際狀態不明）；被移除項目的路徑在樹裡找不到、是 root 本身、或 identity 與樹裡的節點不同；樹不是 scanner 的形狀，或祖先的容量小於被移除項目的容量。回傳 `None` 時什麼都不存，傳入的 `scan` 在任何情況下都不被修改。
- 做法是走一遍整個 arena，跳過被移除的子樹並重新編號。時間與額外記憶體都與節點數成正比，與被移除的項目數無關。結果是另一棵樹，所以完成前記憶體裡同時有清除前後兩棵樹；除此之外的工作記憶體是每個節點 5 bytes。

已知的不準確，下一次走訪磁碟的掃描會修正：

- 移到垃圾桶的項目也離開檔案樹。垃圾桶本身在掃描範圍內時（例如掃描 home），走訪磁碟會在垃圾桶裡看到它們，更新後的掃描結果沒有。
- 少了子項目的目錄，修改時間與目錄本身佔用的 blocks 維持掃描當時的值。

實測（2026-12-05，release build，100 萬個合成節點，移除 10 個各 1000 個節點的子樹）：`scan_after_cleanup` 26–49 ms（中位數約 35 ms）；`save_scan_after_cleanup`（含存檔）約 100 ms。

## 部分失敗

清除不是 transaction。部分項目失敗時：

- 成功的項目保留結果。
- 失敗的項目記錄原因。一個目錄刪到一半（裡面有刪不掉的東西）算失敗，原因寫明已刪掉幾筆、幾筆刪不掉；它的容量不計入釋放的空間。
- 每個項目的結果分開回報；CLI 在有項目失敗時以非零結束。

## 回報結果

永久刪除的容量是釋放的空間；移到垃圾桶不釋放空間，要清空垃圾桶才會。真正執行後，CLI 分開顯示：

- 選取的項目與容量
- 已永久刪除（或已移到垃圾桶）的項目數與容量
- 跳過、失敗、未執行的項目數，以及每個項目的原因
- 永久刪除時：釋放的容量（`Freed:`，被刪除項目在掃描時的容量），並說明無法復原
- 移到垃圾桶時：一句說明清空垃圾桶前空間不會釋放
- 觀測到的可用空間變化（清除前後各取一次磁碟的 available bytes）

容量數字是掃描時算出的預估可釋放容量（allocated size 扣掉在項目之外還有 hard link 的檔案），是估計值（hard link 的算法、APFS clone 與 snapshot 的影響見 [architecture.md](architecture.md)）。可用空間的變化會受其他程式與 snapshot 影響，輸出裡明講它只是觀測值，不是保證。

## 清除紀錄

每次執行寫入 SQLite，每個項目一筆：plan id、時間、是否 dry run、disposal、路徑、處理方式、容量、結果、原因。Dry run 也會記錄。

資料庫在 `~/Library/Application Support/shift-out/history.db`，CLI 與 Desktop 共用；CLI 可用 `--db` 指到別處。Desktop 的 History 畫面與 CLI 的 `history` 指令讀這份資料；CLI 每一列顯示該次執行的 disposal（`delete` 或 `trash`）。

沒有 `disposal` 欄位的資料庫在開啟時補上這個欄位；裡面既有的列沒有值，讀出來是 `Trash`。處理方式欄位寫的是 `remove`；讀取時 `move_to_trash` 與 `permanent_delete` 也讀成 `Remove`。

## 測試

會刪東西的自動化測試只在 tempfile 建立的隔離目錄內執行，斷言的路徑也都在該目錄底下；真正刪除前，測試的 helper 先確認目標在這次測試自己的 tempdir 裡。Cleaner 的安全檢查測試用假的 `Platform`：它把「刪除」與「移到垃圾桶」都做成搬進自己的 tempdir，並記下每一次呼叫，所以不論收到什麼路徑都不會刪掉任何東西。`platform` 的 `move_to_trash` 測試是唯一的例外，它把 tempfile 內的測試檔移進真的垃圾桶。

Cleaner 的安全檢查測試每一個都對兩種 disposal 各跑一次（`<測試名稱>::trash` 與 `<測試名稱>::delete`）。

測試涵蓋的情境：

- 項目在 plan 建立後被刪除、被同路徑的新檔案取代、類型改變
- 目錄被換成指向範圍外的 symlink；parent 被換成指向範圍外的 symlink
- 含 `..` 的路徑、相對路徑
- 清除範圍超出掃描根目錄；掃描根目錄本身與它的祖先
- Protected 項目
- Denylist 的每一條，包含經過 symlink 的寫法
- Denylist 裡的每個 home 資料夾與 home 本身換成另一種大小寫（最後一段、中間任何一段）；系統路徑的各種大小寫；檔案系統視為相同但轉小寫後不同的寫法
- 不在 denylist 的項目用另一種大小寫的路徑仍會被移除
- 磁碟上的名稱讀不到的項目被跳過
- 沒有 identity 的項目
- 父子目錄重疊選取
- 一個項目失敗不影響其他項目
- 上面每一種被拒絕的情況：假的 platform 沒有收到任何刪除或移到垃圾桶的呼叫，檔案還在
- 路徑不是合法 UTF-8 的項目不被移到垃圾桶，名字是它 percent-encoding 結果的檔案不受影響
- `InspectOnly`、`ManagedOperation` 不被執行
- 帶有未知欄位（例如指令）的規則檔被拒絕
- 用存檔的掃描結果清除時，掃描後被替換的項目被跳過
- 選取規則的每一條：Protected 與非 `Remove` 的項目在所有選項都開啟時仍選不到、`not_regenerable` 沒有明確同意時選不到、High 只在被要求時選到並被標記、三種篩選條件的 AND 組合、不存在的規則 id 報錯
- 進度 callback：依序收到每一個項目（包含被跳過與失敗的），`done` 遞增，最後一次 `done == total`；空的 plan 只有結尾那一次
- 透過 `MacOs` 在 tempdir 內真正刪除：結果是 `Deleted`、路徑消失、樹外的 symlink 目標還在；dry run 是 `WouldDelete`、什麼都沒少；刪到一半的項目是 `Failed` 並帶 `partly removed`，下一個項目照常刪除
- `delete_permanently`（測試名稱都以 `delete_permanently_` 開頭）：一般檔案；巢狀目錄（單一目錄 700 個項目）；指向檔案、指向目錄、指向另一個 tempdir 的目錄、指向祖先與指向樹本身的 symlink（目標以內容驗證）；dangling symlink；hard link（另一個名稱、內容與 link 數）；唯讀檔案與唯讀目錄；讀不了的目錄（失敗，其餘照刪）；parent 唯讀（失敗，parent 的權限不變）；不存在的路徑；帶 `uchg` 的檔案（失敗、flag 不變、訊息寫明）；mount point 的判斷（device ID 比對，另以替換過判斷函式的走訪驗證「項目是 mount point 時拒絕」與「子目錄在另一個 volume 時不進入」，不掛載任何東西）；symlink 不會被當成目錄開啟；不是合法 UTF-8 的路徑
- `run_cleanup`：真正執行會刪除、寫入紀錄並刪除存檔；`Trash` 釋放 0；dry run 什麼都不動並保留存檔；`Summary` 各種結果的計數；紀錄與存檔的失敗只回報
- 清除後的掃描結果：在 tempdir 裡移除一個葉目錄、一個巢狀目錄、多個項目（其中兩個在同一個 parent）、root 的直接子項目，每一種都與真的刪掉那些路徑後 `scanner::scan` 的結果比對（相同的節點、id、名稱、容量、identity 與子項目順序；只有目錄的修改時間不比），並通過 `scan_cache::save` 再 `load` 回來相同；`Failed`、dry run、樹裡沒有的路徑、root、identity 不同各自回傳 `None` 且不存檔、不改輸入；`Skipped` 與 `NotExecuted` 不改變任何東西；被移除子樹內的 `errors` 被拿掉；`scanned_at` 不變；存檔失敗寫在 `cache_error`；透過 `run_cleanup` 真正刪除與移到（假的）垃圾桶後的結果與走訪磁碟相同。100 萬節點的計時是 `#[ignore]` 的測試
- 清除紀錄：沒有 `disposal` 欄位的資料庫可以開啟並列出（讀成 `Trash`），之後寫入的列帶有 disposal
- 規則檔的處理方式 id：內建規則都是 `remove`；`move_to_trash` 仍可載入並在存檔時寫成 `remove`；`permanent_delete` 被拒絕
