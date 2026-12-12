// DBG1-WA (Windows): does reading a file with std::fs fail while the file is published by a rename?
//   rustc --edition 2024 -O wa_pubread.rs -o <work>\wa_pubread.exe
//   <work>\wa_pubread.exe <work>\pubread      (the directory is removed and created again)
use std::{fs, io, path::Path, sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst}};
use std::os::windows::ffi::OsStrExt;
#[link(name = "kernel32")] unsafe extern "system" { fn MoveFileExW(a: *const u16, b: *const u16, f: u32) -> i32; }
fn wide(p: &Path) -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() }
fn main() {
    let root = std::path::PathBuf::from(std::env::args().nth(1).unwrap());
    let _ = fs::remove_dir_all(&root); fs::create_dir_all(&root).unwrap();
    let (stop, opened) = (AtomicBool::new(false), AtomicUsize::new(0));
    let total = 20000;
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..2).map(|_| scope.spawn(|| {
            let (mut n, mut errors) = (0, std::collections::BTreeMap::new());
            while n < total && !stop.load(SeqCst) {
                match fs::read(root.join(format!("{n}.json"))) {
                    Ok(bytes) => { assert_eq!(bytes, b"{\"a\":1}"); n += 1; opened.fetch_add(1, SeqCst); }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => *errors.entry(e.raw_os_error()).or_insert(0) += 1,
                }
            }
            errors
        })).collect();
        let mut refused = std::collections::BTreeMap::new();
        for n in 0..total {
            let t = root.join(format!(".{n}.tmp")); fs::write(&t, b"{\"a\":1}").unwrap();
            while unsafe { MoveFileExW(wide(&t).as_ptr(), wide(&root.join(format!("{n}.json"))).as_ptr(), 0) } == 0 {
                *refused.entry(io::Error::last_os_error().raw_os_error()).or_insert(0) += 1;
            }
        }
        println!("Rust std::fs: published {total}, read errors {:?}, publish errors {refused:?}, opened {}", readers.into_iter().map(|r| r.join().unwrap()).collect::<Vec<_>>(), opened.load(SeqCst));
    });
    fs::remove_dir_all(&root).unwrap();
}
