# Roadmap

這裡只寫大方向。實作工作、已知問題與需要決定的事項都追蹤在 GitHub issues：<https://github.com/oaoxd0314/shift-out/issues>。

## 排序原則

1. 安全優先：會讓清除動到不該動的東西的問題，排在所有功能前面（[`safety` 標籤](https://github.com/oaoxd0314/shift-out/issues?q=is%3Aissue+is%3Aopen+label%3Asafety)，例如 [#9](https://github.com/oaoxd0314/shift-out/issues/9)、[#19](https://github.com/oaoxd0314/shift-out/issues/19)、[#25](https://github.com/oaoxd0314/shift-out/issues/25)）。
2. 核心訴求優先：能讓 System Data 實際變少的工作，排在其他分析功能前面。
3. 引擎先於介面：功能先在 core 做好並有測試，CLI 與 Desktop 再接上。

## 方向

### 驗證並打磨桌面版

所有畫面由人實際操作過一輪，修掉版面問題，清除不凍結視窗。
[#1](https://github.com/oaoxd0314/shift-out/issues/1)、[#2](https://github.com/oaoxd0314/shift-out/issues/2)、[#3](https://github.com/oaoxd0314/shift-out/issues/3)，以及 [`desktop` 標籤](https://github.com/oaoxd0314/shift-out/issues?q=is%3Aissue+is%3Aopen+label%3Adesktop)。

### 讓清除真的釋放空間

執行 managed cleanup（清空垃圾桶、Docker、pnpm、npm、simulator），清除前檢查 App 是否在執行，釐清 CLI 能選取的範圍。
[#5](https://github.com/oaoxd0314/shift-out/issues/5)、[#4](https://github.com/oaoxd0314/shift-out/issues/4)、[#16](https://github.com/oaoxd0314/shift-out/issues/16)、[#33](https://github.com/oaoxd0314/shift-out/issues/33)。

### 涵蓋更多 System Data

在實機上驗證現有規則，再加上 App 殘留、local snapshot、巢狀的瀏覽器 profile、home 底下的 dot 目錄。
[#15](https://github.com/oaoxd0314/shift-out/issues/15)、[#10](https://github.com/oaoxd0314/shift-out/issues/10)、[#11](https://github.com/oaoxd0314/shift-out/issues/11)、[#12](https://github.com/oaoxd0314/shift-out/issues/12)、[#13](https://github.com/oaoxd0314/shift-out/issues/13)，以及 [`rules` 標籤](https://github.com/oaoxd0314/shift-out/issues?q=is%3Aissue+is%3Aopen+label%3Arules)。

### 掃描效能

降低檔案樹的記憶體用量，建立 benchmark 並比較走訪策略。
[#6](https://github.com/oaoxd0314/shift-out/issues/6)、[#7](https://github.com/oaoxd0314/shift-out/issues/7)、[#8](https://github.com/oaoxd0314/shift-out/issues/8)，以及 [`performance` 標籤](https://github.com/oaoxd0314/shift-out/issues?q=is%3Aissue+is%3Aopen+label%3Aperformance)。

### 正式的發佈

Developer ID 簽章與 notarization、Intel 或 universal build、App icon。
[#26](https://github.com/oaoxd0314/shift-out/issues/26)、[#27](https://github.com/oaoxd0314/shift-out/issues/27)、[#28](https://github.com/oaoxd0314/shift-out/issues/28)，以及 [`distribution` 標籤](https://github.com/oaoxd0314/shift-out/issues?q=is%3Aissue+is%3Aopen+label%3Adistribution)。

需要 owner 決定的事項集中在 [`question` 標籤](https://github.com/oaoxd0314/shift-out/issues?q=is%3Aissue+is%3Aopen+label%3Aquestion)。
