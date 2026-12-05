# Technical Design Proposal — Rust Native Disk Inspector

| Metadata | Description |
|---|---|
| Project Name | Disk Inspector (Working Title) |
| Status | Draft |
| Version | 0.1.0 |
| Target Platform | macOS |
| Language | Rust |
| UI Framework | GPUI |
| Architecture | Modular Monolith |
| Distribution | Native Desktop Application |

## 1. Overview

### 1.1 Background

現有的磁碟清理工具大致可以分為兩類：

- Disk Analyzer：例如 DaisyDisk，透過檔案系統掃描與視覺化，協助使用者理解磁碟空間分布。
- Junk Cleaner：透過預先定義的規則辨識快取、暫存檔、應用程式殘留與其他可能不再需要的檔案。

前者提供較高的資訊透明度，但使用者需要自行判斷檔案是否可以刪除；後者降低操作成本，但辨識依據與清除風險不一定足夠透明。

本專案希望整合兩者，建立一個以 Rust 為核心的原生桌面應用程式，提供高效能的磁碟分析、可解釋的垃圾檔案辨識，以及安全的空間回收機制。

### 1.2 Objectives

- 使用 Rust 建立完整的應用程式與核心運算邏輯。
- 使用 GPUI 建立 GPU 加速的原生桌面介面。
- 提供快速且低記憶體成本的檔案系統掃描能力。
- 提供類似 DaisyDisk 的互動式磁碟空間視覺化。
- 建立可擴充、可解釋的垃圾檔案辨識引擎。
- 提供具有風險評估與安全驗證的檔案清除機制。
- 支援軟體開發環境中特有的儲存空間分析。
- 保持核心邏輯與 UI Framework 解耦。

### 1.3 Non-Goals

以下功能不屬於初期 MVP 範圍：

- Windows 與 Linux 完整支援。
- 系統效能加速或 RAM Cleaner。
- 防毒軟體與惡意程式偵測。
- AI-based Junk Classification。
- 背景常駐與自動清除。
- 雲端同步與使用者帳號系統。
- 完整的應用程式解除安裝工具。
- 保證精確計算所有 APFS 共享區塊的可回收容量。

## 2. Design Principles

### 2.1 Rust Native

整個應用程式以 Rust 開發，不依賴：

- Electron
- WebView
- Node.js Runtime
- JavaScript Frontend
- 獨立的 HTTP Backend Service

UI 與核心引擎在同一個應用程式程序中運作，透過 Rust 型別、事件與非同步任務進行溝通。

必要時允許透過 FFI 呼叫 macOS 原生 API。

### 2.2 Safety First

檔案清除屬於具破壞性的操作，因此資料安全優先於清除效率。

系統不得僅根據檔案名稱、大小、副檔名或最後修改時間，自動判斷檔案可以安全刪除。

### 2.3 Explainable Detection

每個垃圾檔案候選項目必須提供：

- Detection reason
- Matched rule
- File ownership or associated application
- Risk level
- Regenerability
- Potential side effects
- Estimated reclaimable size

使用者應能理解系統為什麼建議清除該項目。

### 2.4 Local First

所有檔案掃描、辨識、分析與清除操作皆在本機執行。

預設不傳送檔案路徑、檔案內容、掃描結果或使用者行為至外部服務。

### 2.5 Scan Once, Analyze Multiple Times

磁碟分析與垃圾檔案辨識共用同一份檔案系統掃描結果。

避免不同功能重複走訪相同目錄，降低磁碟 I/O 與 CPU 使用量。

需要讀取檔案內容的功能，例如重複檔案偵測，則獨立按需執行。

## 3. Functional Requirements

### 3.1 Disk Analyzer

- 掃描指定磁碟或目錄。
- 建立階層式檔案樹。
- 計算檔案與目錄容量。
- 顯示邏輯大小與配置空間。
- 提供 Sunburst Chart。
- 支援目錄 Drill-down Navigation。
- 支援依容量排序。
- 顯示掃描進度與掃描錯誤。
- 支援取消掃描。
- 支援在 Finder 中定位檔案。

### 3.2 Junk Inspector

辨識以下類型的候選項目：

| Category | Examples |
|---|---|
| Application Cache | Application-specific caches |
| System Cache | Known user-level system caches |
| Logs | Expired application logs |
| Temporary Files | Known temporary directories |
| Build Artifacts | Rust target, Next.js build output |
| Dependencies | node_modules |
| Developer Cache | pnpm, npm, Cargo, Nx |
| Application Residuals | Potential orphaned application data |
| Large Files | Files exceeding configured thresholds |
| Stale Files | Files with old modification timestamps |
| Duplicate Files | Files with identical content |

大型檔案、長期未修改的檔案及重複檔案只作為檢查候選項目，不直接視為垃圾。

### 3.3 Cleanup Engine

- 建立 Cleanup Plan。
- 顯示預估可回收容量。
- 顯示清除風險與可能影響。
- 支援 Dry Run。
- 清除前重新驗證檔案狀態。
- 預設移至垃圾桶。
- 永久刪除需要額外確認。
- 支援部分失敗與錯誤回報。
- 記錄清除歷史。
- 清除後重新取得磁碟容量。

### 3.4 Developer Inspector

針對軟體開發環境提供專門的辨識規則：

| Ecosystem | Targets |
|---|---|
| JavaScript | node_modules, npm cache |
| pnpm | Store, unused packages |
| Next.js | .next |
| Nx | Build cache |
| Rust | target, Cargo cache |
| Python | __pycache__, pip cache, virtual environments |
| Xcode | DerivedData, simulator data |
| Docker | Images, containers, build cache |
| Playwright | Browser binaries |
| Git | Potentially unused worktrees |

涉及共享儲存空間或工具內部狀態的項目，應優先使用該工具提供的官方清理機制。

Git worktree、Docker volume 與 Python virtual environment 不應僅根據目錄名稱判斷為可安全刪除。

## 4. Non-Functional Requirements

### 4.1 Performance

- 掃描過程不得阻塞 UI Thread。
- 支援有界限的平行檔案系統掃描。
- 一般磁碟掃描不得讀取完整檔案內容。
- 避免重複配置與複製大型檔案樹。
- 掃描事件應批次傳遞，避免過度觸發 UI Render。
- 支援百萬筆以上的檔案索引。

### 4.2 Proposed Performance Targets

以下為初步工程目標，並非已驗證的效能數據。

| Metric | Initial Target |
|---|---|
| Scan throughput | 與相同範圍的 du 指令比較 |
| Memory usage | 1M entries below 300 MiB |
| UI rendering | Target 60 FPS |
| Cancellation latency | Below 500 ms where possible |
| UI progress updates | 5–10 updates/sec |
| File content reads | Zero during standard metadata scan |

實際效能目標應在建立 Benchmark Baseline 後調整。

### 4.3 Reliability

- 單一檔案掃描失敗不得中止整個掃描。
- 權限不足的目錄必須明確標示。
- 掃描結果必須區分完整與不完整狀態。
- 檔案在掃描期間被修改或移除時，系統應能正常處理。
- 清除失敗不得造成應用程式崩潰。

### 4.4 Security

- 遵守最小權限原則。
- 預設不要求 Root Privilege。
- 預設不跟隨 Symbolic Link。
- 避免跨越未經允許的 Volume Boundary。
- 防止 Path Traversal 與 Symlink Attack。
- 降低 TOCTOU Race Condition 風險。
- 禁止透過規則檔執行任意 Shell Command。
- 保護系統重要目錄與使用者重要資料。

## 5. System Architecture

### 5.1 Architectural Style

採用 Modular Monolith Architecture。

所有核心模組在同一個程序中執行，但透過 Cargo Workspace 與明確的模組介面隔離責任。

    ┌─────────────────────────────────────┐
    │         Presentation Layer          │
    │          GPUI Desktop / CLI         │
    └──────────────────┬──────────────────┘
                       │
    ┌──────────────────▼──────────────────┐
    │          Application Layer          │
    │ Scan Session / Cleanup Coordinator  │
    └──────────────────┬──────────────────┘
                       │
    ┌──────────────────▼──────────────────┐
    │             Core Engine             │
    │                                     │
    │ Scanner       Size Aggregator       │
    │ Rule Engine   Junk Detector         │
    │ Cleanup       Duplicate Detector    │
    └──────────────────┬──────────────────┘
                       │
    ┌──────────────────▼──────────────────┐
    │     Platform Abstraction Layer      │
    │       macOS / POSIX / APFS           │
    └──────────────────┬──────────────────┘
                       │
    ┌──────────────────▼──────────────────┐
    │          Operating System           │
    └─────────────────────────────────────┘

### 5.2 Module Responsibilities

| Module | Responsibility |
|---|---|
| desktop | GPUI views, rendering, user interactions |
| cli | Headless scanning and debugging |
| application | Workflow orchestration |
| core | Shared domain models and interfaces |
| scanner | File system traversal |
| detector | Junk classification and rule matching |
| cleaner | Cleanup planning and execution |
| platform | OS-specific operations |
| storage | Settings and cleanup history |

### 5.3 Dependency Rules

- Desktop 與 CLI 依賴 Application Layer。
- Application Layer 負責協調核心模組。
- Scanner、Detector 與 Cleaner 不得依賴 GPUI。
- Core 不得依賴 UI 或 OS-specific implementation。
- Platform-specific operations 透過明確介面提供。
- 禁止 Circular Dependency。

## 6. Repository Structure

    disk-inspector/
    ├── Cargo.toml
    ├── Cargo.lock
    ├── crates/
    │   ├── desktop/
    │   │   └── src/
    │   │       ├── views/
    │   │       ├── components/
    │   │       ├── charts/
    │   │       └── state/
    │   ├── cli/
    │   ├── application/
    │   ├── core/
    │   ├── scanner/
    │   ├── detector/
    │   ├── cleaner/
    │   ├── platform/
    │   │   └── src/
    │   │       └── macos/
    │   └── storage/
    ├── rules/
    │   ├── macos.toml
    │   ├── developer.toml
    │   └── applications.toml
    ├── benchmarks/
    ├── tests/
    │   └── fixtures/
    └── docs/
        ├── TECHNICAL_DESIGN.md
        ├── SECURITY.md
        └── adr/

初期可先使用較少的 crate，待模組邊界穩定後再進行拆分，避免過早建立不必要的抽象層。

## 7. Technology Stack

| Component | Technology |
|---|---|
| Language | Rust |
| Package Management | Cargo Workspace |
| Desktop UI | GPUI |
| UI Components | gpui-component (optional) |
| File System | std::fs |
| Directory Traversal | walkdir / jwalk |
| Parallel Processing | Rayon |
| Event Communication | Bounded channels |
| Native Integration | libc / objc2 |
| Serialization | Serde |
| Rule Configuration | TOML |
| Persistence | SQLite / rusqlite |
| Content Hashing | BLAKE3 |
| Error Handling | thiserror / anyhow |
| Logging | tracing |
| CLI | clap |
| Benchmark | Criterion |
| Testing | cargo test / tempfile |

GPUI 與相關元件應鎖定相容版本或 Git commit。

所有第三方套件須在正式採用前驗證 API 相容性、授權與維護狀態。

## 8. Core Data Model

### 8.1 File System Index

檔案樹採用 Arena-based Data Structure，以 Node ID 表示節點關係，避免大量巢狀物件與共享指標。

    pub type NodeId = u32;

    pub struct FileNode {
        pub id: NodeId,
        pub parent_id: Option<NodeId>,
        pub name: OsString,
        pub kind: FileKind,
        pub logical_size: u64,
        pub allocated_size: u64,
        pub modified_at: Option<SystemTime>,
        pub identity: Option<FileIdentity>,
        pub scan_status: ScanStatus,
    }

    pub enum FileKind {
        File,
        Directory,
        Symlink,
        Other,
    }

    pub struct FileIdentity {
        pub device_id: u64,
        pub inode: u64,
    }

檔案名稱使用 OsString，而非強制使用 UTF-8 String。

完整路徑可透過 Parent ID 重建，避免每個節點重複儲存完整路徑。

### 8.2 File Tree

    pub struct FileTree {
        pub nodes: Vec<FileNode>,
        pub root_id: NodeId,
        pub children_index: ChildrenIndex,
    }

目錄容量與子節點索引應獨立管理，以支援有效率的聚合與查詢。

### 8.3 Scan Session

    pub struct ScanSession {
        pub id: ScanId,
        pub root: PathBuf,
        pub status: ScanState,
        pub scanned_entries: u64,
        pub scanned_bytes: u64,
        pub errors: Vec<ScanError>,
        pub started_at: SystemTime,
    }

    pub enum ScanState {
        Idle,
        Scanning,
        Aggregating,
        Completed,
        Partial,
        Cancelled,
        Failed,
    }

### 8.4 Junk Candidate

    pub struct JunkCandidate {
        pub node_id: NodeId,
        pub rule_id: RuleId,
        pub category: JunkCategory,
        pub risk: RiskLevel,
        pub reason: String,
        pub regenerability: Regenerability,
        pub estimated_reclaimable_bytes: Option<u64>,
        pub cleanup_strategy: CleanupStrategy,
    }

    pub enum RiskLevel {
        Low,
        Medium,
        High,
        Protected,
    }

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

可回收容量允許為 None，避免在無法精確計算 APFS 共享空間時提供錯誤承諾。

## 9. File System Scanner Design

### 9.1 Scan Pipeline

    Scan Request
         │
         ▼
    Directory Traversal
         │
         ▼
    Metadata Extraction
         │
         ▼
    File Identity Tracking
         │
         ▼
    File Tree Construction
         │
         ▼
    Bottom-up Size Aggregation
         │
         ├── Disk Analyzer
         │
         └── Junk Detection Engine

### 9.2 Traversal Strategy

初期採用標準檔案系統 API 建立正確性基準。

後續比較以下實作：

- std::fs::read_dir
- walkdir
- jwalk
- macOS getattrlistbulk

不得預設平行掃描一定比較快。

應針對大量小檔案、深層目錄、SSD 與不同目錄結構進行 Benchmark，再決定最佳掃描策略。

### 9.3 Metadata Extraction

一般掃描只取得必要資訊：

- File name
- File type
- Logical size
- Allocated size
- Modification time
- Device ID
- Inode
- Permission status

一般掃描不讀取檔案內容。

### 9.4 Concurrency Model

採用 Background Worker Pool 執行檔案掃描。

透過 Bounded Channel 傳遞：

- Scan progress
- Discovered entries
- Scan errors
- Completion events

使用 Cooperative Cancellation 支援掃描取消。

UI 不應接收每個檔案的獨立 Render Event，而應接收批次更新或節流後的進度資訊。

### 9.5 Progress Estimation

掃描開始前通常無法知道完整檔案數量，因此不得使用虛假的完成百分比。

初期顯示：

- 已掃描檔案數量。
- 已發現容量。
- 目前掃描目錄。
- 已經過時間。
- 掃描速度。

## 10. Disk Space Accounting

### 10.1 Size Semantics

系統必須區分以下三種容量：

| Metric | Definition |
|---|---|
| Logical Size | 檔案內容的邏輯長度 |
| Allocated Size | 檔案系統回報的配置空間 |
| Reclaimable Size | 清除後可能真正釋放的空間 |

三者不得直接視為相同。

### 10.2 Hard Links

使用 Device ID 與 Inode 辨識指向相同檔案的 Hard Link。

容量統計必須避免重複計算相同實體檔案。

但若仍有其他 Hard Link 存在，刪除其中一個路徑不代表能釋放對應容量。

### 10.3 APFS Clones

APFS Clone 可能共享實體資料區塊。

即使兩個檔案具有不同 Inode，也不代表兩者使用完全獨立的實體空間。

初期不承諾精確計算 Clone 的 Exclusive Physical Size。

### 10.4 Snapshots

已刪除的檔案可能仍被 APFS Snapshot 保留。

因此檔案刪除成功與磁碟空間立即增加是不同的事件。

### 10.5 Hidden Space

磁碟使用量與已掃描檔案的統計結果可能存在差異。

差異來源包含：

- Restricted directories
- APFS snapshots
- Shared blocks
- File system metadata
- Purgeable space
- Concurrent file system changes

系統應將此差異標示為 Unaccounted Space，而不是直接分類為垃圾。

## 11. Junk Detection Engine

### 11.1 Detection Strategy

採用 Deterministic Rule-based Detection。

每個規則由以下資訊組成：

- Rule ID
- Category
- Match conditions
- Required context
- Exclusion conditions
- Risk level
- Regenerability
- Cleanup strategy
- Human-readable explanation

### 11.2 Rule Definition

    [[rules]]
    id = "rust-build-artifacts"
    name = "Rust Build Artifacts"
    category = "developer"
    enabled = true

    [rules.match]
    directory_name = "target"
    required_sibling = "Cargo.toml"

    [rules.assessment]
    risk = "medium"
    regenerability = "conditional"
    reason = "Potential Cargo build output"
    side_effect = "Project may require rebuilding"

    [rules.cleanup]
    strategy = "move_to_trash"
    requires_confirmation = true

此規則僅建立候選項目，不直接授權清除。

### 11.3 Rule Evaluation Pipeline

    File System Index
         │
         ▼
    Candidate Filtering
         │
         ▼
    Rule Matching
         │
         ▼
    Context Validation
         │
         ▼
    Risk Assessment
         │
         ▼
    Candidate Deduplication
         │
         ▼
    Junk Candidates

### 11.4 Rule Conflict Resolution

當多個規則匹配相同檔案時：

- Protected Rule 優先。
- 採用較保守的風險等級。
- 保留所有匹配原因。
- 不得重複計算候選容量。
- 父目錄與子目錄同時被選取時，必須消除重複清除操作。

### 11.5 Risk Classification

| Risk | Behavior |
|---|---|
| Low | 已知可重建且用途明確，仍需確認 |
| Medium | 可能影響開發或應用程式狀態 |
| High | 僅提供檢查建議 |
| Protected | 禁止透過 Cleanup Engine 清除 |

風險判斷必須綜合路徑、檔案類型、應用程式狀態與規則上下文。

不得只依賴單一條件。

## 12. Duplicate Detection

重複檔案偵測屬於獨立的 On-demand Analysis。

    File Size Grouping
         │
         ▼
    Partial Content Hash
         │
         ▼
    Full Content Hash
         │
         ▼
    Duplicate Groups
         │
         ▼
    Optional Byte Verification

使用檔案大小作為第一階段篩選，再對可能重複的檔案進行 BLAKE3 Hash。

Hard Link 應先行排除，避免將同一個實體檔案誤判為可回收的重複資料。

相同內容不代表檔案不重要，所有重複檔案預設僅供檢查。

## 13. Cleanup Engine

### 13.1 Cleanup Lifecycle

    Candidate Selection
         │
         ▼
    Cleanup Plan
         │
         ▼
    Dry Run
         │
         ▼
    User Confirmation
         │
         ▼
    File Identity Revalidation
         │
         ▼
    Cleanup Execution
         │
         ▼
    Result Verification
         │
         ▼
    Cleanup History

### 13.2 Cleanup Plan

    pub struct CleanupPlan {
        pub id: CleanupPlanId,
        pub scan_id: ScanId,
        pub items: Vec<CleanupItem>,
        pub estimated_bytes: Option<u64>,
        pub created_at: SystemTime,
    }

Cleanup Plan 應記錄建立當下的檔案識別資訊、預期路徑、清除策略與風險。

### 13.3 Revalidation

清除前重新確認：

- 檔案是否仍存在。
- File Identity 是否改變。
- 路徑是否仍位於允許的範圍。
- 是否存在 Symbolic Link 替換。
- 是否命中 Protected Rule。
- 檔案狀態是否與 Cleanup Plan 相符。

若驗證失敗，跳過該項目並回報原因。

單純重新檢查路徑無法完全消除 TOCTOU Race Condition。後續應評估 descriptor-relative operations，例如 openat、fstatat 與 unlinkat，降低路徑替換風險。

### 13.4 Managed Cleanup

以下類型應優先使用官方工具提供的清除機制：

- pnpm Store
- Docker storage
- Git worktrees
- Package manager caches

Managed Operation 必須使用程式內建的 Action Allowlist 與明確參數，不得執行規則檔提供的任意指令。

### 13.5 Failure Handling

Cleanup Execution 不保證具備 Transaction Atomicity。

若部分檔案清除失敗：

- 保留成功項目的執行結果。
- 記錄失敗項目與錯誤原因。
- 不得將整批操作標示為成功。
- 不自動重試具破壞性的操作。

### 13.6 Space Reclamation

移至垃圾桶不代表已釋放磁碟空間。

清除結果應分別顯示：

- Selected bytes
- Moved-to-trash bytes
- Permanently deleted bytes
- Estimated reclaimable bytes
- Observed free-space change

磁碟剩餘容量的變化可能受到其他程序影響，因此只能作為觀測結果。

## 14. GPUI Application Design

### 14.1 Main Views

| View | Responsibility |
|---|---|
| Overview | Disk capacity and scan summary |
| Disk Analyzer | Sunburst chart and file tree |
| Junk Inspector | Categorized cleanup candidates |
| Developer Inspector | Development-related storage |
| Duplicate Inspector | Duplicate file groups |
| Cleanup Review | Cleanup plan and risk review |
| History | Cleanup execution records |
| Settings | Scan preferences and exclusions |

### 14.2 UI State

    AppState
    ├── ScanState
    ├── FileTreeState
    ├── NavigationState
    ├── JunkInspectorState
    ├── SelectionState
    ├── CleanupState
    └── SettingsState

大型 File Tree 應透過不可變 Snapshot 或明確的共享所有權管理。

避免在每次 UI 更新時複製完整檔案索引。

### 14.3 Sunburst Chart

使用 GPUI Custom Element 實作旭日圖。

核心功能：

- Polar Coordinate Layout
- Arc Rendering
- Angular Size Calculation
- Hit Testing
- Hover Tooltip
- Drill-down Navigation
- Breadcrumb Navigation
- Small Segment Aggregation

圖表 Layout 計算應與 GPUI Rendering 解耦，以支援獨立測試。

### 14.4 Large Dataset Rendering

- Virtualized File List
- Lazy Tree Expansion
- Visible Node Rendering
- Minimum Arc Threshold
- Cached Chart Geometry
- Batched UI Updates

不得將完整檔案樹中的每個節點直接轉換為 UI Element。

## 15. Platform Abstraction

macOS-specific functionality 透過 Platform Layer 封裝。

    pub trait Platform {
        fn disk_usage(
            &self,
            path: &Path,
        ) -> Result<DiskUsage, PlatformError>;

        fn file_identity(
            &self,
            path: &Path,
        ) -> Result<FileIdentity, PlatformError>;

        fn move_to_trash(
            &self,
            path: &Path,
        ) -> Result<(), PlatformError>;

        fn reveal_in_file_manager(
            &self,
            path: &Path,
        ) -> Result<(), PlatformError>;
    }

macOS implementation 可透過 POSIX API 與 Objective-C FFI 提供必要功能。

Full Disk Access 需由使用者透過 macOS 系統設定授權，應用程式不得嘗試繞過 TCC 或 SIP。

初期只建立 macOS implementation，不提前實作其他平台。

## 16. Persistence

初期使用 SQLite 儲存：

- User settings
- Scan exclusions
- Cleanup history
- Rule preferences
- Scan summaries

完整檔案樹預設保留於記憶體，不持久化至資料庫。

若未來需要 Incremental Scan 或跨 Session 查詢，再評估持久化檔案索引的必要性。

## 17. Observability

使用 tracing 建立 Structured Logging。

### Metrics

- Scan duration
- Files scanned per second
- Directory traversal duration
- Metadata extraction duration
- Peak memory usage
- Rule evaluation duration
- Cleanup success and failure count
- Observed reclaimed space

預設不記錄完整的敏感檔案路徑。

Debug Mode 可在使用者明確啟用後提供更詳細資訊。

## 18. Testing Strategy

### 18.1 Unit Testing

- File tree construction
- Size aggregation
- Hard link deduplication
- Rule matching
- Risk classification
- Cleanup plan generation
- Sunburst geometry
- Hit testing

### 18.2 Integration Testing

透過 tempfile 建立隔離測試環境，涵蓋：

- Nested directories
- Empty directories
- Large numbers of small files
- Symbolic links
- Hard links
- Sparse files
- Permission-denied directories
- Deleted files during scan
- Modified files before cleanup
- Overlapping cleanup candidates

### 18.3 Security Testing

- Symlink substitution
- Path traversal
- Protected path deletion
- Cleanup outside selected root
- Stale cleanup plan
- Malicious rule configuration
- Concurrent file replacement

所有具破壞性的自動化測試必須限制於隔離的測試目錄或專用測試 Volume。

### 18.4 Performance Testing

建立不同規模的測試資料集：

| Dataset | Entries |
|---|---:|
| Small | 10,000 |
| Medium | 100,000 |
| Large | 1,000,000 |
| Stress | 5,000,000 |

比較：

- Scan throughput
- Peak memory usage
- CPU utilization
- Cancellation latency
- UI responsiveness
- Size aggregation duration

Benchmark 應區分 Cold Cache 與 Warm Cache，並確保比較工具使用相同的掃描範圍與容量定義。

## 19. Development Roadmap

### Phase 0 — Technical Spike

- [ ] 建立 Rust Cargo Workspace。
- [ ] 驗證 GPUI macOS 相容性。
- [ ] 驗證 GPUI Custom Rendering。
- [ ] 驗證 Background Task 與 UI Event Integration。
- [ ] 建立基本 Benchmark 環境。

Deliverable: 可執行的 GPUI Prototype 與技術可行性驗證。

### Phase 1 — Core Scanner

- [ ] 建立 CLI。
- [ ] 實作 Directory Traversal。
- [ ] 實作 Metadata Extraction。
- [ ] 建立 File Tree。
- [ ] 實作 Size Aggregation。
- [ ] 處理掃描錯誤。
- [ ] 建立正確性測試。

Deliverable: Headless Disk Analyzer。

### Phase 2 — Scanner Optimization

- [ ] 建立效能基準。
- [ ] 比較 Sequential 與 Parallel Traversal。
- [ ] 實作 Cancellation。
- [ ] 實作 Progress Events。
- [ ] 最佳化記憶體配置。
- [ ] 處理 Hard Link Accounting。

Deliverable: 可處理大型檔案系統的掃描引擎。

### Phase 3 — Native Desktop UI

- [ ] 建立 GPUI Application Shell。
- [ ] 建立 Disk Overview。
- [ ] 實作 File Tree Explorer。
- [ ] 實作 Sunburst Chart。
- [ ] 實作 Drill-down Navigation。
- [ ] 整合 Background Scanner。

Deliverable: DaisyDisk-like Disk Analyzer。

### Phase 4 — Junk Inspector

- [ ] 實作 Rule Schema。
- [ ] 實作 Rule Engine。
- [ ] 實作 Risk Assessment。
- [ ] 建立 macOS Cache Rules。
- [ ] 建立 Developer Rules。
- [ ] 實作 Junk Inspector UI。

Deliverable: Explainable Junk Detection。

### Phase 5 — Safe Cleanup

- [ ] 實作 Cleanup Plan。
- [ ] 實作 Dry Run。
- [ ] 實作 Protected Path Validation。
- [ ] 實作 File Identity Revalidation。
- [ ] 實作 Move to Trash。
- [ ] 實作 Cleanup History。
- [ ] 完成 Security Testing。

Deliverable: Functional MVP。

### Phase 6 — Advanced Analysis

- [ ] Duplicate Detection。
- [ ] APFS-specific Analysis。
- [ ] Snapshot Inspection。
- [ ] Hidden Space Reporting。
- [ ] Purgeable Space Investigation。
- [ ] Managed Cleanup Integration。

Deliverable: Advanced Disk Inspector。

## 20. MVP Acceptance Criteria

MVP 必須滿足以下條件：

- 能夠在 macOS 上執行原生 GPUI Application。
- 能夠掃描使用者選擇的目錄。
- 能夠建立正確的階層式容量統計。
- 能夠透過 Sunburst Chart 瀏覽磁碟空間。
- 掃描過程不阻塞 UI。
- 能夠辨識已知的快取與開發產物。
- 每個垃圾候選項目具有辨識原因與風險資訊。
- 使用者可以建立並確認 Cleanup Plan。
- 清除前會重新驗證目標檔案。
- 預設透過垃圾桶執行清除。
- 權限不足與部分失敗會明確回報。
- 不依賴 Electron、WebView 或 JavaScript Runtime。
- 核心掃描與辨識功能可獨立於 UI 進行測試。

## 21. Architecture Decision Records

| ADR | Decision | Status |
|---|---|---|
| ADR-001 | Rust as the primary language | Accepted |
| ADR-002 | GPUI as native UI framework | Accepted |
| ADR-003 | macOS-first development | Proposed |
| ADR-004 | Modular Monolith | Proposed |
| ADR-005 | Arena-based file tree | Proposed |
| ADR-006 | Declarative rule engine | Proposed |
| ADR-007 | Shared file system index | Proposed |
| ADR-008 | Trash-first cleanup strategy | Proposed |
| ADR-009 | Metadata-only standard scan | Proposed |
| ADR-010 | Local-first architecture | Proposed |
| ADR-011 | On-demand duplicate detection | Proposed |
| ADR-012 | No privileged helper in MVP | Proposed |

## 22. Risks and Mitigations

| Risk | Mitigation |
|---|---|
| GPUI API instability | Pin dependency versions |
| Excessive memory usage | Compact node representation |
| Slow directory traversal | Benchmark-driven optimization |
| Incorrect junk classification | Conservative rules and context validation |
| Accidental file deletion | Trash-first and explicit confirmation |
| TOCTOU race conditions | Identity validation and descriptor-relative operations |
| Inaccurate APFS accounting | Separate logical, allocated and reclaimable sizes |
| macOS permission restrictions | Partial scan reporting |
| Over-engineering | Incremental implementation |
| External tool compatibility | Typed managed operations and version checks |

## 23. Open Questions

- GPUI 的自訂繪製能力是否足以支援高密度 Sunburst Chart？
- 哪一種目錄掃描策略在 macOS APFS 上具有最佳效能？
- 是否需要引入 gpui-component？
- File Tree 是否需要支援 Incremental Scan？
- 是否需要使用 SQLite 持久化完整檔案索引？
- APFS Clone 與 Snapshot 的可回收容量能透過公開 API 取得多少資訊？
- 未來是否需要獨立的 Privileged Helper？
- 應用程式應採用何種 macOS Signing 與 Notarization 流程？
- 是否需要提供使用者自訂垃圾辨識規則？
- Managed Cleanup 是否需要支援第三方擴充？

## 24. References

- GPUI: https://gpui.rs/
- Zed: https://github.com/zed-industries/zed
- GPUI Component: https://github.com/longbridge/gpui-component
- DaisyDisk: https://daisydiskapp.com/
- Apple File System Reference: https://developer.apple.com/support/downloads/Apple-File-System-Reference.pdf
- Cargo Workspaces: https://doc.rust-lang.org/cargo/reference/workspaces.html
- Rust File System API: https://doc.rust-lang.org/std/fs/
- Rayon: https://docs.rs/rayon/
- jwalk: https://docs.rs/jwalk/
- Serde: https://serde.rs/
- BLAKE3: https://github.com/BLAKE3-team/BLAKE3
- Criterion: https://github.com/bheisler/criterion.rs

## 25. Conclusion

本專案的核心價值不只是提供磁碟清除功能，而是建立一套具有高效能、資訊透明度與安全性的本機檔案系統分析引擎。

透過 Rust、GPUI、模組化架構與可擴充的規則引擎，逐步完成從檔案系統掃描、空間視覺化、垃圾辨識到安全清除的完整工作流程。

初期以正確性與安全性為優先，再透過實際 Benchmark 改善效能，避免在尚未建立可靠核心能力前引入過多功能與複雜度。
