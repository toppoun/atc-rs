// Measurement-only module injected by tools/cross-contest-perf/instrument.py into a
// disposable copy of the sources. Never compiled into the product.
#![allow(dead_code)]
use std::cell::Cell;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

const NAMES: [&str; @COUNT@] = [@NAMES@];
const COUNT: usize = NAMES.len();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);
static COUNTERS: [Counter; COUNT] = [const { Counter::new() }; COUNT];
static CONFIG: OnceLock<Option<(String, String)>> = OnceLock::new();
static RUNTIME: OnceLock<Option<String>> = OnceLock::new();
static ZERO: OnceLock<Instant> = OnceLock::new();

thread_local! {
    static START: Cell<Option<Instant>> = const { Cell::new(None) };
    static CHILD: Cell<u64> = const { Cell::new(0) };
}

struct Counter {
    calls: AtomicU64,
    inclusive: AtomicU64,
    exclusive: AtomicU64,
}

impl Counter {
    const fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            inclusive: AtomicU64::new(0),
            exclusive: AtomicU64::new(0),
        }
    }
}

pub(crate) fn runtime_enabled() -> bool {
    RUNTIME.get_or_init(|| std::env::var("ATC_PHASE8B_RUNTIME").ok()).is_some()
}

pub(crate) fn runtime(event: &str) {
    if !runtime_enabled() {
        return;
    }
    let path = RUNTIME.get().unwrap().as_ref().unwrap();
    let now = ZERO.get_or_init(Instant::now).elapsed().as_micros();
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    let wall = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let line = format!("{now},{event},{wall}\n");
    file.write_all(line.as_bytes()).unwrap();
}

pub(crate) fn begin() {
    if CONFIG.get_or_init(|| {
        Some((std::env::var("ATC_PHASE8B_TRACE").ok()?, std::env::var("ATC_PHASE8B_TAG").ok()?))
    }).is_none() {
        return;
    }
    ACTIVE.store(false, Relaxed);
    for counter in &COUNTERS {
        counter.calls.store(0, Relaxed);
        counter.inclusive.store(0, Relaxed);
        counter.exclusive.store(0, Relaxed);
    }
    SEQUENCE.fetch_add(1, Relaxed);
    START.set(Some(Instant::now()));
    ACTIVE.store(true, Relaxed);
}

pub(crate) fn finish() {
    let Some(started) = START.take() else { return };
    ACTIVE.store(false, Relaxed);
    let Some((prefix, tag)) = CONFIG.get().and_then(Option::as_ref) else { return };
    let epoch = SEQUENCE.load(Relaxed);
    let output = format!("{prefix}-{tag}-{}-{epoch}.csv", std::process::id());
    let mut output = std::io::BufWriter::new(std::fs::File::create(output).expect("trace output"));
    writeln!(output, "metric,calls,inclusive_ns,exclusive_ns").unwrap();
    let total = started.elapsed().as_nanos();
    writeln!(output, "confirm_to_usable,1,{total},{total}").unwrap();
    for (name, counter) in NAMES.iter().zip(&COUNTERS) {
        writeln!(output, "{name},{},{},{}", counter.calls.load(Relaxed),
                 counter.inclusive.load(Relaxed), counter.exclusive.load(Relaxed)).unwrap();
    }
    output.flush().unwrap();
}

pub(crate) struct Span(Option<(usize, u64, Instant, u64)>);

impl Span {
    #[inline]
    pub(crate) fn new(index: usize) -> Self {
        Self(ACTIVE.load(Relaxed).then(|| (index, SEQUENCE.load(Relaxed), Instant::now(), CHILD.replace(0))))
    }
}

impl Drop for Span {
    #[inline]
    fn drop(&mut self) {
        let Some((index, epoch, started, previous)) = self.0 else { return };
        let elapsed = started.elapsed().as_nanos() as u64;
        let children = CHILD.replace(previous + elapsed);
        if ACTIVE.load(Relaxed) && SEQUENCE.load(Relaxed) == epoch {
            let counter = &COUNTERS[index];
            counter.calls.fetch_add(1, Relaxed);
            counter.inclusive.fetch_add(elapsed, Relaxed);
            counter.exclusive.fetch_add(elapsed.saturating_sub(children), Relaxed);
        }
    }
}

#[inline]
pub(crate) fn measure<T>(index: usize, body: impl FnOnce() -> T) -> T {
    let _span = Span::new(index);
    body()
}

pub(crate) struct Entries<T>(pub(crate) Option<T>, pub(crate) usize, pub(crate) usize);

impl<T: Iterator> Iterator for Entries<T> {
    type Item = T::Item;

    fn next(&mut self) -> Option<Self::Item> {
        measure(self.1, || self.0.as_mut().unwrap().next())
    }
}

impl<T> Drop for Entries<T> {
    fn drop(&mut self) {
        measure(self.2, || drop(self.0.take()));
    }
}
