# Roadmap

順序的原則：先讓 CLI 能找出並清掉 System Data，再做桌面介面。引擎不依賴 UI，所以 CLI 階段做出來的東西 Desktop 直接沿用。

目前進度記在 [README.md](README.md) 的「目前狀態」。

## Phase 0 — Spike

確認 GPUI 做得出這個產品，再投入引擎。

- [x] 建立 Cargo workspace（`core`、`cli`、`desktop`）
- [x] GPUI 在 macOS 開出視窗
- [x] 用 custom element 畫出弧形區塊並做 hit testing
- [x] 背景 task 把事件送回 UI 而不卡住畫面

產出：能跑的 GPUI prototype，以及 GPUI 是否可行的結論。

## Phase 1 — Scanner 與 CLI

- [x] 目錄走訪與 metadata 擷取
- [x] Arena 檔案樹
- [x] 由下而上的容量聚合，含 hard link 去重
- [x] 掃描錯誤與權限不足的處理
- [x] 進度事件與取消
- [x] CLI：掃描指定目錄並列出最大的項目
- [x] 正確性測試（與 `du` 對照）

產出：headless 的磁碟分析器。

## Phase 2 — System Data 規則

- [x] 規則 schema 與載入
- [x] Rule engine：比對、載入時的目標驗證、衝突處理、去重
- [x] `~/Library` 的快取與紀錄檔規則
- [x] Xcode、Docker、套件管理器全域快取的規則
- [x] Unaccounted Space 的計算與顯示（顯示為 "not covered by this scan"）
- [x] CLI：列出候選項目、理由、風險、預估容量

產出：CLI 能回答「哪些東西可以清、為什麼」。

## Phase 3 — 安全清除

- [x] Cleanup Plan 與 Dry Run
- [x] Protected 路徑驗證
- [x] 執行前的 file identity 重新驗證
- [x] 移到垃圾桶
- [x] 清除紀錄（SQLite）
- [x] 安全性測試

產出：CLI 版 MVP，可以實際減少 System Data。

## Phase 4 — Desktop

- [x] Application shell 與 sidebar
- [x] 磁碟總覽與容量條
- [x] 旭日圖、drill-down、breadcrumb
- [x] 檔案清單（虛擬化）
- [x] Junk Inspector 畫面
- [ ] Developer 畫面
- [x] Cleanup Review 與 History 畫面
- [x] 接上背景掃描
- [x] 掃描結果存檔（scan cache），啟動時直接顯示上次的結果，不重掃

產出：完整的桌面版 MVP。

現況：最基本的版本已做出來（三個畫面），邏輯有單元測試，但尚未人工驗證畫面。

## Phase 5 — 進階

- [ ] Managed cleanup：Docker、pnpm、npm、simulator、local snapshot、清空垃圾桶
- [ ] 清除前檢查 App 是否在執行
- [ ] 記憶體 layout：子節點連續 id 範圍、檔名共用 byte arena
- [ ] Desktop 的清除移出 main thread
- [ ] Scan cache：checksum、舊存檔（已不存在的根目錄）的清理、CLI 是否也使用
- [ ] App 殘留偵測（Applications 畫面）
- [ ] 重複檔案偵測（Duplicates 畫面）
- [ ] Scanner 效能最佳化與平行走訪比較
- [ ] Descriptor-relative 的清除操作

## 發佈

- [x] Release workflow：push `v*` tag 後由 GitHub Actions 檢查 tag 與 workspace 版本一致、測試、build 桌面版與 CLI（arm64）、組成 `Shift Out.app`（內含 CLI）、ad-hoc 簽章，建立 GitHub Release，附上 `shift-out-aarch64-apple-darwin.dmg`（App）與 `shift-out-aarch64-apple-darwin.tar.gz`（CLI），各有一個 sha256 檔
- [ ] Developer ID 簽章與 notarization（目前只有 ad-hoc 簽章、未 notarize，第一次開啟會被 Gatekeeper 擋下，要到 System Settings > Privacy & Security 放行）
- [x] Homebrew tap（[oaoxd0314/homebrew-tap](https://github.com/oaoxd0314/homebrew-tap)）：formula 裝 CLI（`brew install oaoxd0314/tap/shift-out`），cask 裝 `Shift Out.app`（`brew install --cask oaoxd0314/tap/shift-out`）；release 後由同一個 workflow 從 `packaging/homebrew/` 的樣板產生並 push 到 tap。tag 觸發的發佈路徑要到下一次 release 才會第一次實際跑到；v0.1.0 只有 cask
- [ ] Intel（`x86_64-apple-darwin`）或 universal binary

## MVP 驗收條件

- 在 macOS 上以原生 GPUI 應用程式執行，不依賴 Electron、WebView 或 JS runtime。
- 能掃描使用者選擇的目錄，容量統計正確，掃描時 UI 不卡。
- 能用旭日圖瀏覽空間分布。
- 能辨識已知的快取與開發工具的全域資料，每個候選項目都有理由與風險。
- 使用者可以建立並確認 Cleanup Plan，清除前會重新驗證，預設走垃圾桶。
- 權限不足與部分失敗會明確回報。
- 掃描與辨識可以脫離 UI 單獨測試。

## 待決問題

- macOS 的 System Data 類別實際包含哪些路徑？需要實測，結果會影響規則的優先順序。
- 哪種目錄走訪策略在 APFS 上最快？掃描速度（220 萬筆 87 秒）與記憶體（peak RSS 486 MB）都沒達標，平行走訪與精簡的節點 layout 優先順序往前。
- 旭日圖的視覺品質：自訂繪製在 API 與幾何層面可行，實際畫面還沒人看過。
- 怎麼偵測 App 是否在執行？
- Chromium 類巢狀 profile 的快取規則怎麼寫？（`subpath` 只看一層）
- APFS clone 與 snapshot 的可回收容量，公開 API 能拿到多少？
- 沒有 privileged helper 的情況下，`/Library` 與 `/private/var` 能處理到什麼程度？
- Signing 與 notarization 怎麼做？
- ~~要不要開放使用者自訂規則？~~ 已定案：開放。使用者規則檔 `rules.local.toml` 可以 override 內建規則的風險、ignore 路徑、加額外規則，優先於內建規則；見 [junk-detection.md](junk-detection.md) 的「使用者規則檔」。Core 已實作並有測試，CLI 與 Desktop 尚未接上。
