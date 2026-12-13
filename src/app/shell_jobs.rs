//! リスナー側のシェルジョブ管理・リングバッファ・監査ログ。
//!
//! ワーカー (`--shell-helper`) を最大 `max_workers` 並列まで起動し、
//! 短時間 (`sync_wait_ms`) は同期で待ってそのまま結果を返す。
//! それを超えた場合は `running` + `job_id` を返してバックグラウンドで
//! 完了させ、結果をメモリ内リングバッファに溜めて `exec_result` で取り出す。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use touchcursor_mcp::netprofile::sanitize_for_log;
use touchcursor_mcp::shell::{
    HelperRequest, HelperResponse, JobBuffer, JobRecord, ShellConfig, ShellProfile,
};

use crate::config::exe_dir;
use crate::state::log_line;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 並列ワーカー完了時の shell_audit.log 追記を直列化するロック
static AUDIT_LOG_LOCK: Mutex<()> = Mutex::new(());

/// Windows Job Object ラッパー。
/// JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE により、キャンセル・キルスイッチ・
/// 親プロセス異常終了時に `--shell-helper` だけでなく孫プロセスの
/// `ssh.exe` も含めてプロセスツリーごと確実に終了させる。
#[cfg(windows)]
struct JobObjectGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for JobObjectGuard {}
#[cfg(windows)]
unsafe impl Sync for JobObjectGuard {}

#[cfg(windows)]
impl JobObjectGuard {
    fn create_and_assign(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .is_err()
            {
                let _ = CloseHandle(job);
                return None;
            }
            let proc_handle = HANDLE(child.as_raw_handle());
            if AssignProcessToJobObject(job, proc_handle).is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }

    fn terminate(&self) {
        use windows::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for JobObjectGuard {
    fn drop(&mut self) {
        use windows::Win32::Foundation::CloseHandle;
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
struct JobObjectGuard;

#[cfg(not(windows))]
impl JobObjectGuard {
    fn create_and_assign(_child: &Child) -> Option<Self> {
        None
    }
    fn terminate(&self) {}
}

/// 稼働中ワーカーの停止ハンドル。
/// `job` はロック不要で `terminate()` でき、`child` は `wait()` 前に
/// 所有権を取り出すため UI スレッドからの `kill_all()` / `cancel_job()` が
/// `child.wait()` にブロックされない。
struct WorkerHandle {
    job: Option<Arc<JobObjectGuard>>,
    child: Mutex<Option<Child>>,
}

impl WorkerHandle {
    fn terminate_tree(&self) {
        if let Some(job) = &self.job {
            job.terminate();
        }
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn generate_job_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    } else {
        format!("{:x}", now_unix_secs())
    }
}

fn resolve_audit_path(cfg: &ShellConfig) -> PathBuf {
    let p = Path::new(&cfg.audit_log_file);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        exe_dir().join(p)
    }
}

fn append_audit_log(
    cfg: &ShellConfig,
    caller_name: &str,
    profile: ShellProfile,
    job_id: &str,
    command: &str,
    exit_code: Option<i32>,
    status: &str,
    elapsed_ms: u128,
) {
    let path = resolve_audit_path(cfg);
    let ts = touchcursor_mcp::authledger::format_added_at(now_unix_secs() as i64);
    let cmd_clean = sanitize_for_log(command, 512);
    let who = sanitize_for_log(caller_name, 64);
    let line = serde_json::json!({
        "ts": ts,
        "job_id": job_id,
        "caller": who,
        "profile": profile.as_str(),
        "status": status,
        "exit_code": exit_code,
        "elapsed_ms": elapsed_ms,
        "command": cmd_clean,
    })
    .to_string();
    let _guard = AUDIT_LOG_LOCK.lock().unwrap();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{}", line);
    }
}

pub enum ExecOutcome {
    Completed {
        job_id: String,
        response: HelperResponse,
    },
    Running {
        job_id: String,
    },
    Cancelled {
        job_id: String,
    },
}

pub struct ShellManager {
    pub cfg: ShellConfig,
    buffer: Mutex<JobBuffer>,
    active_children: Mutex<HashMap<String, Arc<WorkerHandle>>>,
}

impl ShellManager {
    pub fn new(cfg: ShellConfig) -> Self {
        let buffer = JobBuffer::new(cfg.max_jobs_retained, cfg.job_ttl_secs);
        Self {
            cfg,
            buffer: Mutex::new(buffer),
            active_children: Mutex::new(HashMap::new()),
        }
    }

    #[allow(dead_code)]
    pub fn active_count(&self) -> usize {
        self.active_children.lock().unwrap().len()
    }

    pub fn start_exec(
        self: &Arc<Self>,
        shell_enabled: &Mutex<bool>,
        owner_key_id: &str,
        caller_name: &str,
        profile: ShellProfile,
        command: &str,
    ) -> Result<ExecOutcome, String> {
        if !*shell_enabled.lock().unwrap() {
            return Err("shell execution is disabled by the owner".into());
        }

        let job_id = generate_job_id();
        let (user, key_file) = self.cfg.user_and_key(profile);
        let req = HelperRequest {
            host: self.cfg.ssh_host.clone(),
            port: self.cfg.ssh_port,
            user: user.to_string(),
            key_file: key_file.to_string(),
            known_hosts_file: self.cfg.known_hosts_file.clone(),
            shell: self.cfg.default_shell.clone(),
            command: command.to_string(),
            timeout_ms: self.cfg.job_timeout_ms,
            max_output_bytes: self.cfg.max_output_bytes,
        };

        let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {}", e))?;
        let mut cmd = Command::new(exe);
        cmd.arg("--shell-helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        // 先にリングバッファへ Running 登録しておくことで、直後に kill_all() が
        // 走っても必ず Cancelled へ遷移させられる
        self.buffer.lock().unwrap().insert_running(
            job_id.clone(),
            owner_key_id.to_string(),
            profile,
            now_unix_secs(),
        );

        // 同時ワーカー数のチェックと枠確保・spawn を原子的に行う
        let (worker_handle, child_stdin): (Arc<WorkerHandle>, Option<std::process::ChildStdin>) = {
            let mut active = self.active_children.lock().unwrap();
            if !*shell_enabled.lock().unwrap() {
                drop(active);
                self.buffer.lock().unwrap().remove_job(&job_id);
                return Err("shell execution is disabled by the owner".into());
            }
            if active.len() >= self.cfg.max_workers {
                drop(active);
                self.buffer.lock().unwrap().remove_job(&job_id);
                return Err(format!(
                    "too many concurrent shell workers (limit {})",
                    self.cfg.max_workers
                ));
            }
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(e) => {
                    drop(active);
                    self.buffer.lock().unwrap().remove_job(&job_id);
                    return Err(format!("failed to spawn --shell-helper: {}", e));
                }
            };
            let job = JobObjectGuard::create_and_assign(&child).map(Arc::new);
            #[cfg(windows)]
            if job.is_none() {
                log_line(&format!(
                    "exec ({}) warning: JobObject creation/assignment failed; falling back to direct child kill",
                    job_id
                ));
            }
            let stdin_pipe = child.stdin.take();
            let handle = Arc::new(WorkerHandle {
                job,
                child: Mutex::new(Some(child)),
            });
            active.insert(job_id.clone(), Arc::clone(&handle));
            (handle, stdin_pipe)
        };

        // 登録直後にキルスイッチが倒れていた場合は即座に止めてエラー返却する (TOCTOU 対策)
        if !*shell_enabled.lock().unwrap() {
            worker_handle.terminate_tree();
            if let Some(mut c) = worker_handle.child.lock().unwrap().take() {
                let _ = c.wait();
            }
            self.active_children.lock().unwrap().remove(&job_id);
            self.buffer.lock().unwrap().remove_job(&job_id);
            return Err("shell execution is disabled by the owner".into());
        }

        // active_children ロックの外かつ別スレッドで stdin を書くことで、
        // 4KB 超のリクエスト JSON でも親スレッドをブロックしない
        if let Some(mut stdin_pipe) = child_stdin {
            let payload = req.to_json_string();
            std::thread::spawn(move || {
                let _ = stdin_pipe.write_all(payload.as_bytes());
                let _ = stdin_pipe.flush();
            });
        }

        let notify = Arc::new((Mutex::new(None::<Result<HelperResponse, String>>), Condvar::new()));
        let notify_bg = Arc::clone(&notify);
        let mgr_bg = Arc::clone(self);
        let job_id_bg = job_id.clone();
        let caller_bg = caller_name.to_string();
        let cmd_bg = command.to_string();
        let started = Instant::now();

        std::thread::spawn(move || {
            let stdout_pipe = {
                let mut guard = worker_handle.child.lock().unwrap();
                guard.as_mut().and_then(|c| c.stdout.take())
            };
            let max_ipc = (mgr_bg.cfg.max_output_bytes.saturating_mul(4)).saturating_add(65_536) as u64;
            let mut raw = String::new();
            if let Some(s) = stdout_pipe {
                use std::io::Read;
                let _ = s.take(max_ipc).read_to_string(&mut raw);
            }
            // Child の所有権をロック外へ取り出してから wait() し、UI スレッドからの
            // kill_all() / cancel_job() を絶対にブロックしないようにする
            let child_to_wait = worker_handle.child.lock().unwrap().take();
            if let Some(mut c) = child_to_wait {
                let _ = c.wait();
            }
            mgr_bg.active_children.lock().unwrap().remove(&job_id_bg);
            drop(worker_handle);

            let parsed = HelperResponse::from_json_str(raw.trim());
            let elapsed_ms = started.elapsed().as_millis();
            let now = now_unix_secs();

            if mgr_bg.buffer.lock().unwrap().is_cancelled(&job_id_bg) {
                append_audit_log(
                    &mgr_bg.cfg,
                    &caller_bg,
                    profile,
                    &job_id_bg,
                    &cmd_bg,
                    None,
                    "cancelled",
                    elapsed_ms,
                );
                log_line(&format!(
                    "exec[{}] ({}) -> cancelled ({}ms)",
                    profile.as_str(),
                    job_id_bg,
                    elapsed_ms
                ));
            } else {
                match &parsed {
                    Ok(res) => {
                        let st = if res.timed_out {
                            "timed_out"
                        } else if res.error.is_some() && res.exit_code != 0 {
                            "error"
                        } else {
                            "completed"
                        };
                        mgr_bg
                            .buffer
                            .lock()
                            .unwrap()
                            .finish_with_response(&job_id_bg, res.clone(), now);
                        append_audit_log(
                            &mgr_bg.cfg,
                            &caller_bg,
                            profile,
                            &job_id_bg,
                            &cmd_bg,
                            Some(res.exit_code),
                            st,
                            elapsed_ms,
                        );
                        log_line(&format!(
                            "exec[{}] ({}) -> {} (exit={}, {}ms)",
                            profile.as_str(),
                            job_id_bg,
                            st,
                            res.exit_code,
                            elapsed_ms
                        ));
                    }
                    Err(e) => {
                        mgr_bg
                            .buffer
                            .lock()
                            .unwrap()
                            .mark_error(&job_id_bg, e.clone(), now);
                        append_audit_log(
                            &mgr_bg.cfg,
                            &caller_bg,
                            profile,
                            &job_id_bg,
                            &cmd_bg,
                            None,
                            "error",
                            elapsed_ms,
                        );
                        log_line(&format!(
                            "exec[{}] ({}) -> helper error: {}",
                            profile.as_str(),
                            job_id_bg,
                            e
                        ));
                    }
                }
            }

            let (lock, cv) = &*notify_bg;
            *lock.lock().unwrap() = Some(parsed);
            cv.notify_all();
        });

        let wait_dur = Duration::from_millis(self.cfg.sync_wait_ms);
        let (lock, cv) = &*notify;
        let mut guard = lock.lock().unwrap();
        if !wait_dur.is_zero() && guard.is_none() {
            let (g, _) = cv.wait_timeout_while(guard, wait_dur, |v| v.is_none()).unwrap();
            guard = g;
        }

        if self.buffer.lock().unwrap().is_cancelled(&job_id) {
            return Ok(ExecOutcome::Cancelled { job_id });
        }

        match guard.take() {
            Some(Ok(response)) => Ok(ExecOutcome::Completed { job_id, response }),
            Some(Err(e)) => {
                self.buffer.lock().unwrap().remove_job(&job_id);
                Err(e)
            }
            None => Ok(ExecOutcome::Running { job_id }),
        }
    }

    pub fn get_result(&self, owner_key_id: &str, job_id: &str) -> Option<JobRecord> {
        self.buffer
            .lock()
            .unwrap()
            .get_owned(job_id, owner_key_id, now_unix_secs())
    }

    pub fn cancel_job(&self, owner_key_id: &str, job_id: &str) -> Result<JobRecord, String> {
        let now = now_unix_secs();
        let rec = self
            .buffer
            .lock()
            .unwrap()
            .get_owned(job_id, owner_key_id, now)
            .ok_or_else(|| format!("job not found: {}", job_id))?;

        let transitioned = self.buffer.lock().unwrap().mark_cancelled(job_id, now);
        if transitioned {
            if let Some(handle) = self.active_children.lock().unwrap().get(job_id).cloned() {
                handle.terminate_tree();
            }
        }
        self.buffer
            .lock()
            .unwrap()
            .get_owned(job_id, owner_key_id, now)
            .ok_or_else(|| format!("job not found: {}", job_id))
            .or(Ok(rec))
    }

    /// キルスイッチ・終了時用: 全稼働ワーカーをプロセスツリーごと停止する
    pub fn kill_all(&self) {
        let active: Vec<(String, Arc<WorkerHandle>)> = {
            let guard = self.active_children.lock().unwrap();
            guard.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect()
        };
        let now = now_unix_secs();
        for (job_id, handle) in active {
            self.buffer.lock().unwrap().mark_cancelled(&job_id, now);
            handle.terminate_tree();
        }
    }
}
