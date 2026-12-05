```mermaid
flowchart TD
    subgraph Presentation["Presentation Layer"]
        Desktop["GPUI Desktop"]
        CLI["Rust CLI"]
    end

    subgraph Application["Application Layer"]
        Coordinator["Application Coordinator"]
        Session["Scan Session Manager"]
        State["Application State"]
        Workflow["Cleanup Workflow"]
    end

    subgraph Core["Core Engine"]
        Scanner["File System Scanner"]
        Index["Shared File System Index"]
        Aggregator["Size Aggregator"]
        Analyzer["Disk Analyzer"]
        Detector["Junk Detector"]
        Rules["Rule Engine"]
        Duplicate["Duplicate Detector"]
        Cleaner["Cleanup Engine"]
        Validator["Safety Validator"]

        Scanner --> Index
        Index --> Aggregator
        Aggregator --> Analyzer
        Index --> Detector
        Index --> Duplicate
        Rules --> Detector
        Detector --> Cleaner
        Analyzer --> Cleaner
        Duplicate --> Cleaner
        Cleaner --> Validator
    end

    subgraph Infrastructure["Infrastructure Layer"]
        Platform["Platform Abstraction"]
        Storage["SQLite Storage"]
        Config["TOML Rule Configuration"]
        Logging["Tracing / Logging"]
    end

    subgraph OS["Operating System"]
        POSIX["POSIX APIs"]
        Native["macOS Native APIs"]
        APFS["APFS File System"]
    end

    Desktop --> Coordinator
    CLI --> Coordinator

    Coordinator --> Session
    Coordinator --> State
    Coordinator --> Workflow

    Session --> Scanner
    State --> Index
    Workflow --> Cleaner

    Scanner --> Platform
    Validator --> Platform
    Cleaner --> Platform
    Rules --> Config

    Coordinator --> Storage
    Coordinator --> Logging

    Platform --> POSIX
    Platform --> Native

    POSIX --> APFS
    Native --> APFS
```

