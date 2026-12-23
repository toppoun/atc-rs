//! The order of runs in the single-contest Watch.

use super::*;

#[test]
fn a_save_counts_from_its_detection_and_other_operations_from_their_issue() {
    let mut app = app_with_problems(&[1]);
    let (tx, rx) = mpsc::channel();
    let (run_tx, run_rx) = mpsc::channel();
    let detected_at = Instant::now();
    tx.send(Message::SourceChanged {
        problem: 0,
        path: PathBuf::from("A.cpp"),
        name: crate::source_name::SourceName::primary_fixture("A", Language::Cpp),
        detected_at,
    })
    .unwrap();
    let handled_at = Instant::now();
    assert!(handle_messages(&mut app, &rx, &run_tx).unwrap());
    assert_eq!(received_run(&run_rx).issued_at, detected_at);

    assert!(queue_problem_run(&mut app, 0, &run_tx).unwrap());
    assert!(received_run(&run_rx).issued_at >= handled_at);
    assert!(app.queue_stress(0, 1).unwrap().issued_at >= handled_at);
}
