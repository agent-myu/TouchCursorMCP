//! 非同期シェルジョブの状態管理とメモリ内リングバッファ。

use std::collections::{HashMap, VecDeque};

use serde_json::{json, Value};

use super::HelperResponse;

/// ジョブの状態
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Completed,
    TimedOut,
    Cancelled,
    Error,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::TimedOut => "timed_out",
            Self::Cancelled => "cancelled",
            Self::Error => "error",
        }
    }
}

/// リスナーがリングバッファに保持する 1 ジョブ分の記録
#[derive(Clone, Debug)]
pub struct JobRecord {
    pub job_id: String,
    pub owner_key_id: String,
    pub shell_user: String,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub error: Option<String>,
    pub created_at_secs: u64,
    pub finished_at_secs: Option<u64>,
}

impl JobRecord {
    pub fn to_json(&self) -> Value {
        json!({
            "job_id": self.job_id,
            "shell_user": self.shell_user,
            "status": self.status.as_str(),
            "exit_code": self.exit_code,
            "stdout": self.stdout,
            "stderr": self.stderr,
            "truncated": self.truncated,
            "error": self.error,
        })
    }
}

/// リスナー側のジョブ結果リングバッファ (件数上限 + TTL + 所有鍵照合)
pub struct JobBuffer {
    max_retained: usize,
    ttl_secs: u64,
    order: VecDeque<String>,
    jobs: HashMap<String, JobRecord>,
}

impl JobBuffer {
    pub fn new(max_retained: usize, ttl_secs: u64) -> Self {
        Self {
            max_retained: max_retained.max(1),
            ttl_secs: ttl_secs.max(1),
            order: VecDeque::new(),
            jobs: HashMap::new(),
        }
    }

    pub fn prune_expired(&mut self, now_secs: u64) {
        let ttl = self.ttl_secs;
        let mut keep_order = VecDeque::with_capacity(self.order.len());
        while let Some(id) = self.order.pop_front() {
            let expired = self.jobs.get(&id).map_or(true, |j| {
                j.status != JobStatus::Running
                    && now_secs.saturating_sub(j.finished_at_secs.unwrap_or(j.created_at_secs))
                        >= ttl
            });
            if expired {
                self.jobs.remove(&id);
            } else {
                keep_order.push_back(id);
            }
        }
        self.order = keep_order;
    }

    fn evict_if_full(&mut self) {
        while self.jobs.len() >= self.max_retained {
            let pos = self
                .order
                .iter()
                .position(|id| {
                    self.jobs
                        .get(id)
                        .map_or(true, |j| j.status != JobStatus::Running)
                })
                .unwrap_or(0);
            if let Some(evict_id) = self.order.remove(pos) {
                self.jobs.remove(&evict_id);
            } else {
                break;
            }
        }
    }

    pub fn insert_running(
        &mut self,
        job_id: String,
        owner_key_id: String,
        shell_user: String,
        now_secs: u64,
    ) {
        self.prune_expired(now_secs);
        self.evict_if_full();
        let rec = JobRecord {
            job_id: job_id.clone(),
            owner_key_id,
            shell_user,
            status: JobStatus::Running,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            error: None,
            created_at_secs: now_secs,
            finished_at_secs: None,
        };
        self.order.push_back(job_id.clone());
        self.jobs.insert(job_id, rec);
    }

    pub fn finish_with_response(
        &mut self,
        job_id: &str,
        res: HelperResponse,
        now_secs: u64,
    ) {
        let Some(rec) = self.jobs.get_mut(job_id) else {
            return;
        };
        if rec.status == JobStatus::Cancelled {
            return;
        }
        rec.status = if res.timed_out {
            JobStatus::TimedOut
        } else if res.error.is_some() && res.exit_code != 0 {
            JobStatus::Error
        } else {
            JobStatus::Completed
        };
        rec.exit_code = Some(res.exit_code);
        rec.stdout = res.stdout;
        rec.stderr = res.stderr;
        rec.truncated = res.truncated;
        rec.error = res.error;
        rec.finished_at_secs = Some(now_secs);
    }

    pub fn mark_cancelled(&mut self, job_id: &str, now_secs: u64) -> bool {
        if let Some(rec) = self.jobs.get_mut(job_id) {
            if rec.status == JobStatus::Running {
                rec.status = JobStatus::Cancelled;
                rec.finished_at_secs = Some(now_secs);
                return true;
            }
        }
        false
    }

    pub fn is_cancelled(&self, job_id: &str) -> bool {
        self.jobs
            .get(job_id)
            .map_or(false, |j| j.status == JobStatus::Cancelled)
    }

    pub fn running_job_ids_by_user(&self, shell_user: &str) -> Vec<String> {
        self.jobs
            .values()
            .filter(|j| j.status == JobStatus::Running && j.shell_user == shell_user)
            .map(|j| j.job_id.clone())
            .collect()
    }

    pub fn running_job_ids_by_owner(&self, owner_key_id: &str) -> Vec<String> {
        self.jobs
            .values()
            .filter(|j| j.status == JobStatus::Running && j.owner_key_id == owner_key_id)
            .map(|j| j.job_id.clone())
            .collect()
    }

    pub fn mark_error(&mut self, job_id: &str, msg: String, now_secs: u64) {
        if let Some(rec) = self.jobs.get_mut(job_id) {
            if rec.status == JobStatus::Cancelled {
                return;
            }
            rec.status = JobStatus::Error;
            rec.error = Some(msg);
            rec.finished_at_secs = Some(now_secs);
        }
    }

    pub fn get_owned(&mut self, job_id: &str, caller_key_id: &str, now_secs: u64) -> Option<JobRecord> {
        self.prune_expired(now_secs);
        self.jobs
            .get(job_id)
            .filter(|j| j.owner_key_id == caller_key_id)
            .cloned()
    }

    pub fn remove_job(&mut self, job_id: &str) {
        self.jobs.remove(job_id);
        self.order.retain(|id| id != job_id);
    }
}


