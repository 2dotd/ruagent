/// Applies `f` to every element concurrently (one thread per element) and
/// returns results in input order. Blocks until every call returns. Meant
/// for small fan-outs (toolsets, hooks, tool calls), not thousands of items.
pub fn map_slice<T, R, F>(items: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = items.iter().map(|item| s.spawn(move || f(item))).collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    #[test]
    fn test_map_slice() {
        assert_eq!(map_slice(&[1, 2, 3, 4], |v| v * v), vec![1, 4, 9, 16]);
    }

    #[test]
    fn test_map_slice_empty() {
        let got: Vec<i32> = map_slice(&[] as &[i32], |_| panic!("f must not be called"));
        assert!(got.is_empty());
    }

    #[test]
    fn test_map_slice_runs_concurrently() {
        const N: usize = 8;
        let barrier = Arc::new(Barrier::new(N));
        let running = AtomicUsize::new(0);
        let (tx, rx) = std::sync::mpsc::channel();
        let b = barrier.clone();
        // A sequential implementation would deadlock on the barrier; run on a
        // helper thread and time out instead of hanging.
        std::thread::spawn(move || {
            let got = map_slice(&[(); N], |_| {
                running.fetch_add(1, Ordering::SeqCst);
                b.wait();
                1
            });
            let _ = tx.send(got);
        });
        let got = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("map_slice did not run all calls concurrently");
        assert_eq!(got.len(), N);
    }

    #[test]
    fn test_map_slice_preserves_order_with_variable_latency() {
        let items: Vec<u64> = (0..10).rev().collect();
        let got = map_slice(&items, |v| {
            std::thread::sleep(Duration::from_millis(*v));
            *v
        });
        assert_eq!(got, items);
    }

    #[test]
    #[should_panic(expected = "boom")]
    fn test_map_slice_propagates_panic() {
        map_slice(&[1], |_| -> i32 { panic!("boom") });
    }
}
