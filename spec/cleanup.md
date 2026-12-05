# Cleanup

清除是破壞性操作，安全優先於效率。

## 流程

    選取候選項目 → Cleanup Plan → Dry Run → 使用者確認
        → 重新驗證 → 執行 → 驗證結果 → 寫入清除紀錄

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

每個 `CleanupItem` 記錄建立當下的 file identity、預期路徑、類型、清除策略與風險等級。Dry Run 與實際執行是同一個 `execute`，只差 `dry_run`。`allowed_root` 是這次掃描的根目錄，範圍外的東西一律不動。

每個項目的結果是 `ItemOutcome`：`Trashed`、`WouldTrash`（dry run）、`Skipped(原因)`、`Failed(原因)`、`NotExecuted(原因)`。

## 規則

- 預設移到垃圾桶。永久刪除需要額外一次確認。
- 這一版只執行 `MoveToTrash`。`ManagedOperation`、`InspectOnly`、`PermanentDelete` 一律回報 `NotExecuted`。
- 移到垃圾桶用 NSFileManager，不會跳 Finder 的權限詢問。代價是 Finder 的「放回原處」可能無法使用，UI 不得承諾可以放回。
- 不要求 root，不做 privileged helper。
- Protected 項目一律拒絕。
- 具破壞性的操作失敗後不自動重試。
- 清除失敗不得讓程式崩潰。

## 執行前重新驗證

掃描與清除之間檔案可能已經變了，執行前逐項確認：

- 檔案還在。
- File identity（device ID + inode）沒變。
- 路徑仍在允許範圍內。
- 沒有被換成 symlink。
- 沒有命中 Protected 規則。

任何一項不符就跳過該項目並回報原因。

實作上的檢查順序：Protected → 策略 → 路徑字面檢查（絕對路徑、不含 `..`、不是 `allowed_root` 或其祖先、不在 denylist）→ parent 的 canonical 位置必須在 canonical 的 `allowed_root` 內，並對 canonical 位置再查一次 denylist → file identity 與類型和掃描時相同。掃描時沒有記到 identity 的項目直接跳過。

Denylist 寫死在程式裡，規則與 plan 都無法覆蓋：

| 範圍 | 路徑 |
|---|---|
| 完全相符 | `/`、`/Users`、home 本身、`~/Library` |
| 本身與底下所有內容 | `/System`、`/usr`、`/bin`、`/sbin`、`/Applications`、`~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` |

Home 同時以傳入的路徑與 canonical 路徑比對。

只重新檢查路徑無法完全避免 TOCTOU。之後評估改用 descriptor-relative 操作（`openat`、`fstatat`、`unlinkat`）。

### 用存檔的掃描結果清除

Desktop 可以用上一次啟動留下的掃描存檔（scan cache，見 [architecture.md](architecture.md)）直接清除，不強制先重掃。這件事安全與否完全靠上面的重新驗證：存檔裡的 identity 與類型就是掃描當時記下的，`execute` 逐項拿它們與磁碟現況比對，掃描之後被刪掉、被換掉或變成 symlink 的項目會被跳過，存檔多舊都一樣。存檔過期只會讓更多項目被跳過、容量數字不準，不會讓清除範圍變大。

- 掃描不是這次啟動做的時候，Review 畫面必須顯示掃描時間。
- 真正清除（非 dry run）之後刪除該根目錄的存檔；dry run 不刪。這是在「清除後這次掃描視為過期、必須重掃才能再清」之外多加的一條，確保下次啟動不會拿清除前的資料出來顯示。
- 存檔刪除失敗只顯示訊息；留下來的舊存檔下次仍會經過同樣的重新驗證。

## Managed cleanup

下列項目用工具自己的清理機制，不直接刪檔：

- pnpm store
- Docker
- 套件管理器快取
- Simulator 資料
- APFS local snapshot

Managed action 是程式內建的 allowlist，參數固定且明確。規則檔不能提供指令。

目前 managed action 只有列舉，尚未實作執行；這類項目在清除時回報 `NotExecuted`。

## 部分失敗

清除不是 transaction。部分項目失敗時：

- 成功的項目保留結果。
- 失敗的項目記錄原因。
- 整批不得標示為成功。

## 回報實際回收的空間

移到垃圾桶不釋放空間，要清空垃圾桶才會。既然目標是減少 System Data，清除結果必須把這件事講清楚，分開顯示：

- 選取的容量
- 已移到垃圾桶的容量
- 已永久刪除的容量
- 預估可回收容量
- 觀測到的可用空間變化

可用空間的變化會受其他程式與 snapshot 影響，只當觀測值，不當保證。

## 清除紀錄

每次執行寫入 SQLite，每個項目一筆：plan id、時間、是否 dry run、路徑、策略、容量、結果、原因。Dry run 也會記錄。

資料庫在 `~/Library/Application Support/shift-out/history.db`，CLI 與 Desktop 共用；CLI 可用 `--db` 指到別處。History 畫面與 `history` 指令讀這份資料。

## 測試

所有會刪東西的自動化測試只在 tempfile 建立的隔離目錄或專用測試 volume 內執行。必測情境：

- Symlink 替換
- Path traversal
- 刪除 Protected 路徑
- 清除範圍超出選定的根目錄
- 過期的 Cleanup Plan
- 惡意規則檔
- 清除前檔案被修改或替換
- 父子目錄重疊選取
- 用存檔的掃描結果清除時，掃描後被替換的項目
