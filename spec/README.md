# Spec

這個資料夾是專案的 single source of truth。設計改了、決策定了、進度推進了，都改這裡；其他地方（README、程式碼註解）只引用，不另外維護一份。

## 文件

| 文件 | 內容 |
|---|---|
| [product.md](product.md) | 核心訴求、範圍、UI 構想 |
| [architecture.md](architecture.md) | 分層、模組、資料模型、技術選型 |
| [junk-detection.md](junk-detection.md) | System Data 清除目標、規則引擎、風險分級、Developer Inspector |
| [cleanup.md](cleanup.md) | 清除流程與安全規則 |
| [roadmap.md](roadmap.md) | 階段、目前進度、待決問題 |

`assets/` 放參考圖；`archive/` 放最初的長版草稿，僅供回查，內容與上面文件衝突時以上面文件為準。

## 目前狀態

_更新於 2026-12-05_

- 階段：Phase 0–3 完成，CLI 版 MVP 可用。Phase 4 桌面版有最基本的版本，邏輯有單元測試。
- 桌面版的畫面還沒有人實際看過與操作過（開發環境沒有螢幕錄製權限），需要人工驗證。
- 下一步：人工跑一次桌面版驗證腳本；之後是 Phase 5（見 [roadmap.md](roadmap.md)）。

## 如何執行

    export PATH=/opt/homebrew/opt/rustup/bin:$PATH

    cargo run -p shift-out-cli -- junk ~/Library      # 列出候選項目，唯讀
    cargo run -p shift-out-cli -- clean ~/Library     # dry run；加 --execute 才會動
    cargo run -p shift-out-desktop

注意：`cargo test -p shift-out-core platform` 每跑一次會在真的垃圾桶裡留下兩個測試檔。

## 如何發佈

先把 `Cargo.toml` 的 `[workspace.package] version` 改成要發的版本並 merge 進 `main`，再打 tag：

    git tag v0.2.0 && git push origin v0.2.0

tag 必須剛好是 `v` + workspace 版本，不一致時 workflow 在 build 之前就失敗。之後沒有手動步驟：`.github/workflows/release.yml` 會跑測試、build 桌面版與 CLI（arm64）、打包、建立 GitHub Release，再更新 Homebrew tap。

Release assets（只有 arm64）：

| 檔案 | 內容 |
|---|---|
| `shift-out-aarch64-apple-darwin.dmg` + `.sha256` | `Shift Out.app`；bundle 內的 `Contents/MacOS/shift-out` 是 CLI |
| `shift-out-aarch64-apple-darwin.tar.gz` + `.sha256` | CLI binary `shift-out` 與 `README.md`，給 Homebrew formula 用 |

最新版的固定下載網址：

    https://github.com/oaoxd0314/shift-out/releases/latest/download/shift-out-aarch64-apple-darwin.dmg

### Homebrew

tap 是 [oaoxd0314/homebrew-tap](https://github.com/oaoxd0314/homebrew-tap)，formula（CLI）與 cask（App）同名：

    brew install oaoxd0314/tap/shift-out           # CLI
    brew install --cask oaoxd0314/tap/shift-out    # Shift Out.app

    brew update && brew upgrade shift-out          # CLI
    brew update && brew upgrade --cask shift-out   # App

- `Formula/shift-out.rb` 與 `Casks/shift-out.rb` 不在 tap 裡手改。Release 建立後，workflow 用 `packaging/homebrew/render.sh` 從 `packaging/homebrew/*.rb.in` 產生這兩個檔（版本取自 tag，sha256 取自剛 build 出來的檔案），commit 並 push 到 tap 的預設分支。要改 formula / cask 的內容就改樣板。
- push 用的是 tap 上一把可寫的 SSH deploy key，私鑰存在本 repo 的 Actions secret `TAP_DEPLOY_KEY`，沒有其他地方留存。secret 不存在時 tag run 在 build 之前就失敗。要換 key：產生新的 ed25519 keypair，公鑰用 `gh repo deploy-key add --allow-write` 加到 tap，私鑰用 `gh secret set TAP_DEPLOY_KEY` 寫回本 repo，再刪掉 tap 上舊的 deploy key。
- tag run 中途失敗（例如 release 已建立但 tap 沒更新）時，重跑同一個 run 即可：release 已存在就改為覆蓋 assets，tap 內容沒變就不 commit。
- v0.1.0 只有 dmg，沒有 CLI tarball，所以 tap 目前只有 cask；formula 會在下一次 release 時出現。

### 手動觸發

手動觸發這個 workflow（workflow_dispatch）會 build、打包，並用 workspace 版本與實際的 sha256 產生 formula 與 cask，全部放在該次 run 的 artifact；不建立 release，也不 push 到 tap。

### 簽章

App 與 CLI 都只有 ad-hoc 簽章，沒有 Developer ID 簽章，也沒有 notarization。

- App（dmg 或 cask）：下載的檔案帶有 quarantine 屬性（Homebrew 對 cask 的下載也會加上），第一次開啟會被 Gatekeeper 擋下。使用者要到 System Settings > Privacy & Security 按「Open Anyway」放行一次。cask 的 caveats 有寫這件事。
- CLI（formula）：Homebrew 不對 formula 的下載加 quarantine，裝完可以直接執行。

App 也沒有 icon。Intel 版與正式簽章見 [roadmap.md](roadmap.md) 的「發佈」。

## 已定案的決策

| 決策 | 狀態 |
|---|---|
| 全 Rust，UI 用 GPUI，不用 Electron / WebView / JS runtime | 定案 |
| 兩個 client（GPUI Desktop、CLI）共用同一套 core | 定案 |
| 只做 macOS | 定案 |
| 核心目標是減少 System Data，不是做通用磁碟分析器 | 定案 |
| 只清 System Data 大項目，不碰專案資料夾內的內容 | 定案 |
| 掃描一次、共用索引；一般掃描只讀 metadata | 定案 |
| 宣告式規則（TOML），規則不得執行任意指令 | 定案 |
| 預設移到垃圾桶，不做 privileged helper | 定案 |
| 全部本機執行，不外傳資料 | 定案 |
| gpui 鎖定 `=0.2.2` 並使用 `runtime_shaders`（不需要完整 Xcode） | 定案 |
| 桌面元件自己刻，不用 gpui-component | 定案 |
| 桌面版只有 Disk Analyzer / Junk Inspector / History 三個畫面，Analyzer 只能看不能刪 | 定案 |
| 開放使用者規則檔 `rules.local.toml`（override 風險、ignore 路徑、額外規則），優先於內建規則；不能放寬 Cleanup Engine 的 denylist 與重新驗證 | 定案 |
| 以 MIT 授權開源（[LICENSE](../LICENSE)） | 定案 |

## 已知問題

- `.cargo/config.toml` 把 `SDKROOT` 寫死成這台機器的 CommandLineTools 26 SDK（`/Library/Developer/CommandLineTools/SDKs/MacOSX26.sdk`），因為殘留的 MacOSX27.0.sdk 讓 linker 失敗。修好 SDK 後應刪除這個設定。
- gpui 0.2.2 的依賴會印 future-incompat 通知。
- gpui 原始碼有打算棄用 `runtime_shaders` 的 TODO。
