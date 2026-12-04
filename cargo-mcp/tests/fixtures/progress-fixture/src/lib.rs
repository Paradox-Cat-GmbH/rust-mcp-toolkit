// Fixture backing for cargo-mcp progress and timeout scenarios.
// (CARGO-001) and (CMD-007)/(CMD-008); the e2e progress/timeout tests need a
// command that produces flushed output for longer than the one-second timeout.
// Flow: emit one flushed stdout line every 100 ms for 20 lines (~2 seconds
// total), then exit zero.
// Regression: if the fixture finished early, the e2e progress-before-result
// and configured-timeout assertions could no longer exercise in-flight
// progress or a real deadline expiry.
#[test]
fn emits_progress_before_completion() {
    use std::io::Write;
    use std::time::Duration;

    for line in 1..=20 {
        println!("progress-fixture line {line}");
        std::io::stdout()
            .flush()
            .expect("progress fixture stdout should be writable");
        std::thread::sleep(Duration::from_millis(100));
    }
}
