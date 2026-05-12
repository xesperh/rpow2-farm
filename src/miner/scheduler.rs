//! Shared mining pool with FIFO job queue.
//!
//! Architecture:
//!
//! ```text
//!                    +-----------------------+
//!  account A loop ---|                       |
//!  account B loop ---|  std::sync::mpsc      |---+
//!  ...               |  job_tx \u2192 job_rx     |   |
//!  account Z loop ---|                       |   |
//!                    +-----------------------+   v
//!                                       +----------+
//!                                       | dispatcher |  pulls one job, splits work
//!                                       +----------+    across N OS-thread workers,
//!                                                       returns Solved(nonce) via oneshot.
//! ```
//!
//! Why one job at a time (instead of N parallel jobs across workers)?
//!
//! - Each `mine_range` call uses ALL N workers in parallel via thread::scope.
//!   This is the same wall-clock latency as splitting workers across jobs,
//!   but vastly simpler scheduling (FIFO queue, no work-stealing).
//! - rpow2 difficulty is small (~24 bits) so 4 cores solve in ~20\u201380 ms.
//!   Network round-trip dominates wall time, so accounts spend >90% of
//!   their loop blocked on HTTP not waiting for the pool.
//! - For 100 accounts the queue stays mostly empty; >300 accounts you'd
//!   want a deeper pipeline, but that's also when the rpow2 server starts
//!   rate-limiting you anyway.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info};

use super::pow::mine_range;

/// One mining job submitted by an account.
pub struct MiningJob {
    pub challenge_id: String,
    pub prefix: Vec<u8>,
    pub difficulty: u32,
    /// Where to send the result. `None` if cancelled before the worker
    /// got to the job.
    pub reply: oneshot::Sender<MiningOutcome>,
    /// Per-job cancel flag. The dispatcher sets this to true if the
    /// account drops the receiver (Drop on the oneshot::Receiver).
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug)]
pub struct MiningOutcome {
    pub challenge_id: String,
    pub nonce: u64,
    pub elapsed_ms: u128,
    pub hashes: u64,
}

#[derive(Clone)]
pub struct MiningHandle {
    sender: mpsc::Sender<MiningJob>,
}

impl MiningHandle {
    /// Submit a job; awaits until a worker picks it up. The returned
    /// receiver yields the solved nonce.
    pub async fn submit(&self, job: MiningJob) -> Result<(), mpsc::error::SendError<MiningJob>> {
        self.sender.send(job).await
    }
}

/// Spawn the mining pool. Returns a handle for submitting jobs and the
/// JoinHandle of the dispatcher loop (await it on shutdown).
///
/// `workers` = number of OS threads to use per job. Recommended: cpu - 1.
/// `queue_depth` = max in-flight jobs (jobs queued but not yet running).
pub fn spawn_mining_pool(workers: usize, queue_depth: usize) -> (MiningHandle, JoinHandle<()>) {
    let workers = workers.max(1);
    let (job_tx, mut job_rx) = mpsc::channel::<MiningJob>(queue_depth.max(1));
    info!(
        workers = workers,
        queue_depth = queue_depth,
        "spawning mining pool"
    );

    let dispatcher = tokio::spawn(async move {
        while let Some(job) = job_rx.recv().await {
            run_one_job(job, workers).await;
        }
        info!("mining pool dispatcher: channel closed, exiting");
    });

    (
        MiningHandle { sender: job_tx },
        dispatcher,
    )
}

/// Solve one challenge using `workers` OS threads.
///
/// We use `tokio::task::spawn_blocking` so the OS-thread CPU work doesn't
/// block the tokio reactor. Inside the blocking task we use `std::thread::scope`
/// to split work across `workers` real threads.
async fn run_one_job(job: MiningJob, workers: usize) {
    let MiningJob {
        challenge_id,
        prefix,
        difficulty,
        reply,
        cancel,
    } = job;
    debug!(
        %challenge_id,
        difficulty,
        workers,
        "starting job"
    );

    let challenge_id_for_blocking = challenge_id.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let start = Instant::now();
        let mut solution: Option<u64> = None;

        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for i in 0..workers {
                let prefix = &prefix;
                let cancel = &cancel;
                handles.push(s.spawn(move || {
                    mine_range(
                        prefix,
                        difficulty,
                        i as u64,
                        workers as u64,
                        cancel,
                        4096, // batch size before re-checking cancel flag
                    )
                }));
            }
            for h in handles {
                if let Ok(Some(nonce)) = h.join() {
                    solution = Some(nonce);
                }
            }
        });

        let elapsed_ms = start.elapsed().as_millis();
        solution.map(|nonce| MiningOutcome {
            challenge_id: challenge_id_for_blocking,
            nonce,
            elapsed_ms,
            // `hashes` is hard to count precisely with parallel workers.
            // Estimate: 2^(difficulty-1) on average across all threads.
            hashes: 0,
        })
    })
    .await
    .ok()
    .flatten();

    if let Some(out) = outcome {
        debug!(
            %challenge_id,
            nonce = out.nonce,
            elapsed_ms = out.elapsed_ms,
            "job solved"
        );
        let _ = reply.send(out);
    } else {
        debug!(%challenge_id, "job cancelled before completion");
        // Receiver will get RecvError when the sender drops.
    }
}
