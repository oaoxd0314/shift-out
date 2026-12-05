# shift-out

> Working title: Disk Inspector

用 Rust + GPUI 寫的 macOS 原生磁碟工具。目標只有一個：**把 Mac 上的 System Data 盡可能減到最少**，而且每一項被建議清除的東西都說得出理由與風險。

- 全 Rust：不使用 Electron、WebView、JavaScript runtime，也沒有前後端 IPC 層。
- 兩個 client 共用同一套引擎：GPUI Desktop 與 Rust CLI。
- 全部在本機執行，不上傳任何路徑或掃描結果。

## Architecture

```mermaid
flowchart TD
    subgraph Presentation
        Desktop["GPUI Desktop"]
        CLI["Rust CLI"]
    end

    App["Application Layer<br/>Session · State · Workflow Orchestration"]

    subgraph Core["Core Engine"]
        Scanner["File System Scanner<br/>Traversal · Metadata · Aggregation"]
        Index["Shared File System Index<br/>Arena-based File Tree"]
        Analyzer["Disk Analyzer<br/>Space Accounting"]
        Detector["Junk Detector<br/>Rule Engine"]
        Cleaner["Cleanup Engine<br/>Plan · Validate · Execute · Verify"]

        Scanner --> Index
        Index --> Analyzer
        Index --> Detector
        Analyzer --> Cleaner
        Detector --> Cleaner
    end

    Platform["Platform Layer<br/>POSIX / macOS FFI"]
    Persistence["Persistence<br/>SQLite / TOML"]
    OS["macOS / APFS<br/>File System · Disk I/O · Permissions"]

    Desktop <--> App
    CLI <--> App
    App <--> Core
    Core <--> Platform
    Core <--> Persistence
    Platform <--> OS
```

掃描一次，產生一份共用的檔案索引；Disk Analyzer 與 Junk Detector 都讀同一份索引，最後都匯入 Cleanup Engine。

## Spec

所有設計、決策與進度都在 [`spec/`](spec/README.md)，那裡是唯一的 source of truth。
