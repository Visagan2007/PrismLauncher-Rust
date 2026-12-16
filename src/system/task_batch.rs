use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

use anyhow::{Context, Result};

pub(crate) const DEFAULT_TASK_LIMIT: u32 = 10;
pub(crate) const MAX_TASK_LIMIT: u32 = 50;

pub(crate) fn limit() -> usize {
    super::http::configured_task_limit()
}

/// Runs independent work with bounded concurrency. Progress is delivered
/// in completion order on the calling thread.
pub(crate) fn run_batch<T: Sync>(
    items: &[T],
    workers: usize,
    transfer: impl Fn(&T) -> Result<()> + Sync,
    mut progress: impl FnMut(usize),
) -> Result<()> {
    let workers = workers.clamp(1, 50).min(items.len());
    if workers <= 1 {
        for (index, item) in items.iter().enumerate() {
            transfer(item)?;
            progress(index + 1);
        }
        return Ok(());
    }

    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let (completed, receiver) = mpsc::channel();
    thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(workers);
        for _ in 0..workers {
            let completed = completed.clone();
            let (next, failed, transfer) = (&next, &failed, &transfer);
            jobs.push(scope.spawn(move || -> Result<()> {
                while !failed.load(Ordering::Relaxed) {
                    let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    if let Err(error) = transfer(item) {
                        failed.store(true, Ordering::Relaxed);
                        return Err(error);
                    }
                    let _ = completed.send(());
                }
                Ok(())
            }));
        }
        drop(completed);
        for (index, ()) in receiver.into_iter().enumerate() {
            progress(index + 1);
        }
        let mut first_error = None;
        for job in jobs {
            let result = job
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Batch worker panicked")));
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    })
}

/// Runs a bounded batch and returns its results in input order. The progress
/// callback runs on the caller, including when workers finish out of order.
pub(crate) fn map<T: Sync, R: Send>(
    items: &[T],
    workers: usize,
    work: impl Fn(&T) -> Result<R> + Sync,
    progress: impl FnMut(usize),
) -> Result<Vec<R>> {
    let slots: Vec<_> = items.iter().map(|item| (item, Mutex::new(None))).collect();
    run_batch(
        &slots,
        workers,
        |(item, slot)| {
            let result = work(item)?;
            *slot.lock().unwrap_or_else(|error| error.into_inner()) = Some(result);
            Ok(())
        },
        progress,
    )?;
    slots
        .into_iter()
        .map(|(_, slot)| {
            slot.into_inner()
                .unwrap_or_else(|error| error.into_inner())
                .context("Missing batch result")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Condvar, time::Duration};

    #[test]
    fn configured_limit_caps_an_ordered_batch_and_leaves_downloads_independent() -> Result<()> {
        use crate::system::http::{self, HttpConfig};

        let _guard = http::test_config_guard();
        http::configure(HttpConfig {
            concurrent_tasks: 2,
            concurrent_downloads: 7,
            ..Default::default()
        });
        assert_eq!(limit(), 2);
        assert_eq!(http::configured_concurrent_downloads(), 7);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let first_pair = (Mutex::new(0), Condvar::new());
        let caller = thread::current().id();
        let mut completed = Vec::new();
        let ordered = map(
            &[0, 1, 2, 3, 4, 5],
            limit(),
            |&value| {
                let running = active.fetch_add(1, Ordering::Relaxed) + 1;
                peak.fetch_max(running, Ordering::Relaxed);
                if value < 2 {
                    let (gate, wake) = &first_pair;
                    let mut arrivals = gate.lock().unwrap();
                    *arrivals += 1;
                    wake.notify_all();
                    let (_arrivals, elapsed) = wake
                        .wait_timeout_while(arrivals, Duration::from_secs(3), |count| *count < 2)
                        .unwrap();
                    anyhow::ensure!(!elapsed.timed_out(), "A second task did not start");
                }
                active.fetch_sub(1, Ordering::Relaxed);
                Ok(value * 3)
            },
            |done| {
                assert_eq!(thread::current().id(), caller);
                completed.push(done);
            },
        )?;
        assert_eq!(peak.load(Ordering::Relaxed), 2);
        assert_eq!(ordered, [0, 3, 6, 9, 12, 15]);
        assert_eq!(completed, [1, 2, 3, 4, 5, 6]);

        http::configure(HttpConfig {
            concurrent_tasks: 0,
            ..Default::default()
        });
        assert_eq!(limit(), 1);
        http::configure(HttpConfig {
            concurrent_tasks: 500,
            ..Default::default()
        });
        assert_eq!(limit(), MAX_TASK_LIMIT as usize);
        Ok(())
    }
}
