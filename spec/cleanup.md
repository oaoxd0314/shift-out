# Cleanup

清除是破壞性操作，安全優先於效率。

## 流程

    選取候選項目 → Cleanup Plan → Dry Run → 使用者確認
        → 逐項重新驗證 → 移到垃圾桶 → 回報結果 → 寫入清除紀錄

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

pub fn plan(tree: &FileTree, selected: &[JunkCandidate]) -> CleanupPlan;

pub fn execute(
    plan: &CleanupPlan,
    platform: &dyn Platform,
    allowed_root: &Path,
    home: &Path,
    dry_run: bool,
) -> CleanupReport;
```

- `plan` 為每個選取的候選項目記下掃描當時的 file identity（device ID + inode）、類型、路徑、處理方式、風險與容量。同一個路徑被選兩次只留一筆；祖先與子孫同時被選時只留祖先。
- Dry Run 與實際執行是同一個 `execute`，只差 `dry_run`，所以 dry run 顯示的結果就是同一套檢查的結果。
- `allowed_root` 是這次掃描的根目錄，範圍外的東西一律不動。
- 項目依序處理，一個項目的結果不影響其他項目。

每個項目的結果是 `ItemOutcome`：

| 結果 | 意義 |
|---|---|
| `Trashed` | 已移到垃圾桶 |
| `WouldTrash` | dry run：通過所有檢查，真正執行時會移到垃圾桶 |
| `Skipped(原因)` | 沒通過檢查，沒有動它 |
| `Failed(原因)` | 通過檢查，但移到垃圾桶失敗 |
| `NotExecuted(原因)` | 處理方式不是這個版本會執行的 |

## 選取規則

哪些候選項目可以進入 plan，由 core 的 `app::selection` 決定，CLI 與 Desktop 用的是同一份（見 [architecture.md](architecture.md) 的「Application 層」）。

1. **可以清的項目**：處理方式是 `MoveToTrash`，而且風險不是 Protected。其他的（`ManagedOperation`、`InspectOnly`、`PermanentDelete`、Protected）任何人用任何方式都選不到，篩選條件與手動勾選都一樣。
2. **`not_regenerable`**（例如紀錄檔）：預設排除。呼叫端明確開啟 `include_not_regenerable` 才能選；沒有開啟時，篩選條件與手動勾選都選不到。CLI 是 `--include-not-regenerable`，Desktop 是 Junk Inspector 的「Include items that cannot be regenerated」開關。
3. **風險是篩選條件**，不是硬性限制：Low、Medium、High 都可以清，選取結果只包含呼叫端要求的風險等級。預設只有 Low。High 一定要明確要求；選取結果裡有 High 項目時會被標記（`Selection.includes_high`），client 據此顯示警告。
4. **篩選條件以 AND 組合**：風險等級、最小容量、規則 id（可不指定）三者同時成立。容量用候選項目的預估可回收容量，未知的容量當作 0。最小容量可以是任何 byte 數（client 可以提供預設選項），剛好相等也算，單位是十進位（1 GB = 1,000,000,000 bytes）。
5. **不存在的規則 id** 是錯誤，錯誤訊息列出有效規則集裡的所有 id；不會變成一個空的選取結果。
6. **使用者規則檔**：規則集是內建規則加上使用者規則檔，fail closed：檔案格式錯誤或 override 被拒絕時沒有候選項目，也不能清除。警告會顯示，但不擋。修改是先驗證再存檔：會讓檔案載入不回來的修改不會被寫入，壞掉的檔案也不會被修改蓋掉。
7. **掃描結果存檔**：跑完（沒有被取消）的掃描會存檔；client 可以要求用存檔代替掃描；真正清除（非 dry run）後刪除該根目錄的存檔。

符合篩選條件但不能清的項目會連同原因一起回報（Protected、處理方式不是移到垃圾桶、`not_regenerable`），client 用它說明為什麼沒有選到。

這些規則只決定什麼會進入 plan。進入 plan 的每個項目在執行前仍要通過下面的重新驗證。

## 規則

- 唯一會執行的處理方式是 `MoveToTrash`。
- `ManagedOperation`（Docker、pnpm、npm、simulator、local snapshot、清空垃圾桶）、`InspectOnly`、`PermanentDelete` 的項目一律回報 `NotExecuted`，什麼都不做。選取規則也不會讓這些項目進入 plan。
- 移到垃圾桶用 NSFileManager，不會跳 Finder 的權限詢問。Finder 的「放回原處」可能無法使用，UI 不承諾可以放回。
- 路徑不是合法 UTF-8 的項目不會被移到垃圾桶。`trash` crate 會把這種路徑做 percent-encoding 後當成字面路徑交給 NSFileManager，指到的是另一個名字的檔案，所以 `MacOs::move_to_trash` 在任何檔案系統呼叫之前就拒絕它並回傳錯誤；parent 解析 symlink 後的路徑不是合法 UTF-8 時也一樣。Cleaner 把這個錯誤記成該項目的 `Failed`，其他項目照常處理。APFS 不允許建立這種檔名，這條規則是為了其他檔案系統的 volume。
- 不要求 root，沒有 privileged helper。移不動的項目（例如權限不足）回報 `Failed`。
- Protected 項目一律拒絕（`Skipped`）。
- 失敗的操作不自動重試。
- 清除失敗不會讓程式中止：錯誤都變成該項目的結果。
- 真正的清除一定要有明確的確認：CLI 是 `--execute` 加上輸入 `yes`（或 `--yes`），Desktop 是 Review 畫面的確認按鈕。

## 執行前重新驗證

掃描與清除之間檔案可能已經變了，執行前逐項確認，依這個順序：

1. 風險不是 Protected。
2. 處理方式是 `MoveToTrash`。
3. 路徑的字面檢查：是絕對路徑、不含 `..`、不是 `allowed_root` 本身或它的祖先、不在 denylist。
4. 位置檢查：項目的 parent 解析 symlink 後的真實位置必須在 `allowed_root` 的真實位置底下，並對真實位置再查兩次 denylist：一次用「真實 parent + 路徑裡寫的最後一段」，一次用「真實 parent + 項目在磁碟上的名稱」。這一步擋掉 parent 被換成指向別處的 symlink，也擋掉最後一段用另一種寫法指到受保護資料夾的路徑。
5. Identity 檢查：項目還在、device ID 與 inode 和掃描時相同、類型（檔案、目錄、symlink）和掃描時相同。掃描時沒有記到 identity 的項目直接跳過。

任何一項不符就跳過該項目（`Skipped`）並回報原因。

Denylist 寫死在程式裡，規則、使用者規則檔與 plan 都無法覆蓋：

| 範圍 | 路徑 |
|---|---|
| 完全相符 | `/`、`/Users`、home 本身、`~/Library` |
| 本身與底下所有內容 | `/System`、`/usr`、`/bin`、`/sbin`、`/Applications`、`~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` |

Home 同時以傳入的路徑與解析 symlink 後的路徑比對。

Denylist 的每一次比對（完全相符與 prefix、系統路徑與 home 路徑、字面檢查與位置檢查）都不分大小寫：路徑的每一段先轉成小寫再比。macOS 的 volume 預設不分大小寫，`~/documents` 與 `~/Documents` 是同一個資料夾。在區分大小寫的 volume 上，只有大小寫不同的另一個資料夾也會被拒絕。`allowed_root` 本身與祖先的檢查同樣不分大小寫。

項目在磁碟上的名稱不取自 plan 裡的路徑：讀取真實 parent 的目錄內容，找出 device ID 與 inode 和項目相同的那一筆（比對時不跟隨 symlink），用它的名稱。檔案系統視為相同、但轉小寫後不同的寫法（Unicode 正規化形式不同、`ſ` 與 `s`）因此也會比對到 denylist。同一個目錄裡有多個名稱指向同一個 inode（hard link）時，每個名稱都要通過 denylist。找不到名稱（目錄無法讀取、項目是 mount point、項目在檢查途中被移走）就跳過該項目並回報原因；項目已經不存在時回報它不存在。

重新驗證與移到垃圾桶都是以路徑操作，兩者之間仍有一段很短的時間差。

### 用存檔的掃描結果清除

兩個 client 都可以用先前留下的掃描存檔（scan cache，見 [architecture.md](architecture.md)）直接清除，不強制先重掃：Desktop 啟動時載入存檔，CLI 用 `--saved-scan`。這件事安全與否完全靠上面的重新驗證：存檔裡的 identity 與類型就是掃描當時記下的，`execute` 逐項拿它們與磁碟現況比對，掃描後被刪掉、被換掉或變成 symlink 的項目會被跳過，存檔多舊都一樣。存檔過期只會讓更多項目被跳過、容量數字不準，不會讓清除範圍變大。

- 資料來自存檔時，client 顯示掃描時間（Desktop 在 Review 畫面，CLI 在輸出裡）。
- 真正清除（非 dry run）後刪除該根目錄的存檔；dry run 不刪。這確保下次不會拿清除前的資料出來用。
- 存檔刪除失敗只顯示訊息；留下來的舊存檔下次仍會經過同樣的重新驗證。
- Desktop 在一次真正的清除後把這次掃描視為過期，必須重掃才能再清。

## 部分失敗

清除不是 transaction。部分項目失敗時：

- 成功的項目保留結果。
- 失敗的項目記錄原因。
- 每個項目的結果分開回報；CLI 在有項目失敗時以非零結束。

## 回報結果

移到垃圾桶不釋放空間，要清空垃圾桶才會。真正執行後，兩個 client 都分開顯示：

- 選取的項目與容量（CLI）
- 已移到垃圾桶的項目數與容量
- 跳過、失敗、未執行的項目數，以及每個項目的原因
- 觀測到的可用空間變化（清除前後各取一次磁碟的 available bytes）
- 一句說明：清空垃圾桶前空間不會釋放

可用空間的變化會受其他程式與 snapshot 影響，輸出裡明講它只是觀測值，不是保證。

## 清除紀錄

每次執行寫入 SQLite，每個項目一筆：plan id、時間、是否 dry run、路徑、處理方式、容量、結果、原因。Dry run 也會記錄。

資料庫在 `~/Library/Application Support/shift-out/history.db`，CLI 與 Desktop 共用；CLI 可用 `--db` 指到別處。Desktop 的 History 畫面與 CLI 的 `history` 指令讀這份資料。

## 測試

會刪東西的自動化測試只在 tempfile 建立的隔離目錄內執行，cleaner 的測試用假的 `Platform`，不碰真的垃圾桶。唯一的例外是 `platform` 的測試，它把 tempfile 內的測試檔移進真的垃圾桶。

測試涵蓋的情境：

- 項目在 plan 建立後被刪除、被同路徑的新檔案取代、類型改變
- 目錄被換成指向範圍外的 symlink；parent 被換成指向範圍外的 symlink
- 含 `..` 的路徑、相對路徑
- 清除範圍超出掃描根目錄；掃描根目錄本身與它的祖先
- Protected 項目
- Denylist 的每一條，包含經過 symlink 的寫法
- Denylist 裡的每個 home 資料夾與 home 本身換成另一種大小寫（最後一段、中間任何一段）；系統路徑的各種大小寫；檔案系統視為相同但轉小寫後不同的寫法
- 不在 denylist 的項目用另一種大小寫的路徑仍會被移到垃圾桶
- 磁碟上的名稱讀不到的項目被跳過
- 沒有 identity 的項目
- 父子目錄重疊選取
- 一個項目失敗不影響其他項目
- 路徑不是合法 UTF-8 的項目不被移走，名字是它 percent-encoding 結果的檔案不受影響
- `InspectOnly`、`ManagedOperation`、`PermanentDelete` 不被執行
- 帶有未知欄位（例如指令）的規則檔被拒絕
- 用存檔的掃描結果清除時，掃描後被替換的項目被跳過
- 選取規則的每一條：Protected 與非 `MoveToTrash` 的項目在所有選項都開啟時仍選不到、`not_regenerable` 沒有明確同意時選不到、High 只在被要求時選到並被標記、三種篩選條件的 AND 組合、不存在的規則 id 報錯
