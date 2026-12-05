//! The scanner's fixed performance test. Every tree is generated in a tempdir under the
//! system temp directory and removed when the test ends, also when it fails; nothing here
//! reads a real user folder.
//!
//! One command runs all shapes, one after the other (release build):
//!
//! ```text
//! cargo test -p shift-out-core --release -- --ignored --nocapture --test-threads=1 scanner_bench
//! ```
//!
//! `SCANNER_BENCH_THREADS` chooses the reader thread counts to measure, as a comma-separated
//! list in which 0 stands for the default (`default_threads`); without it only the default
//! is measured. For example `SCANNER_BENCH_THREADS=1,2,4,8,11`. A shape is generated once
//! and scanned with each count in turn.
//!
//! Each shape prints min / median / max over its runs, entries per second at the median, and
//! the peak resident memory of the process so far. The peak is a high-water mark of the whole
//! test process: for a figure that belongs to one shape, run that shape alone
//! (`... scanner_bench_flat`, `scanner_bench_deep`, `scanner_bench_large`).
//!
//! The peak also holds what the test itself and the readers need, and it differs from run
//! to run. The memory of the tree alone is printed next to it: `FileTree::heap_bytes`, the
//! capacity of the tree's buffers, which is the same on every run. Each shape must stay
//! under `MAX_TREE_BYTES_PER_ENTRY`.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::*;

/// The most heap memory a tree of one of these shapes may hold per entry: 56 bytes a node
/// and the name, which is 9 to 10 bytes on average here.
const MAX_TREE_BYTES_PER_ENTRY: f64 = 68.0;

/// 200 directories of 1,000 empty files: 200,201 entries, two levels.
fn generate_flat(root: &Path) -> usize {
    for dir in 0..200 {
        let dir_path = root.join(format!("dir-{dir:03}"));
        fs::create_dir(&dir_path).unwrap();
        for file in 0..1000 {
            File::create(dir_path.join(format!("file-{file:04}"))).unwrap();
        }
    }
    1 + 200 + 200 * 1000
}

const DEEP_LEVELS: u32 = 9;
const DEEP_FILES_PER_DIR: usize = 4;
/// Entries of one `top-*` tree: 2^10 - 1 directories, each with 4 files.
const DEEP_ENTRIES_PER_TOP: usize = 1023 * (1 + DEEP_FILES_PER_DIR);

fn generate_deep_dir(dir: &Path, levels_below: u32) {
    fs::create_dir(dir).unwrap();
    for file in 0..DEEP_FILES_PER_DIR {
        let mut handle = File::create(dir.join(format!("file-{file}.dat"))).unwrap();
        // Every second file has content, so allocated sizes are not all zero.
        if file % 2 == 0 {
            handle.write_all(&[7u8; 100]).unwrap();
        }
    }
    if levels_below > 0 {
        for sub in 0..2 {
            generate_deep_dir(&dir.join(format!("sub-{sub}")), levels_below - 1);
        }
    }
}

/// `tops` directories under the root, each a binary tree of directories 10 levels deep with
/// 4 small files in every directory: many small directories, files up to 11 levels below the
/// root. Generated on several threads; the result does not depend on that.
fn generate_deep(root: &Path, tops: usize) -> usize {
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let top = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if top >= tops {
                        break;
                    }
                    generate_deep_dir(&root.join(format!("top-{top:03}")), DEEP_LEVELS);
                }
            });
        }
    });
    1 + tops * DEEP_ENTRIES_PER_TOP
}

/// Peak resident memory of this process so far, if the system reports it.
fn peak_rss_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: `getrusage` fills the struct it is given and reads nothing else; the value is
    // only used after the call reports success.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    let max = u64::try_from(usage.ru_maxrss).ok()?;
    // Bytes on macOS, kibibytes elsewhere.
    Some(if cfg!(target_os = "macos") {
        max
    } else {
        max * 1024
    })
}

/// The reader thread counts to measure: `SCANNER_BENCH_THREADS`, or the default alone.
fn thread_counts() -> Vec<usize> {
    let list = std::env::var("SCANNER_BENCH_THREADS").unwrap_or_else(|_| "0".to_string());
    list.split(',')
        .map(|count| count.trim().parse().expect("SCANNER_BENCH_THREADS"))
        .collect()
}

fn measure(shape: &str, root: &Path, entries: usize, runs: usize) {
    for threads in thread_counts() {
        measure_with(shape, root, entries, runs, threads);
    }
}

fn measure_with(shape: &str, root: &Path, entries: usize, runs: usize, threads: usize) {
    let opts = ScanOptions {
        threads,
        ..ScanOptions::default()
    };
    let threads = match threads {
        0 => default_threads(),
        threads => threads,
    };
    let mut times: Vec<Duration> = Vec::new();
    let mut tree_bytes = 0;
    for _ in 0..runs {
        let started = Instant::now();
        let result = scan(root, &opts, &AtomicBool::new(false), &mut |_| {});
        times.push(started.elapsed());
        assert!(result.complete);
        assert_eq!(result.tree.node_count(), entries);
        tree_bytes = result.tree.heap_bytes();
    }
    let per_entry = tree_bytes as f64 / entries as f64;
    assert!(
        per_entry <= MAX_TREE_BYTES_PER_ENTRY,
        "{shape}: the tree holds {per_entry:.1} bytes per entry"
    );
    times.sort();
    let median = times[runs / 2];
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let peak = peak_rss_bytes().map_or("unknown".to_string(), |bytes| {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    });
    eprintln!(
        "scanner_bench {shape}: {threads} threads: {entries} entries, {runs} runs: min {:.1} ms, \
         median {:.1} ms, max {:.1} ms; {:.0} entries/s at the median; the tree holds \
         {tree_bytes} bytes, {per_entry:.1} per entry; peak RSS so far {peak}; {cores} cores",
        times[0].as_secs_f64() * 1000.0,
        median.as_secs_f64() * 1000.0,
        times[runs - 1].as_secs_f64() * 1000.0,
        entries as f64 / median.as_secs_f64(),
    );
}

#[test]
#[ignore = "benchmark: generates 200,201 entries in a tempdir; run in a release build"]
fn scanner_bench_flat_200k() {
    let tmp = tempfile::tempdir().unwrap();
    let entries = generate_flat(tmp.path());
    measure("flat", tmp.path(), entries, 7);
}

#[test]
#[ignore = "benchmark: generates 204,601 entries in a tempdir; run in a release build"]
fn scanner_bench_deep_200k() {
    let tmp = tempfile::tempdir().unwrap();
    let entries = generate_deep(tmp.path(), 40);
    assert_eq!(entries, 204_601);
    measure("deep", tmp.path(), entries, 7);
}

/// Half a million entries: about twice what the kernel's cache of file metadata holds on the
/// machine this was sized on (`kern.maxvnodes` 263,168), so this shape measures the scan of a
/// tree that does not fit that cache, as a home directory does not. The tree is generated
/// once and scanned for every thread count; with the default thread count the whole test
/// takes about two minutes there, most of it creating and deleting the files.
#[test]
#[ignore = "benchmark: generates 501,271 entries in a tempdir; run in a release build"]
fn scanner_bench_large_500k() {
    let tmp = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let entries = generate_deep(tmp.path(), 98);
    assert_eq!(entries, 501_271);
    eprintln!("scanner_bench large: generated in {:?}", started.elapsed());
    measure("large", tmp.path(), entries, 3);
}
