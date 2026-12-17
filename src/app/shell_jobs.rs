//! リスナー側のシェルジョブ管理・リングバッファ・監査ログ・専用ログ・接続テスト。
//!
//! ワーカー (`--shell-helper`) を最大 `max_workers` 並列まで起動し、
//! 短時間 (`sync_wait_ms`) は同期で待ってそのまま結果を返す。
//! それを超えた場合は `running` + `job_id` を返してバックグラウンドで
//! 完了させ、結果をメモリ内リングバッファに溜めて `exec_result` で取り出す。

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use touchcursor_mcp::netprofile::sanitize_for_log;
use touchcursor_mcp::shell::{
    format_stderr_head, is_local_target, known_hosts_has_host, ExecMode, HelperRequest,
    HelperResponse, JobBuffer, JobRecord, ShellConfig, MAX_STDERR_HEAD_CHARS,
};

use crate::config::exe_dir;
use crate::state::log_line;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// コマンド設定窓のログタブが保持する最大行数
const MAX_SHELL_LOG_LINES: usize = 200;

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

fn now_hms_jst() -> String {
    let jst = now_unix_secs() + 9 * 3600;
    let secs = jst % 86400;
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

static JOB_ID_FALLBACK_SEQ: AtomicU64 = AtomicU64::new(1);

fn generate_job_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    } else {
        let seq = JOB_ID_FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed);
        format!("{:x}-{:x}", now_unix_secs(), seq)
    }
}

pub fn resolve_exe_relative(p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        exe_dir().join(path)
    }
}

fn resolve_audit_path(cfg: &ShellConfig) -> PathBuf {
    resolve_exe_relative(&cfg.audit_log_file)
}

fn known_hosts_is_pinned_for_host(cfg: &ShellConfig, host: &str, port: u16) -> bool {
    let p = resolve_exe_relative(&cfg.known_hosts_file);
    std::fs::read_to_string(&p)
        .map(|s| known_hosts_has_host(&s, host, port))
        .unwrap_or(false)
}

fn append_audit_log(
    cfg: &ShellConfig,
    mode: ExecMode,
    caller_name: &str,
    target: &str,
    job_id: &str,
    command: &str,
    exit_code: Option<i32>,
    status: &str,
    elapsed_ms: u128,
    stderr_head: Option<&str>,
) {
    let path = resolve_audit_path(cfg);
    let ts = touchcursor_mcp::authledger::format_added_at(now_unix_secs() as i64);
    let cmd_clean = sanitize_for_log(command, 512);
    let who = sanitize_for_log(caller_name, 64);
    let mut obj = serde_json::Map::new();
    obj.insert("ts".into(), serde_json::json!(ts));
    obj.insert("job_id".into(), serde_json::json!(job_id));
    obj.insert("mode".into(), serde_json::json!(mode.as_str()));
    obj.insert("caller".into(), serde_json::json!(who));
    obj.insert("target".into(), serde_json::json!(target));
    obj.insert("shell_user".into(), serde_json::json!(target));
    obj.insert("status".into(), serde_json::json!(status));
    obj.insert("exit_code".into(), serde_json::json!(exit_code));
    obj.insert("elapsed_ms".into(), serde_json::json!(elapsed_ms));
    obj.insert("command".into(), serde_json::json!(cmd_clean));
    if let Some(sh) = stderr_head {
        obj.insert("stderr_head".into(), serde_json::json!(sh));
    }
    let line = serde_json::Value::Object(obj).to_string();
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

fn current_shell_ini_stamp() -> Option<(Option<std::time::SystemTime>, u64)> {
    let meta = std::fs::metadata(crate::config::shell_ini_path()).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

pub struct ShellManager {
    pub cfg: Mutex<ShellConfig>,
    last_ini_stamp: Mutex<Option<(Option<std::time::SystemTime>, u64)>>,
    buffer: Mutex<JobBuffer>,
    active_children: Mutex<HashMap<String, Arc<WorkerHandle>>>,
    shell_log: Mutex<VecDeque<String>>,
    shell_log_seq: AtomicU64,
    test_running: AtomicBool,
}

impl ShellManager {
    pub fn new(cfg: ShellConfig) -> Self {
        let buffer = JobBuffer::new(cfg.max_jobs_retained, cfg.job_ttl_secs);
        Self {
            cfg: Mutex::new(cfg),
            last_ini_stamp: Mutex::new(current_shell_ini_stamp()),
            buffer: Mutex::new(buffer),
            active_children: Mutex::new(HashMap::new()),
            shell_log: Mutex::new(VecDeque::new()),
            shell_log_seq: AtomicU64::new(0),
            test_running: AtomicBool::new(false),
        }
    }

    pub fn get_config(&self) -> ShellConfig {
        self.cfg.lock().unwrap().clone()
    }

    pub fn set_config(&self, cfg: ShellConfig) {
        *self.cfg.lock().unwrap() = cfg;
    }

    pub fn is_enabled(&self) -> bool {
        self.cfg.lock().unwrap().enabled
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.cfg.lock().unwrap().enabled = enabled;
    }

    /// UI からの保存直後にスタンプを同期する (不要な再読込ログを防ぐ)
    pub fn mark_ini_synced(&self) {
        *self.last_ini_stamp.lock().unwrap() = current_shell_ini_stamp();
    }

    /// `mcp-shell.ini` の更新時刻・サイズが変わっていれば自動再読込する (#46)。
    /// 設定内容が実際に変わった場合のみ `true` を返す。
    pub fn reload_config_if_changed(&self) -> bool {
        let stamp = current_shell_ini_stamp();
        {
            let last = self.last_ini_stamp.lock().unwrap();
            if *last == stamp {
                return false;
            }
        }
        let Some((new_cfg, locked_stamp)) = crate::config::reload_shell_config_if_present() else {
            return false;
        };
        *self.last_ini_stamp.lock().unwrap() = locked_stamp;
        let (changed, disabled_now) = {
            let mut guard = self.cfg.lock().unwrap();
            if *guard == new_cfg {
                (false, false)
            } else {
                let was_enabled = guard.enabled;
                *guard = new_cfg;
                (true, was_enabled && !guard.enabled)
            }
        };
        if disabled_now {
            self.kill_all();
        }
        if changed {
            let msg = "[設定] mcp-shell.ini の変更を自動再読込しました";
            log_line(msg);
            self.push_shell_log(msg);
        }
        changed
    }


    pub fn push_shell_log(&self, msg: &str) {
        let entry = format!("[{}] {}", now_hms_jst(), msg);
        let mut q = self.shell_log.lock().unwrap();
        while q.len() >= MAX_SHELL_LOG_LINES {
            q.pop_front();
        }
        q.push_back(entry);
        self.shell_log_seq.fetch_add(1, Ordering::SeqCst);
    }

    pub fn shell_log_seq(&self) -> u64 {
        self.shell_log_seq.load(Ordering::SeqCst)
    }

    pub fn shell_log_text(&self) -> String {
        let q = self.shell_log.lock().unwrap();
        q.iter().cloned().collect::<Vec<_>>().join("\r\n")
    }

    #[allow(dead_code)]
    pub fn active_count(&self) -> usize {
        self.active_children.lock().unwrap().len()
    }

    pub fn start_exec(
        self: &Arc<Self>,
        owner_key_id: &str,
        caller_name: &str,
        shell_user: &str,
        command: &str,
    ) -> Result<ExecOutcome, String> {

        self.reload_config_if_changed();
        let cfg = self.get_config();
        if !cfg.enabled {
            return Err("command execution is disabled (enable it on the Public tab)".into());
        }
        let (mode, target_label, req) = if is_local_target(shell_user) {
            let req = HelperRequest {
                mode: "local".into(),
                host: String::new(),
                port: 0,
                user: String::new(),
                key_file: String::new(),
                known_hosts_file: String::new(),
                shell: cfg.local_shell.clone(),
                command: command.to_string(),
                timeout_ms: cfg.job_timeout_ms,
                max_output_bytes: cfg.max_output_bytes,
            };
            (ExecMode::Local, "local".to_string(), req)
        } else {
            let Some(entry) = cfg.find_target(shell_user).cloned() else {
                let msg = format!(
                    "接続先 '{}' がコマンド設定に登録されていません (target not configured)",
                    shell_user
                );
                log_line(&format!("exec[remote:{}] refused: {}", shell_user, msg));
                self.push_shell_log(&format!("[リモート] exec[{}] 拒否: {}", shell_user, msg));
                return Err(msg);
            };
            if !known_hosts_is_pinned_for_host(&cfg, &entry.host, entry.port) {
                let msg = format!(
                    "ホスト鍵が未固定です ({}:{})。コマンド設定窓で「ホスト鍵を取得」を実行してください (known_hosts not pinned)",
                    entry.host, entry.port
                );
                log_line(&format!("exec[remote:{}] refused: known_hosts not pinned", entry.target_id()));
                self.push_shell_log(&format!("[リモート] exec[{}] 拒否: {}", entry.target_id(), msg));
                return Err(msg);
            }
            let tid = entry.target_id();
            let req = HelperRequest {
                mode: "remote".into(),
                host: entry.host.clone(),
                port: entry.port,
                user: entry.user.clone(),
                key_file: entry.key_file.clone(),
                known_hosts_file: cfg.known_hosts_file.clone(),
                shell: entry.effective_shell(&cfg.default_shell).to_string(),
                command: command.to_string(),
                timeout_ms: cfg.job_timeout_ms,
                max_output_bytes: cfg.max_output_bytes,
            };
            (ExecMode::Remote, tid, req)
        };

        let job_id = generate_job_id();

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

        self.buffer.lock().unwrap().insert_running(
            job_id.clone(),
            owner_key_id.to_string(),
            target_label.clone(),
            now_unix_secs(),
        );

        let (worker_handle, child_stdin): (Arc<WorkerHandle>, Option<std::process::ChildStdin>) = {
            let mut active = self.active_children.lock().unwrap();
            if active.len() >= cfg.max_workers {
                drop(active);
                self.buffer.lock().unwrap().remove_job(&job_id);
                return Err(format!(
                    "too many concurrent shell workers (limit {})",
                    cfg.max_workers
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

        let cmd_head = sanitize_for_log(command, 80);
        let who_clean = sanitize_for_log(caller_name, 64);
        self.push_shell_log(&format!(
            "[{}] exec[{}] ({}) 開始 ({}): {}",
            mode.log_tag(), target_label, job_id, who_clean, cmd_head
        ));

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
        let user_bg = target_label.clone();
        let mode_bg = mode;
        let cmd_bg = command.to_string();
        let cfg_bg = cfg.clone();
        let started = Instant::now();

        std::thread::spawn(move || {
            let stdout_pipe = {
                let mut guard = worker_handle.child.lock().unwrap();
                guard.as_mut().and_then(|c| c.stdout.take())
            };
            let max_ipc = (cfg_bg.max_output_bytes.saturating_mul(4)).saturating_add(65_536) as u64;
            let mut raw = String::new();
            if let Some(s) = stdout_pipe {
                use std::io::Read;
                let _ = s.take(max_ipc).read_to_string(&mut raw);
            }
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
                    &cfg_bg,
                    mode_bg,
                    &caller_bg,
                    &user_bg,
                    &job_id_bg,
                    &cmd_bg,
                    None,
                    "cancelled",
                    elapsed_ms,
                    None,
                );
                let line = format!("[{}] exec[{}] ({}) -> cancelled ({}ms)", mode_bg.log_tag(), user_bg, job_id_bg, elapsed_ms);
                log_line(&line);
                mgr_bg.push_shell_log(&line);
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
                        let failed = res.exit_code != 0 || res.timed_out || res.error.is_some();
                        let stderr_head = if failed {
                            format_stderr_head(&res.stderr, MAX_STDERR_HEAD_CHARS).or_else(|| {
                                res.error
                                    .as_deref()
                                    .and_then(|e| format_stderr_head(e, MAX_STDERR_HEAD_CHARS))
                            })
                        } else {
                            None
                        };
                        mgr_bg
                            .buffer
                            .lock()
                            .unwrap()
                            .finish_with_response(&job_id_bg, res.clone(), now);
                        append_audit_log(
                            &cfg_bg,
                            mode_bg,
                            &caller_bg,
                            &user_bg,
                            &job_id_bg,
                            &cmd_bg,
                            Some(res.exit_code),
                            st,
                            elapsed_ms,
                            stderr_head.as_deref(),
                        );
                        let line = match &stderr_head {
                            Some(sh) => format!(
                                "[{}] exec[{}] ({}) -> {} (exit={}, {}ms): {}",
                                mode_bg.log_tag(), user_bg, job_id_bg, st, res.exit_code, elapsed_ms, sh
                            ),
                            None => format!(
                                "[{}] exec[{}] ({}) -> {} (exit={}, {}ms)",
                                mode_bg.log_tag(), user_bg, job_id_bg, st, res.exit_code, elapsed_ms
                            ),
                        };
                        log_line(&line);
                        mgr_bg.push_shell_log(&line);
                    }
                    Err(e) => {
                        let stderr_head = format_stderr_head(e, MAX_STDERR_HEAD_CHARS);
                        mgr_bg
                            .buffer
                            .lock()
                            .unwrap()
                            .mark_error(&job_id_bg, e.clone(), now);
                        append_audit_log(
                            &cfg_bg,
                            mode_bg,
                            &caller_bg,
                            &user_bg,
                            &job_id_bg,
                            &cmd_bg,
                            None,
                            "error",
                            elapsed_ms,
                            stderr_head.as_deref(),
                        );
                        let line = format!("[{}] exec[{}] ({}) -> helper error: {}", mode_bg.log_tag(), user_bg, job_id_bg, e);
                        log_line(&line);
                        mgr_bg.push_shell_log(&line);
                    }
                }
            }

            let (lock, cv) = &*notify_bg;
            *lock.lock().unwrap() = Some(parsed);
            cv.notify_all();
        });

        let wait_dur = Duration::from_millis(cfg.sync_wait_ms);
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

    /// コマンド設定窓からの接続テスト (`whoami` 固定)
    pub fn is_test_running(&self) -> bool {
        self.test_running.load(Ordering::SeqCst)
    }

    pub fn run_connection_test(&self, user: &str) -> Result<String, String> {
        if self
            .test_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("接続テストは既に実行中です。完了までお待ちください".into());
        }
        struct ResetFlag<'a>(&'a AtomicBool);
        impl Drop for ResetFlag<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _test_guard = ResetFlag(&self.test_running);

        self.reload_config_if_changed();
        let cfg = self.get_config();
        let req = if is_local_target(user) {
            HelperRequest {
                mode: "local".into(),
                host: String::new(),
                port: 0,
                user: String::new(),
                key_file: String::new(),
                known_hosts_file: String::new(),
                shell: cfg.local_shell.clone(),
                command: "whoami".to_string(),
                timeout_ms: 10_000,
                max_output_bytes: 8_192,
            }
        } else {
            let Some(entry) = cfg.find_target(user).cloned() else {
                return Err(format!("接続先 '{}' が登録されていません", user));
            };
            let key_path = resolve_exe_relative(&entry.key_file);
            if !key_path.exists() {
                return Err(format!(
                    "接続用の秘密鍵がありません ({})。先に「鍵を生成」または「既存の鍵を選ぶ」を実行してください",
                    entry.key_file
                ));
            }
            if !known_hosts_is_pinned_for_host(&cfg, &entry.host, entry.port) {
                return Err(format!(
                    "ホスト鍵が未固定です ({}:{})。先に「ホスト鍵を取得」を実行してください",
                    entry.host, entry.port
                ));
            }
            HelperRequest {
                mode: "remote".into(),
                host: entry.host,
                port: entry.port,
                user: entry.user,
                key_file: entry.key_file,
                known_hosts_file: cfg.known_hosts_file.clone(),
                shell: entry.shell.clone().unwrap_or_else(|| cfg.default_shell.clone()),
                command: "whoami".to_string(),
                timeout_ms: 10_000,
                max_output_bytes: 8_192,
            }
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

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn --shell-helper: {}", e))?;
        let _job_guard = JobObjectGuard::create_and_assign(&child);
        if let Some(mut stdin_pipe) = child.stdin.take() {
            let payload = req.to_json_string();
            let _ = stdin_pipe.write_all(payload.as_bytes());
            let _ = stdin_pipe.flush();
        }
        let mut raw = String::new();
        if let Some(stdout_pipe) = child.stdout.take() {
            use std::io::Read;
            let _ = stdout_pipe.take(65_536).read_to_string(&mut raw);
        }
        let _ = child.wait();

        let res = HelperResponse::from_json_str(raw.trim())?;
        if res.exit_code == 0 && !res.timed_out && res.error.is_none() {
            let out = res.stdout.trim().to_string();
            Ok(if out.is_empty() { "(ok)".into() } else { out })
        } else {
            let detail = format_stderr_head(&res.stderr, MAX_STDERR_HEAD_CHARS)
                .or_else(|| {
                    res.error
                        .as_deref()
                        .and_then(|e| format_stderr_head(e, MAX_STDERR_HEAD_CHARS))
                })
                .unwrap_or_else(|| format!("exit={}", res.exit_code));
            Err(format!("exit={} : {}", res.exit_code, detail))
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

    /// 指定 OS ユーザーで稼働中のジョブをプロセスツリーごと停止する
    pub fn kill_by_user(&self, shell_user: &str) {
        let ids = self.buffer.lock().unwrap().running_job_ids_by_user(shell_user);
        self.kill_job_ids(&ids);
    }

    /// 指定トークン (owner_key_id) が稼働中のジョブをプロセスツリーごと停止する
    pub fn kill_by_owner(&self, owner_key_id: &str) {
        let ids = self.buffer.lock().unwrap().running_job_ids_by_owner(owner_key_id);
        self.kill_job_ids(&ids);
    }

    fn kill_job_ids(&self, job_ids: &[String]) {
        let now = now_unix_secs();
        for job_id in job_ids {
            self.buffer.lock().unwrap().mark_cancelled(job_id, now);
            if let Some(handle) = self.active_children.lock().unwrap().get(job_id).cloned() {
                handle.terminate_tree();
            }
        }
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
