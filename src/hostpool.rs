//! Runs jobs in parallel while limiting how many go to one website at a time,
//! so many sites are asked at once and no single one is asked harder.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, PoisonError};

struct Queue {
    pending: Vec<usize>,
    running: HashMap<String, usize>,
}

/// Frees a host's place when its job ends, also when the job panics.
struct Place<'a> {
    queue: &'a Mutex<Queue>,
    freed: &'a Condvar,
    host: &'a str,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = queue.running.get_mut(self.host) {
            *count = count.saturating_sub(1);
        }
        self.freed.notify_all();
    }
}

/// The first pending job whose host has a free place, taken off the queue.
fn take(queue: &mut Queue, hosts: &[String], per_host: usize) -> Option<usize> {
    let position = queue
        .pending
        .iter()
        .position(|&job| queue.running.get(&hosts[job]).copied().unwrap_or(0) < per_host.max(1))?;
    let job = queue.pending.remove(position);
    *queue.running.entry(hosts[job].clone()).or_default() += 1;
    Some(job)
}

/// Runs `run` on every job with `workers` threads, at most `per_host` of them
/// on one host. `hosts[i]` names the website of `jobs[i]`. Results come back in
/// job order.
pub(crate) fn run_per_host<T: Sync, R: Send>(
    jobs: &[T],
    hosts: &[String],
    workers: usize,
    per_host: usize,
    run: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let count = jobs.len().min(hosts.len());
    let queue = Mutex::new(Queue {
        pending: (0..count).collect(),
        running: HashMap::new(),
    });
    let freed = Condvar::new();
    let results: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::with_capacity(count));
    std::thread::scope(|scope| {
        for _ in 0..workers.max(1).min(count) {
            scope.spawn(|| {
                loop {
                    let job = {
                        let mut guard = queue.lock().unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if guard.pending.is_empty() {
                                return;
                            }
                            if let Some(job) = take(&mut guard, hosts, per_host) {
                                break job;
                            }
                            guard = freed.wait(guard).unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    let _place = Place {
                        queue: &queue,
                        freed: &freed,
                        host: &hosts[job],
                    };
                    let result = run(&jobs[job]);
                    results
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((job, result));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_by_key(|(job, _)| *job);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn one_host_is_limited_while_others_run_and_order_is_kept() {
        let jobs: Vec<usize> = (0..40).collect();
        let hosts: Vec<String> = jobs.iter().map(|job| format!("h{}", job % 2)).collect();
        let running = [AtomicUsize::new(0), AtomicUsize::new(0)];
        let most = [AtomicUsize::new(0), AtomicUsize::new(0)];
        let out = run_per_host(&jobs, &hosts, 16, 3, |&job| {
            let host = job % 2;
            let now = running[host].fetch_add(1, Ordering::SeqCst) + 1;
            most[host].fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            running[host].fetch_sub(1, Ordering::SeqCst);
            job * 10
        });
        assert_eq!(out, jobs.iter().map(|job| job * 10).collect::<Vec<_>>());
        assert!(most.iter().all(|most| most.load(Ordering::SeqCst) <= 3));
    }

    #[test]
    fn a_full_host_does_not_hold_back_another() {
        let mut queue = Queue {
            pending: vec![0, 1, 2],
            running: HashMap::new(),
        };
        let hosts: Vec<String> = ["a", "a", "b"].map(String::from).to_vec();
        assert_eq!(take(&mut queue, &hosts, 1), Some(0));
        assert_eq!(take(&mut queue, &hosts, 1), Some(2));
        assert_eq!(take(&mut queue, &hosts, 1), None);
    }

    #[test]
    fn no_jobs_finish_at_once() {
        let out: Vec<usize> = run_per_host(&[] as &[usize], &[], 4, 2, |&job| job);
        assert!(out.is_empty());
    }
}
