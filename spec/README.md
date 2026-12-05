# Spec

這個資料夾是專案的 single source of truth，只寫三件事：現在已經做出來的功能、目前的架構、核心的產品邏輯（什麼算 System Data、什麼永遠不碰、風險分級、規則模型、清除的安全規則）。

未實作的功能、已知的缺口與需要決定的問題不寫在這裡，都在 [GitHub issues](https://github.com/oaoxd0314/shift-out/issues)。設計或行為改了就改這裡；其他地方（README、程式碼註解）只引用，不另外維護一份。

## 文件

| 文件 | 內容 |
|---|---|
| [product.md](product.md) | 核心訴求、System Data 的範圍、CLI 與桌面版現有的功能 |
| [architecture.md](architecture.md) | 分層、crate、資料模型、scanner、scan cache、桌面版的結構 |
| [junk-detection.md](junk-detection.md) | 規則模型、風險分級、規則衝突、內建規則清單、使用者規則檔 |
| [cleanup.md](cleanup.md) | 清除流程與安全規則 |
| [roadmap.md](roadmap.md) | 大方向，連到對應的 issues |
| [../docs/cli.md](../docs/cli.md) | CLI 完整參考（英文）：每個指令、子指令、參數與選項，由測試對照 clap 指令樹 |

`assets/` 放這些文件引用的圖。

## 現在有什麼

- **Core**（`shift-out-core`）：只讀 metadata 的 scanner、宣告式規則的 junk detector（48 條內建規則，加上使用者規則檔）、逐項重新驗證後才永久刪除（或移到垃圾桶）的 cleaner、SQLite 清除紀錄、掃描結果存檔（scan cache）。
- **CLI**（`shift-out`）：`scan`、`junk`、`clean`（預設 dry run）、`rules`、`history`。
- **Desktop**（GPUI，`Shift Out.app`）：Disk Analyzer、Junk Inspector（含 Review 與結果畫面）、History、Settings 四個畫面。
- **發佈**：推 tag 後由 GitHub Actions 產生 arm64 的 dmg 與 CLI tarball，並更新 Homebrew tap。

## 如何執行

    export PATH=/opt/homebrew/opt/rustup/bin:$PATH

    cargo run -p shift-out-cli -- junk ~/Library      # 列出候選項目，唯讀
    cargo run -p shift-out-cli -- clean ~/Library     # dry run；加 --execute 才會動
    cargo run -p shift-out-desktop

## 如何測試

    cargo test -p shift-out-core -- app cleaner storage detector scanner model delete_permanently_
    cargo test -p shift-out-cli
    cargo test -p shift-out-desktop

Release workflow 跑的就是這三行。`shift-out-core` 的 `platform` 測試會把測試檔移進真的垃圾桶，每跑一次留下兩個檔，所以上面第一行用 filter 把它排除；不加 filter 的 `cargo test -p shift-out-core` 會跑到它。

## 如何發佈

先把 `Cargo.toml` 的 `[workspace.package] version` 改成要發的版本並 merge 進 `main`，再打 tag：

    git tag v0.2.0 && git push origin v0.2.0

tag 必須剛好是 `v` + workspace 版本，不一致時 workflow 在 build 之前就失敗。推完 tag 就沒有手動步驟：`.github/workflows/release.yml` 會跑測試、build 桌面版與 CLI（arm64）、打包、建立 GitHub Release，再更新 Homebrew tap。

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
- v0.1.0 只有 dmg，沒有 CLI tarball；formula 從 v0.1.1 開始才有。

### 手動觸發

手動觸發這個 workflow（workflow_dispatch）會 build、打包，並用 workspace 版本與實際的 sha256 產生 formula 與 cask，全部放在該次 run 的 artifact；不建立 release，也不 push 到 tap。

### 簽章

App 與 CLI 都只有 ad-hoc 簽章，沒有 Developer ID 簽章，也沒有 notarization。

- App（dmg 或 cask）：下載的檔案帶有 quarantine 屬性（Homebrew 對 cask 的下載也會加上），第一次開啟會被 Gatekeeper 擋下。使用者要到 System Settings > Privacy & Security 按「Open Anyway」放行一次。cask 的 caveats 有寫這件事。
- CLI（formula）：Homebrew 不對 formula 的下載加 quarantine，裝完可以直接執行。

App 沒有 icon。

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
| 清除預設是永久刪除，空間立即釋放；移到垃圾桶是明確指定才用的選項（CLI 的 `--trash`）。不做 privileged helper | 定案 |
| 全部本機執行，不外傳資料 | 定案 |
| gpui 鎖定 `=0.2.2` 並使用 `runtime_shaders`（不需要完整 Xcode） | 定案 |
| 桌面元件自己刻，不用 gpui-component | 定案 |
| 桌面版有 Disk Analyzer / Junk Inspector / History / Settings 四個畫面，Analyzer 只能看不能刪 | 定案 |
| 開放使用者規則檔 `rules.local.toml`（override 風險、ignore 路徑、額外規則），優先於內建規則；不能放寬 Cleanup Engine 的 denylist 與重新驗證 | 定案 |
| 以 MIT 授權開源（[LICENSE](../LICENSE)） | 定案 |

## 追蹤

實作工作、已知問題與需要決定的事項都在 [GitHub issues](https://github.com/oaoxd0314/shift-out/issues)；大方向見 [roadmap.md](roadmap.md)。
