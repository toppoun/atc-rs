// DBG1-WC-3A (Windows): R2-1 type 2 with the same user. Investigation material only; not product
// code, and not part of any build or test.
//
// A member of a job takes the rights of its owner away with an `OWNER RIGHTS` (S-1-3-4) entry, so
// nobody of the same user may look at it, wait for it, or read its owner. It is told to end before
// `Job::end` lists the members (like a host that ended the job before the owner does), and a
// debugger keeps it from ending. The question: does `Job::end` of `dad5e77` confirm meanwhile?
//
// Reproduce: extract `git archive dad5e77` into a directory outside the repository, append the text
// below to `src/debugger/platform/windows/job/tests.rs` of that copy, and run from PowerShell
//
//   cargo test --locked --bin atc -- --test-threads=1 --nocapture wc3_probe
//
// in a script that puts itself into a kill-on-close job first (DBG1-WC-2 R1). The test uses the
// helpers of that file (`Debugged`, `hiding`, `new_job`, `alone`, `own`). Results are in
// DBG1_WC3_MEASUREMENTS.md, section 1.

/// The member gives its owner nothing with an OWNER RIGHTS entry (S-1-3-4), which also takes away
/// the implicit READ_CONTROL and WRITE_DAC of the owner.
fn owner_rights_only(process: &impl std::os::windows::io::AsRawHandle, mask: u32) {
    use crate::safe_file::windows_replace::Descriptor;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, SetKernelObjectSecurity};
    let mut bytes = vec![1, 0, 4, 0x80];
    bytes.extend([0; 12]);
    bytes.extend(20_u32.to_le_bytes());
    bytes.extend([2, 0, 28, 0, 1, 0, 0, 0]);
    bytes.extend([0, 0, 20, 0]);
    bytes.extend(mask.to_le_bytes());
    bytes.extend([1, 1, 0, 0, 0, 0, 0, 3, 4, 0, 0, 0]);
    let descriptor = Descriptor::from_bytes(&bytes);
    // SAFETY: a handle that may change the list, and a valid descriptor.
    let set = unsafe {
        SetKernelObjectSecurity(
            process.as_raw_handle(),
            DACL_SECURITY_INFORMATION,
            descriptor.as_ptr().cast_mut().cast(),
        )
    };
    assert_ne!(set, 0, "{}", io::Error::last_os_error());
}

#[test]
fn wc3_probe_owner_rights_member_told_to_end_before() {
    let _hiding = hiding();
    give_up_debugging_others();
    // 0: the owner gets nothing. 1: the owner may only end it (PROCESS_TERMINATE).
    for mask in [0_u32, 1] {
        let job = new_job();
        let mut debugged = Debugged::start(&job);
        let number = debugged.process.id().pid;
        // Opened before the restriction, as a ledger that holds members from their start would.
        let early = Process::with_number(number).unwrap().unwrap();
        owner_rights_only(&debugged.child, mask);
        let query = process::open(number, PROCESS_QUERY_LIMITED_INFORMATION).map(|h| h.is_some());
        let control = process::open(number, READ_CONTROL).map(|h| h.is_some());
        println!(
            "PROBE mask {mask}: query {query:?}; read_control {control:?}; restricted {:?}",
            job.restricted(number, &own())
        );
        job.terminate().unwrap();
        for round in 0..3 {
            let started = Instant::now();
            let ending = job.end(&alone, Duration::from_secs(2));
            println!(
                "PROBE mask {mask} round {round}: {ending:?} in {:?}; member ended {:?}; early handle ended {:?}",
                started.elapsed(),
                debugged.process.has_ended(),
                early.has_ended()
            );
        }
        println!(
            "PROBE mask {mask}: early handle waits 200 ms -> {:?}",
            early.wait(Duration::from_millis(200))
        );
        debugged.let_end();
        println!(
            "PROBE mask {mask}: after the debugger let it end, early handle -> {:?}; end -> {:?}",
            early.wait(Duration::from_secs(5)),
            job.end(&alone, LIMIT)
        );
    }
}
