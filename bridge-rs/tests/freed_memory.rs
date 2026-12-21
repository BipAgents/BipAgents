//! What several threads freed goes back to the system (alone in its process: it measures the whole of it).
#![cfg(all(target_os = "linux", target_env = "gnu"))]

use bipbridge::freed_memory::{give_back, resident};
use std::sync::Barrier;

#[test]
fn what_threads_freed_goes_back_to_the_system() {
    let start = resident().unwrap();
    let (freed, done) = (Barrier::new(9), Barrier::new(9));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let rows: Vec<String> = (0..20_000).map(|n| format!("{n:01000}")).collect();
                let kept = rows[19_999].clone(); // the one row still used that kept the rest from going back
                drop(rows);
                freed.wait();
                done.wait();
                drop(kept);
            });
        }
        freed.wait();
        let held = resident().unwrap();
        give_back();
        let left = resident().unwrap();
        done.wait();
        assert!(held > start + (80 << 20), "nothing held: {start} then {held}");
        assert!(left < start + (held - start) / 4, "{start}, {held}, then {left}");
    });
}
