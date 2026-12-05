# Junk Detection

作業系統沒有「垃圾檔案」的定義，所以這裡自己定規則。規則只產生候選項目，不直接授權清除；清除一律經過 [cleanup.md](cleanup.md) 的流程。

## 基本原則

- 不只憑檔名、大小、副檔名或修改時間判定可以刪除。候選項目只來自明確寫出路徑的規則。
- 每個候選項目都回答四個問題：
  1. 為什麼被辨識出來？（`reasons`）
  2. 是哪條規則、哪一類東西？（`rule_id`、`rule_name`、`category`）
  3. 刪掉後能不能重建？（`regenerability`）
  4. 刪掉會有什麼影響？（`side_effect`）
- 規則只指向 System Data 所在的位置，不指向專案資料夾與個人資料夾。

## 規則模型

規則用 TOML 宣告，放在 `rules/`，不寫死在 Rust 裡。內建規則在編譯時嵌進 binary。未知欄位一律是載入錯誤，rule id 重複也是。使用者可以用自己的規則檔調整，見「使用者規則檔」。

一條規則的欄位：

| 欄位 | 值 |
|---|---|
| `id`、`name` | 規則的識別碼與顯示名稱 |
| `category` | `cache`、`logs`、`trash`、`developer`、`app_leftover`、`backup`、`system`、`other` |
| `enabled` | false 的規則不參與辨識 |
| `match` | 比對條件，見下 |
| `assessment.risk` | `low`、`medium`、`high`、`protected` |
| `assessment.regenerability` | `regenerable`、`conditional`、`not_regenerable`、`unknown` |
| `assessment.reason`、`assessment.side_effect` | 顯示給使用者的理由與副作用 |
| `cleanup.strategy` | `remove`、`managed`、`inspect_only` |
| `cleanup.managed_action` | 只在 `strategy = "managed"` 時出現，而且必須出現 |
| `cleanup.requires_confirmation` | 布林值 |

比對條件只有兩種，必須擇一：

- `path`：一個固定路徑，`~/` 開頭的會以 home 展開。
- `children_of`：指定目錄的每個直接子項目各自成為一個候選項目（例：`~/Library/Caches` 底下每個 App 的資料夾）。

`children_of` 有兩個選用的修飾欄位：

- `exclude`：不產生候選項目的子項目名稱。完全相符，或以一個 `*` 結尾表示 prefix（`com.apple.*`）。
- `subpath`：候選項目改成 `<子項目>/<subpath>`，存在才算命中。只看這一個固定的相對路徑，不往更深處搜尋。

規則指到的路徑不在掃描結果裡時，就是沒有候選項目，不是錯誤。

```toml
[[rules]]
id = "app-caches"
name = "App Caches"
category = "cache"
enabled = true

[rules.match]
children_of = "~/Library/Caches"
exclude = ["com.apple.*", "pnpm", "Homebrew", "go-build", "Yarn", "CocoaPods", "pypoetry"]

[rules.assessment]
risk = "low"
regenerability = "regenerable"
reason = "Per-app cache folder in ~/Library/Caches"
side_effect = "Quit the app first; it rebuilds its cache on next launch, which may be slower"

[rules.cleanup]
strategy = "remove"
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
strategy = "remove"
requires_confirmation = true
```

處理方式的三個 id：

- `remove`：這個項目可以用移除它的檔案來清。移除是永久刪除還是移到垃圾桶，由執行清除時的 disposal 決定（見 [cleanup.md](cleanup.md)），規則不指定。
- `managed`：要用該工具自己的指令清，程式只列出、不執行。
- `inspect_only`：只列出給使用者看，永遠不清。

內建規則檔與使用者規則檔裡寫成 `move_to_trash` 的處理方式也會被讀成 `remove`；存檔時一律寫 `remove`。`permanent_delete` 不是處理方式，是載入錯誤，訊息指出該用 `remove`。CLI 的 `junk --json` 與 `rules --json` 輸出的 `cleanup_strategy` 是 `remove`、`inspect_only` 或 `managed:<action>`。

規則檔只能宣告比對條件與評估結果，不能帶 shell 指令。需要呼叫外部工具的清理只能指名程式內建的 managed action（`docker_prune`、`simctl_delete_unavailable`、`tmutil_delete_local_snapshots`、`pnpm_store_prune`、`npm_cache_clean`、`empty_trash`）。

載入時拒絕的比對目標（`path` 與 `children_of` 都適用）：

- `/`、home 本身（`~`）
- `~/Documents`、`~/Desktop`、`~/Downloads`、`~/Pictures`、`~/Movies`、`~/Music` 與其底下的任何路徑
- `children_of = "~/Library"`（範圍太大）
- 含 `..` 的路徑；不以 `~/` 或 `/` 開頭的路徑

上面的資料夾名稱（`Documents`、`Library` 等）不分大小寫比對，`~/documents/x` 與 `~/DOCUMENTS` 同樣被拒絕。

載入時還不知道 home 在哪裡，所以寫成絕對路徑的目標（例如 `/Users/<name>/Documents/x`）在 `detect` 展開 `~` 之後用同一份清單再檢查一次：目標落在上述位置的規則不產生任何候選項目，任何規則比對到的路徑落在 home 本身或上述個人資料夾裡時也不產生候選項目；比對不分大小寫，並同時比對寫法與解析 symlink 後的位置。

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
    pub size_on_disk_bytes: u64,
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
    Remove,
    ManagedOperation(ManagedAction),
    InspectOnly,
}
```

`reasons` 保留所有命中規則的理由；其餘欄位來自勝出的那條規則。`detect` 回傳的清單依預估容量由大到小排序。

`estimated_reclaimable_bytes` 是移除這個候選項目預估能釋放的容量，由 `detector::reclaimable_estimates(tree, nodes)` 算出（`detect` 在決定留下哪些候選項目之後呼叫它）：

- 該節點的 allocated size，扣掉「在候選項目之外還有 hard link」的檔案。
- 有多個 hard link 的檔案只有在所有 link 都在這個候選項目裡面時才計入。有一個 link 在別處（樹裡的其他位置，或掃描範圍之外）就算 0：移除候選項目之後檔案還在，空間不會釋放。判斷依據是 `FileTree::hard_links` 裡的 link 數與名稱，不論樹把這個檔案的容量算在哪個名稱。
- 例：package manager 的 content store 把檔案 hard link 到各個專案的資料夾。Store 這個候選項目的預估容量只含沒有被任何專案連結的檔案，可能遠小於它在檔案樹上顯示的大小。
- 每個候選項目各自判斷，不考慮一起被選取的其他候選項目，所以多個項目的預估加總只會偏低。
- 不偵測 APFS clone 與 snapshot，見 [architecture.md](architecture.md) 的「容量的三種定義」。

預估容量可能小於該節點的 allocated size（`scan` 與 Analyzer 顯示的是後者）。篩選（`--min-size`）、排序、清除計畫的 `CleanupItem.bytes` 與清除結果的統計都用預估容量。

一個候選項目因此有兩個數字，都由 core 提供，client 不自己計算：預估可回收容量（`app::reclaimable_bytes`）與磁碟上的大小（`size_on_disk_bytes`，該節點的 allocated size，`app::size_on_disk_bytes`）。兩者的差是 `app::shared_bytes`：有 hard link 在候選項目之外、移除後仍留在磁碟上的部分；預估容量未知時是 0。差不為 0 時 `app::shared_explanation` 給出一句兩個 client 原樣顯示的說明（「X is shared with files outside this item through hard links and stays on disk.」），X 用 `app::human_size` 格式化，兩個 client 的容量文字都來自這個函式。預估可回收容量顯示在 Desktop 候選清單的 RECLAIMABLE 欄、CLI `junk` 的 `RECLAIM` 欄與所有總計；磁碟上的大小顯示在 Desktop 詳細面板的 Size on disk、CLI 的 `on disk:` 那一行（只在兩個數字不同時出現）；`junk --json` 三個數字都有（`estimated_reclaimable_bytes`、`size_on_disk_bytes`、`shared_bytes`）。

## 風險分級

風險完全由規則宣告，使用者可以用規則檔 override。

| 等級 | 內建規則用在什麼東西 | CLI `clean` | Desktop |
|---|---|---|---|
| Low | 可重建的快取 | 預設選取 | 可勾選，預設勾選 |
| Medium | 清掉會影響開發或 App 狀態的東西，以及無法重建的紀錄檔：DerivedData、套件管理器的全域快取、紀錄檔 | `--risk` 包含 `medium` 才選取 | 可勾選，預設不勾選 |
| High | 備份、archive、模型、虛擬裝置這類可能無法重建或重建代價很高的資料 | `--risk` 包含 `high` 才選取，並顯示警告 | 可勾選，預設不勾選；Review 畫面與確認對話框顯示警告 |
| Protected | 系統重要資料（swap、系統暫存資料夾） | 永遠不選 | 不能勾選 |

風險之外還有兩個條件決定一個候選項目能不能被清：

- **處理方式**：兩個 client 都只會選 `remove` 的項目。`managed`、`inspect_only` 的項目會列出來，但不會被選取，Cleanup Engine 也不執行它們（見 [cleanup.md](cleanup.md)）。內建的 High 規則全部是 `remove`，所以都可以被選取與清除；內建規則裡只有兩條 Protected 規則是 `inspect_only`。
- **可否重建**：`not_regenerable` 的項目預設選不到。CLI 的 `clean` 加上 `--include-not-regenerable` 才會選，輸出會警告並逐一列出；Desktop 開啟「Include items that cannot be regenerated」開關後才能勾選，不會預設勾選，Review 畫面與確認對話框會寫出數量。內建的 High 規則裡，`ios-device-backups`、`xcode-archives`、`android-avd` 是 `not_regenerable`，要同時要求 High 並開啟這個選項才選得到；`poetry-virtualenvs`、`ollama-models`、`lmstudio-models` 是 `conditional`，要求 High 就選得到。

Protected 的項目不論從哪裡來，Cleanup Engine 一律拒絕。

## 規則衝突

- **同一個節點被多條規則命中**：風險最高的規則勝出；風險相同時取較不具破壞性的處理方式（Inspect > Managed > Remove），再相同取載入順序在前的。所有命中的理由都保留。
- **祖先與子孫同時是候選項目**：祖先勝出、子孫丟掉，容量不重複計算。例外：子孫的風險比祖先高，或子孫的處理方式不是 Remove 而祖先是 Remove，這時丟掉祖先、保留子孫。
- 結果中每個節點最多一個候選項目，候選項目之間不互相包含。

例外那條會讓祖先整筆消失，連帶它底下可以清的部分也不列出。內建規則用 `exclude` 避開這個情況，不讓 Low 的祖先與風險較高的子孫同時成為候選項目：`app-caches` 排除 `pypoetry`，改由 `poetry-cache` 把 `~/Library/Caches/pypoetry` 底下除了 `virtualenvs` 以外的子項目（`cache`、`artifacts`）各自列為 Low 的 Remove 項目，`virtualenvs` 則是 High 的 `poetry-virtualenvs`。`pypoetry` 本身不是候選項目，所以沒有任何 Low 的項目包含 `virtualenvs`，只有要求 High 才會選到它。

## 內建規則

`rules/` 的內容：`macos.toml` 15 條、`developer.toml` 33 條，共 48 條，全部是 `enabled = true`、`requires_confirmation = true`。下表依檔案內的順序，也就是載入順序（`macos.toml` 先）。

欄位說明：「風險」是規則原本的風險；「可否重建」是 `regenerability` 的值；「處理方式」的 Remove 是 `remove`，Managed 是 `managed`（括號內是 managed action），Inspect 是 `inspect_only`。

### macOS（`rules/macos.toml`）

| Rule id | 名稱 | 類別 | 位置 | 風險 | 可否重建 | 處理方式 |
|---|---|---|---|---|---|---|
| `app-caches` | App Caches | `cache` | `~/Library/Caches` 的每個直接子項目（排除 `com.apple.*`、`pnpm`、`Homebrew`、`go-build`、`Yarn`、`CocoaPods`、`pypoetry`） | Low | `regenerable` | Remove |
| `user-logs` | User Logs | `logs` | `~/Library/Logs` 的每個直接子項目（排除 `com.apple.*`、`CoreSimulator`） | Medium | `not_regenerable` | Remove |
| `system-logs` | System-wide Logs | `logs` | `/Library/Logs` 的每個直接子項目（排除 `com.apple.*`） | Medium | `not_regenerable` | Remove |
| `user-trash` | Trash | `trash` | `~/.Trash` | Low | `not_regenerable` | Managed（`empty_trash`） |
| `ios-device-backups` | iOS Device Backups | `backup` | `~/Library/Application Support/MobileSync/Backup` | High | `not_regenerable` | Remove |
| `vm-swap-sleepimage` | Swap and Sleep Image | `system` | `/private/var/vm` | Protected | `regenerable` | Inspect |
| `system-temp-folders` | System Temporary Folders | `system` | `/private/var/folders` | Protected | `conditional` | Inspect |
| `spotify-cache` | Spotify Cache | `cache` | `~/Library/Caches/com.spotify.client` | Medium | `conditional` | Remove |
| `sandboxed-app-caches` | Sandboxed App Caches | `cache` | `~/Library/Containers/<子項目>/Data/Library/Caches`（排除 `com.apple.*`） | Low | `regenerable` | Remove |
| `app-support-cache` | App Web Cache | `cache` | `~/Library/Application Support/<子項目>/Cache` | Low | `regenerable` | Remove |
| `app-support-code-cache` | App Code Cache | `cache` | `~/Library/Application Support/<子項目>/Code Cache` | Low | `regenerable` | Remove |
| `app-support-gpu-cache` | App GPU Cache | `cache` | `~/Library/Application Support/<子項目>/GPUCache` | Low | `regenerable` | Remove |
| `app-support-cached-data` | App Cached Data | `cache` | `~/Library/Application Support/<子項目>/CachedData` | Low | `regenerable` | Remove |
| `app-support-service-worker-cache` | App Service Worker Cache | `cache` | `~/Library/Application Support/<子項目>/Service Worker/CacheStorage` | Low | `regenerable` | Remove |
| `ios-software-updates` | iOS Software Update Installers | `cache` | `~/Library/iTunes/iPhone Software Updates` | Low | `regenerable` | Remove |

### Developer（`rules/developer.toml`）

| Rule id | 名稱 | 類別 | 位置 | 風險 | 可否重建 | 處理方式 |
|---|---|---|---|---|---|---|
| `xcode-derived-data` | Xcode Derived Data | `developer` | `~/Library/Developer/Xcode/DerivedData` | Medium | `regenerable` | Remove |
| `xcode-ios-device-support` | Xcode iOS Device Support | `developer` | `~/Library/Developer/Xcode/iOS DeviceSupport` | Medium | `regenerable` | Remove |
| `xcode-archives` | Xcode Archives | `developer` | `~/Library/Developer/Xcode/Archives` | High | `not_regenerable` | Remove |
| `core-simulator` | Simulator Data | `developer` | `~/Library/Developer/CoreSimulator/Devices` | Medium | `conditional` | Managed（`simctl_delete_unavailable`） |
| `docker-desktop-data` | Docker Desktop Data | `developer` | `~/Library/Containers/com.docker.docker` | Medium | `conditional` | Managed（`docker_prune`） |
| `pnpm-store` | pnpm Store | `developer` | `~/Library/pnpm/store` | Medium | `regenerable` | Managed（`pnpm_store_prune`） |
| `pnpm-store-xdg` | pnpm Store (XDG location) | `developer` | `~/.local/share/pnpm/store` | Medium | `regenerable` | Managed（`pnpm_store_prune`） |
| `npm-cache` | npm Cache | `developer` | `~/.npm/_cacache` | Medium | `regenerable` | Managed（`npm_cache_clean`） |
| `cargo-registry` | Cargo Registry Cache | `developer` | `~/.cargo/registry` | Medium | `regenerable` | Remove |
| `pip-cache` | pip Cache | `developer` | `~/Library/Caches/pip` | Medium | `regenerable` | Remove |
| `playwright-browsers` | Playwright Browsers | `developer` | `~/Library/Caches/ms-playwright` | Medium | `regenerable` | Remove |
| `core-simulator-caches` | Simulator Caches | `developer` | `~/Library/Developer/CoreSimulator/Caches` | Low | `regenerable` | Remove |
| `core-simulator-logs` | Simulator Logs | `logs` | `~/Library/Logs/CoreSimulator` | Low | `regenerable` | Remove |
| `xcode-ios-device-logs` | Xcode iOS Device Logs | `developer` | `~/Library/Developer/Xcode/iOS Device Logs` | Medium | `not_regenerable` | Remove |
| `pnpm-cache` | pnpm Metadata Cache | `developer` | `~/Library/Caches/pnpm` | Low | `regenerable` | Remove |
| `poetry-virtualenvs` | Poetry Virtualenvs | `developer` | `~/Library/Caches/pypoetry/virtualenvs` | High | `conditional` | Remove |
| `poetry-cache` | Poetry Cache | `developer` | `~/Library/Caches/pypoetry` 的每個直接子項目（排除 `virtualenvs`） | Low | `regenerable` | Remove |
| `homebrew-cache` | Homebrew Downloads | `developer` | `~/Library/Caches/Homebrew` | Low | `regenerable` | Remove |
| `go-build-cache` | Go Build Cache | `developer` | `~/Library/Caches/go-build` | Low | `regenerable` | Remove |
| `yarn-cache` | Yarn Cache | `developer` | `~/Library/Caches/Yarn` | Low | `regenerable` | Remove |
| `cocoapods-cache` | CocoaPods Cache | `developer` | `~/Library/Caches/CocoaPods` | Low | `regenerable` | Remove |
| `go-module-cache` | Go Module Cache | `developer` | `~/go/pkg/mod` | Medium | `regenerable` | Remove |
| `gradle-caches` | Gradle Caches | `developer` | `~/.gradle/caches` | Medium | `regenerable` | Remove |
| `maven-repository` | Maven Local Repository | `developer` | `~/.m2/repository` | Medium | `conditional` | Remove |
| `bun-install-cache` | Bun Install Cache | `developer` | `~/.bun/install/cache` | Medium | `regenerable` | Remove |
| `huggingface-cache` | Hugging Face Cache | `developer` | `~/.cache/huggingface` | Medium | `regenerable` | Remove |
| `ollama-models` | Ollama Models | `developer` | `~/.ollama/models` | High | `conditional` | Remove |
| `android-avd` | Android Virtual Devices | `developer` | `~/.android/avd` | High | `not_regenerable` | Remove |
| `android-cache` | Android SDK Cache | `developer` | `~/.android/cache` | Low | `regenerable` | Remove |
| `npm-npx-cache` | npx Cache | `developer` | `~/.npm/_npx` | Medium | `regenerable` | Remove |
| `uv-cache` | uv Cache | `developer` | `~/.cache/uv` | Medium | `regenerable` | Remove |
| `puppeteer-browsers` | Puppeteer Browsers | `developer` | `~/.cache/puppeteer` | Medium | `regenerable` | Remove |
| `lmstudio-models` | LM Studio Models | `developer` | `~/.lmstudio/models` | High | `conditional` | Remove |

## 使用者規則檔（`rules.local.toml`）

使用者自己的本機設定，定位類似 `.env.local`：內容優先於內建規則，兩個 client 在辨識前都先載入。Core 的介面是 `UserRules`（讀寫檔案）與 `RuleSet::with_user`（套用到規則集）；ignore 跟著 `RuleSet` 走，`detect(tree, rules, home)` 不另外收參數。

預設路徑：`~/Library/Application Support/shift-out/rules.local.toml`（`UserRules::default_path(home)`）。檔案不存在等同空的設定。

```toml
# 改內建規則的風險（用 rule id 指定）
[[override]]
rule = "pnpm-cache"
risk = "high"          # low | medium | high | protected

# 這個路徑與它底下的東西永遠不列為候選項目
[[ignore]]
path = "~/Library/Caches/JetBrains"

# 額外規則，格式與 rules/*.toml 的一條規則完全相同（table 名稱是單數的 rule）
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

未知欄位一律是載入錯誤（與內建規則相同），所以任何欄位都帶不了指令。

### 載入

- 檔案不存在：空的設定，不是錯誤。
- 檔案讀不到、TOML 語法錯、未知欄位、不合法的值：`UserRules::load` 回傳錯誤，絕不當成空的設定。兩個 client 都 fail closed：載入失敗就不做辨識與清除，把錯誤顯示給使用者。
- 同一個 rule id 出現兩個 `[[override]]` 是載入錯誤。
- `[[ignore]]` 的 `path` 必須是絕對路徑或以 `~/` 開頭，不得含 `..`。
- `[[rule]]` 在載入時就跑一次與內建規則相同的檢查。

### Override

- 規則的有效風險變成指定的值，可以調高也可以調低；候選項目帶的是有效風險，並多一行理由 `Risk set to <等級> in rules.local.toml`（只在有效風險與規則原本的風險不同時出現）。
- 只改風險，不改處理方式：把 `inspect_only` 的規則調成 Low，它仍然是 `inspect_only`。
- 原本風險是 Protected 的內建規則不能被 override（不論改成什麼）：`with_user` 回傳錯誤並指出是哪條規則。把其他規則調成 Protected 是允許的。
- 指到不存在的 rule id 不是錯誤（rule id 可能隨版本改變）：`with_user` 回傳一則警告，該 override 不生效，存檔時保留。
- 調整後的風險照常參與規則衝突的判定。
- `RuleSet::list()` 列出每條規則的原本風險（`default_risk`）、有效風險（`risk`）與是否為使用者自訂（`user_defined`）。

### 額外規則

- 與內建規則走完全相同的檢查，拒絕的比對目標也相同（見「規則模型」）。
- id 與內建規則相同，或額外規則之間 id 重複，都是錯誤（前者由 `with_user` 回報，因為 `load` 不知道內建規則有哪些）。
- 排在內建規則後面，照常參與規則衝突的判定。
- 處理方式同樣只能從既有的幾種裡選；實際能執行什麼仍由 Cleanup Engine 決定。

### Ignore

- 在辨識與規則衝突處理完才套用，丟掉下列候選項目：路徑就是 ignore 的路徑、在它底下、或是它的**祖先**（清掉祖先會連 ignore 的路徑一起清掉）。同層的其他項目不受影響。
- `~/` 以傳給 `detect` 的 `home` 展開。
- 比對只會往「多擋」的方向放寬：同一個位置的不同寫法都算命中，絕不會因此少擋。ignore 的路徑與候選項目的路徑各取兩種寫法，任一組合符合上面的關係就丟掉該候選項目：
  - **字面的寫法**：路徑原本的文字。
  - **解析後的寫法**：把路徑中實際存在於磁碟上的最深一段解析成真實位置（解開 symlink，並換成磁碟上實際的大小寫與 Unicode 寫法），其餘不存在的部分照原文接在後面。整個路徑都不存在時就等於字面的寫法。
- 兩種寫法都逐段比對，而且不分大小寫（每一段先轉成 Unicode 小寫）。macOS 的磁碟預設不分大小寫，所以 `~/library/caches/jetbrains` 與 `~/Library/Caches/JetBrains` 是同一個 ignore。在區分大小寫的磁碟上，這會讓只差大小寫的另一個資料夾也被擋掉。
- 字面的比對不做 Unicode 正規化（NFC 與 NFD 的文字視為不同）；路徑存在於磁碟上時，解析後的寫法會是磁碟上的那一種，所以兩種正規化形式仍然會對上。
- 透過 symlink 的另一種寫法（例如掃描的 home 是 symlink，ignore 寫的是真實路徑，或反過來）會對上；祖先那條規則在不分大小寫與 symlink 兩種情況下都成立。
- ignore 的路徑不需要存在於掃描結果裡，也不需要存在於磁碟上。
- 因為在衝突處理完才套用，ignore 只會讓候選項目變少：因為祖先勝出而被丟掉的子孫，不會因為祖先被 ignore 而重新出現。

### 存檔

- `UserRules::save` 會建立上層目錄，先寫到同目錄的暫存檔再 rename。
- `save` 後再 `load` 會得到相同的資料。檔案是從資料重新產生的，手動編輯時寫的註解與排版在 `save` 後會消失。

### 界線

使用者規則檔只影響 detector。Cleanup Engine 寫死的 denylist 與執行前的重新驗證不受它影響（見 [cleanup.md](cleanup.md)）。
