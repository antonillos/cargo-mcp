use crate::project::{Check, Operation, Roots};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::{Semaphore, watch};
use uuid::Uuid;

const HISTORY: usize = 64;
const MAX_PENDING: usize = 32;

#[derive(Deserialize, JsonSchema)]
pub struct Request {
    pub execution_id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct StatusRequest {
    pub execution_id: String,
    #[schemars(range(min = 1, max = 30))]
    pub wait_seconds: Option<u64>,
}

#[derive(Default)]
struct StatusQueries {
    next_snapshot: Option<tokio::time::Instant>,
    requests: u64,
    waits: u64,
    throttled: u64,
}

struct Job {
    queries: StatusQueries,
    id: String,
    state: watch::Receiver<Value>,
    stop: watch::Sender<bool>,
}

fn finished(state: &Value) -> bool {
    state["status"] != "queued" && state["status"] != "running"
}

async fn wait(mut state: watch::Receiver<Value>) -> Result<Value, String> {
    let result = state
        .wait_for(finished)
        .await
        .map_err(|_| "Job interrupted")?;
    Ok(result.clone())
}

pub struct Registry {
    jobs: Mutex<VecDeque<Job>>,
    slots: Arc<Semaphore>,
    pub logs: tempfile::TempDir,
}

impl Registry {
    pub fn new() -> std::io::Result<Self> {
        Ok(Self {
            jobs: Mutex::default(),
            slots: Arc::new(Semaphore::new(2)),
            logs: tempfile::tempdir()?,
        })
    }

    pub fn list(&self) -> Value {
        let jobs = self.jobs.lock().unwrap();
        let items: Vec<_> = jobs
            .iter()
            .rev()
            .map(|job| {
                let state = job.state.borrow();
                json!({"execution_id": job.id, "status": state["status"],
                    "status_queries": {
                        "requests": job.queries.requests,
                        "waits": job.queries.waits,
                        "throttled": job.queries.throttled
                    }
                })
            })
            .collect();
        json!({"jobs":items})
    }

    pub async fn lookup(&self, id: &str, cancel: bool) -> Result<Value, String> {
        let state = {
            let jobs = self.jobs.lock().unwrap();
            let job = jobs
                .iter()
                .find(|job| job.id == id)
                .ok_or("Unknown or expired execution ID")?;
            if !cancel {
                return Ok(job.state.borrow().clone());
            }
            job.stop.send_replace(true);
            job.state.clone()
        };
        wait(state).await
    }

    pub async fn status(&self, request: StatusRequest) -> Result<Value, String> {
        if request
            .wait_seconds
            .is_some_and(|seconds| !(1..=30).contains(&seconds))
        {
            return Err("wait_seconds must be between 1 and 30".into());
        }
        let (state, delay) = {
            let mut jobs = self.jobs.lock().unwrap();
            let job = jobs
                .iter_mut()
                .find(|job| job.id == request.execution_id)
                .ok_or("Unknown or expired execution ID")?;
            job.queries.requests += 1;
            let snapshot = job.state.borrow();
            if finished(&snapshot) {
                return Ok(snapshot.clone());
            }
            let now = tokio::time::Instant::now();
            let delay = if let Some(seconds) = request.wait_seconds {
                Duration::from_secs(seconds)
            } else if let Some(deadline) =
                job.queries.next_snapshot.filter(|deadline| *deadline > now)
            {
                job.queries.throttled += 1;
                deadline - now
            } else {
                job.queries.next_snapshot = Some(now + Duration::from_secs(1));
                return Ok(snapshot.clone());
            };
            job.queries.waits += 1;
            (job.state.clone(), delay)
        };
        match tokio::time::timeout(delay, wait(state.clone())).await {
            Ok(result) => result,
            Err(_) => Ok(state.borrow().clone()),
        }
    }

    pub async fn shutdown(&self) {
        let states: Vec<_> = self
            .jobs
            .lock()
            .unwrap()
            .iter()
            .map(|job| {
                job.stop.send_replace(true);
                job.state.clone()
            })
            .collect();
        for state in states {
            let _ = wait(state).await;
        }
    }

    fn register(&self, job: Job) -> Result<(), String> {
        let directory = self.logs.path().join(&job.id);
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.iter().filter(|j| !finished(&j.state.borrow())).count() >= MAX_PENDING {
            return Err("Job queue full".into());
        }
        std::fs::create_dir(&directory).map_err(|e| e.to_string())?;
        if jobs.len() >= HISTORY
            && let Some(index) = jobs.iter().position(|j| finished(&j.state.borrow()))
        {
            let old = jobs.remove(index).unwrap();
            let _ = std::fs::remove_dir_all(self.logs.path().join(old.id));
        }
        jobs.push_back(job);
        Ok(())
    }
    pub async fn submit(
        &self,
        roots: Roots,
        mut check: Check,
        operation: Operation,
    ) -> Result<Value, String> {
        roots.validate(&mut check, operation)?;
        self.enqueue(
            check.background,
            check.timeout_seconds,
            move |directory| async move { roots.execute(check, directory, operation).await },
        )
        .await
    }

    pub async fn enqueue<F: Future<Output = Result<Value, String>> + Send + 'static>(
        &self,
        background: bool,
        timeout_seconds: Option<std::num::NonZeroU32>,
        execute: impl FnOnce(std::path::PathBuf) -> F + Send + 'static,
    ) -> Result<Value, String> {
        let timeout = timeout_seconds.map(|n| Duration::from_secs(n.get().into()));
        let id = Uuid::new_v4().to_string();
        let directory = self.logs.path().join(&id);
        let queued = json!({"execution_id":id, "status":"queued"});
        let (updates, state) = watch::channel(queued.clone());
        let (stop, mut cancellation) = watch::channel(false);
        self.register(Job {
            queries: StatusQueries::default(),
            id: id.clone(),
            state: state.clone(),
            stop,
        })?;
        let slots = self.slots.clone();
        tokio::spawn(async move {
            let start = Instant::now();
            let work = async {
                let _permit = slots.acquire().await.expect("semaphore stays open");
                updates.send_replace(json!({"execution_id":id, "status":"running"}));
                run_with_timeout(execute(directory.clone()), timeout).await
            };
            let mut result = tokio::select! {
                biased;
                _ = cancellation.changed() => json!({"status":"cancelled"}),
                result = work => result,
            };
            result["execution_id"] = json!(id);
            result["duration_ms"] = json!(start.elapsed().as_millis());
            result["logs_available"] = json!(logs_available(&directory));
            updates.send_replace(result);
        });
        if background {
            Ok(queued)
        } else {
            wait(state).await
        }
    }
}

// Dropping the wait future on cancellation must also stop compiler descendants.
struct Process(tokio::process::Child);

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.0.id() {
            use nix::sys::signal::{Signal, killpg};
            let _ = killpg(nix::unistd::Pid::from_raw(id as i32), Signal::SIGKILL);
        }
    }
}

pub async fn run_coverage(mut command: Command) -> std::io::Result<std::process::ExitStatus> {
    let target = tempfile::tempdir()?;
    command.env("CARGO_LLVM_COV_TARGET_DIR", target.path());
    let status = run(command).await;
    tokio::task::spawn_blocking(move || drop(target)).await?;
    status
}

pub async fn run(mut command: Command) -> std::io::Result<std::process::ExitStatus> {
    #[cfg(unix)]
    command.process_group(0);
    let mut process = Process(command.kill_on_drop(true).spawn()?);
    process.0.wait().await
}

#[cfg(test)]
#[path = "jobs_tests.rs"]
mod tests;

async fn run_with_timeout(
    work: impl Future<Output = Result<Value, String>>,
    timeout: Option<Duration>,
) -> Value {
    let result = match timeout {
        Some(limit) => match tokio::time::timeout(limit, work).await {
            Ok(result) => result,
            Err(_) => return json!({"status":"timed_out"}),
        },
        None => work.await,
    };
    result.unwrap_or_else(|error| json!({"status":"failed","error":error}))
}
fn logs_available(directory: &std::path::Path) -> bool {
    let available =
        |path: &std::path::Path| path.join("stdout").is_file() && path.join("stderr").is_file();
    available(directory)
        || ["fmt", "clippy", "test"]
            .iter()
            .any(|stage| available(&directory.join(stage)))
}
