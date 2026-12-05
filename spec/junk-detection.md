# Junk Detection

作業系統沒有「垃圾檔案」的定義，所以這裡自己定規則。規則只產生候選項目，不直接授權清除；清除一律經過 [cleanup.md](cleanup.md) 的流程。

## 基本原則

- 不得只憑檔名、大小、副檔名或修改時間就判定可以刪除。
- 每個候選項目都要回答四個問題：
  1. 為什麼被辨識出來？
  2. 是哪個 App 或工具產生的？
  3. 刪掉後能不能重建？
  4. 刪掉會有什麼影響？
- 大型檔案、久未修改的檔案、重複檔案只列入檢查清單，預設不勾選。

## System Data 清除目標

`rules/` 目前的內容（`macos.toml` 15 條、`developer.toml` 28 條）。第一欄是 rule id。「處理方式」的 Trash = `move_to_trash`，Managed = `managed`（括號內是 managed action），Inspect = `inspect_only`。

※ = 路徑沒有在實機上驗證過。

### macOS（`rules/macos.toml`）

| Rule | 位置 | 風險 | 處理方式 |
|---|---|---|---|
| `app-caches` | `~/Library/Caches` 的每個子項目（排除 `com.apple.*` 與下表另有規則的 `pnpm`、`Homebrew`、`go-build`、`Yarn`、`CocoaPods`） | Low | Trash |
| `sandboxed-app-caches` | `~/Library/Containers/<app>/Data/Library/Caches`（排除 `com.apple.*`） | Low | Trash |
| `app-support-cache`、`app-support-code-cache`、`app-support-gpu-cache`、`app-support-cached-data`、`app-support-service-worker-cache` | `~/Library/Application Support/<app>/` 底下的 `Cache`、`Code Cache`、`GPUCache`、`CachedData`、`Service Worker/CacheStorage` | Low | Trash |
| `spotify-cache` | `~/Library/Caches/com.spotify.client` | Medium | Trash |
| `ios-software-updates` ※ | `~/Library/iTunes/iPhone Software Updates` | Low | Trash |
| `user-logs` | `~/Library/Logs` 的每個子項目（排除 `CoreSimulator`） | Medium | Trash |
| `system-logs` | `/Library/Logs` 的每個子項目 | Medium | Trash |
| `user-trash` | `~/.Trash` | Low | Managed（`empty_trash`） |
| `ios-device-backups` | `~/Library/Application Support/MobileSync/Backup` | High | Inspect |
| `vm-swap-sleepimage` | `/private/var/vm` | Protected | Inspect |
| `system-temp-folders` | `/private/var/folders` | Protected | Inspect |

### Developer（`rules/developer.toml`）

| Rule | 位置 | 風險 | 處理方式 |
|---|---|---|---|
| `xcode-derived-data` ※ | `~/Library/Developer/Xcode/DerivedData` | Medium | Trash |
| `xcode-ios-device-support` ※ | `~/Library/Developer/Xcode/iOS DeviceSupport` | Medium | Trash |
| `xcode-ios-device-logs` ※ | `~/Library/Developer/Xcode/iOS Device Logs` | Medium | Trash |
| `xcode-archives` ※ | `~/Library/Developer/Xcode/Archives` | High | Inspect |
| `core-simulator` | `~/Library/Developer/CoreSimulator/Devices` | Medium | Managed（`simctl_delete_unavailable`） |
| `core-simulator-caches` | `~/Library/Developer/CoreSimulator/Caches` | Low | Trash |
| `core-simulator-logs` | `~/Library/Logs/CoreSimulator` | Low | Trash |
| `docker-desktop-data` | `~/Library/Containers/com.docker.docker` | Medium | Managed（`docker_prune`） |
| `pnpm-store`、`pnpm-store-xdg` | `~/Library/pnpm/store`、`~/.local/share/pnpm/store` | Medium | Managed（`pnpm_store_prune`） |
| `pnpm-cache` | `~/Library/Caches/pnpm` | Low | Trash |
| `npm-cache` | `~/.npm/_cacache` | Medium | Managed（`npm_cache_clean`） |
| `bun-install-cache` | `~/.bun/install/cache` | Medium | Trash |
| `yarn-cache` ※ | `~/Library/Caches/Yarn` | Low | Trash |
| `cargo-registry` | `~/.cargo/registry` | Medium | Trash |
| `pip-cache` | `~/Library/Caches/pip` | Medium | Trash |
| `poetry-virtualenvs` ※ | `~/Library/Caches/pypoetry/virtualenvs` | High | Inspect |
| `playwright-browsers` | `~/Library/Caches/ms-playwright` | Medium | Trash |
| `homebrew-cache` | `~/Library/Caches/Homebrew` | Low | Trash |
| `go-build-cache` | `~/Library/Caches/go-build` | Low | Trash |
| `go-module-cache` | `~/go/pkg/mod` | Medium | Trash |
| `cocoapods-cache` ※ | `~/Library/Caches/CocoaPods` | Low | Trash |
| `gradle-caches` ※ | `~/.gradle/caches` | Medium | Trash |
| `maven-repository` ※ | `~/.m2/repository` | Medium | Trash |
| `huggingface-cache` | `~/.cache/huggingface` | Medium | Trash |
| `ollama-models` | `~/.ollama/models` | High | Inspect |
| `android-avd` ※ | `~/.android/avd` | High | Inspect |
| `android-cache` ※ | `~/.android/cache` | Low | Trash |

## 規則格式

規則用 TOML 宣告，放在 `rules/`，不寫死在 Rust 裡。內建規則在編譯時嵌進 binary。未知欄位一律是載入錯誤。

比對條件只有兩種，必須擇一：

- `path`：一個固定路徑，`~` 會展開。
- `children_of`：指定目錄的每個直接子項目各自成為一個候選項目（例：`~/Library/Caches` 底下每個 App 的資料夾）。

`children_of` 有兩個選用的修飾欄位：

- `exclude`：不產生候選項目的子項目名稱。完全相符，或以一個 `*` 結尾表示 prefix（`com.apple.*`）。
- `subpath`：候選項目改成 `<子項目>/<subpath>`，存在才算命中。只往下看這一層固定的相對路徑。

```toml
[[rules]]
id = "app-caches"
name = "App Caches"
category = "cache"
enabled = true

[rules.match]
children_of = "~/Library/Caches"
exclude = ["com.apple.*", "pnpm", "Homebrew", "go-build", "Yarn", "CocoaPods"]

[rules.assessment]
risk = "low"
regenerability = "regenerable"
reason = "Per-app cache folder in ~/Library/Caches"
side_effect = "Quit the app first; it rebuilds its cache on next launch, which may be slower"

[rules.cleanup]
strategy = "move_to_trash"
requires_confirmation = true
```

```toml
[[rules]]
id = "sandboxed-app-caches"
name = "Sandboxed App Caches"
category = "cache"
enabled = true

[rules.match]
children_of = "~/Library/Containers"
subpath = "Data/Library/Caches"
exclude = ["com.apple.*"]

[rules.assessment]
risk = "low"
regenerability = "regenerable"
reason = "Cache folder inside a sandboxed app's container"
side_effect = "Quit the app first; it rebuilds its cache on next launch"

[rules.cleanup]
strategy = "move_to_trash"
requires_confirmation = true
```

```toml
[[rules]]
id = "xcode-derived-data"
name = "Xcode Derived Data"
category = "developer"
enabled = true

[rules.match]
path = "~/Library/Developer/Xcode/DerivedData"

[rules.assessment]
risk = "medium"
regenerability = "regenerable"
reason = "Xcode build intermediates and indexes"
side_effect = "Next build and indexing will be slower"

[rules.cleanup]
strategy = "move_to_trash"
requires_confirmation = true
```

規則檔只能宣告比對條件與評估結果，不能帶 shell 指令。需要呼叫外部工具的清理由程式內建的 managed action 處理，規則只能指名用哪一個（`strategy = "managed"` 加 `managed_action`）。

載入時拒絕的比對目標（`path` 與 `children_of` 都適用）：

- `/`、home 本身（`~`）
- `~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` 與其底下的任何路徑
- `children_of = "~/Library"`（範圍太大）
- 含 `..` 的路徑；不以 `~/` 或 `/` 開頭的路徑

## 候選項目

```rust
pub struct JunkCandidate {
    pub node_id: NodeId,
    pub path: PathBuf,
    pub rule_id: RuleId,
    pub rule_name: String,
    pub category: JunkCategory,
    pub risk: RiskLevel,
    pub reasons: Vec<String>,
    pub side_effect: String,
    pub regenerability: Regenerability,
    pub estimated_reclaimable_bytes: Option<u64>,
    pub cleanup_strategy: CleanupStrategy,
}

pub enum RiskLevel { Low, Medium, High, Protected }

pub enum Regenerability {
    Regenerable,
    ConditionallyRegenerable,
    NotRegenerable,
    Unknown,
}

pub enum CleanupStrategy {
    MoveToTrash,
    PermanentDelete,
    ManagedOperation(ManagedAction),
    InspectOnly,
}
```

`reasons` 保留所有命中規則的理由；其餘欄位來自勝出的那條規則。`estimated_reclaimable_bytes` 目前填該節點的 allocated size。

## 風險分級

| 等級 | 適用對象 | 行為 |
|---|---|---|
| Low | 可重建的快取 | 可勾選清除，仍需確認 |
| Medium | 清掉會影響開發或 App 狀態，或無法重建：紀錄檔、DerivedData、套件管理器全域快取 | 逐項確認 |
| High | 使用者文件、資料庫、備份、用途不明的檔案 | 只提示，不提供清除 |
| Protected | 系統重要資料 | Cleanup Engine 拒絕處理 |

- 紀錄檔是 Medium：刪掉就沒了，不是可重建的東西。
- `com.apple.*` 的快取完全排除，留給 macOS 自己管。
- 預設的清除只選 Low + `MoveToTrash` + 不是 `NotRegenerable` 的項目。CLI 的 `--include-medium` 會加入 Medium 並取消可重建的條件。High 與 Protected 永遠不會被選。

目前風險完全由規則宣告，沒有依 App 是否在執行等執行期條件調整（見已知缺口）。

## 規則衝突

實作的行為：

- **同一個節點被多條規則命中**：風險最高的規則勝出；風險相同時取較不具破壞性的策略（Inspect > Managed > Trash），再相同取載入順序在前的。所有命中的理由都保留。
- **祖先與子孫同時是候選項目**：祖先勝出、子孫丟掉，容量不重複計算。例外：子孫的風險比祖先高，或子孫的策略不是 Trash 而祖先是 Trash，這時丟掉祖先、保留子孫。
- 結果中每個節點最多一個候選項目，候選項目之間不互相包含。

## Developer Inspector

把開發工具相關的候選項目集中成一個畫面，依工具分組並顯示各自佔用的容量。只列全域項目，不碰專案資料夾內的內容。畫面尚未實作；規則見上面的 Developer 表。

| 生態系 | 目標 |
|---|---|
| npm | 全域 cache |
| pnpm | store |
| Rust | Cargo registry cache |
| Python | pip cache |
| Xcode | DerivedData、simulator 資料、DeviceSupport |
| Docker | image、container、build cache |
| Playwright | browser binaries |

pnpm store、Docker 這類共享儲存空間不直接刪底層檔案，一律走工具自己的清理指令。

## 已知缺口

- 沒有「已移除 App 的殘留」規則（需要比對 bundle ID 與已安裝 App）。
- 沒有 APFS local snapshot 規則（不在檔案樹內）。
- Chromium 類的巢狀 profile（`Google/Chrome/Default/...`）比對不到：`subpath` 只從 `Application Support` 的直接子項目往下找。
- poetry 自己的快取被 High 的 `poetry-virtualenvs` 蓋掉（子孫風險較高，祖先被丟掉）。
- 沒有偵測 App 是否在執行，只有 side effect 文字提醒「先關掉 App」。
- `/Library/Logs` 的項目屬於 root，沒有管理員權限時清除會回報 Failed。
- Cargo registry、pip、Playwright 走垃圾桶，因為沒有對應的 managed action。
- Managed action 只有宣告（`docker_prune`、`simctl_delete_unavailable`、`tmutil_delete_local_snapshots`、`pnpm_store_prune`、`npm_cache_clean`、`empty_trash`），目前一個都不會執行。

## 後期項目

以下不在初期範圍，介面上保留位置：

- **重複檔案**：按需執行。先以大小分組，再做部分內容雜湊、完整 BLAKE3 雜湊。先排除 hard link。結果只供檢查。
- **大型檔案、久未修改的檔案**：只列清單，不建議清除。
