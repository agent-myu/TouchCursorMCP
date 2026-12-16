//! ワーカープロセス (`--shell-helper`)。
//!
//! 親 (リスナー) から stdin で 1 本の HelperRequest JSON を受け取り、
//! Windows 標準の ssh.exe を固定ハードニングオプション付きで起動して
//! 結果を stdout に 1 本の HelperResponse JSON として返す。
//! 秘密鍵のパス参照と ssh.exe 実行はこの使い捨てプロセスだけに閉じ、
//! 完了したら即座に終了する。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use touchcursor_mcp::shell::{
    build_local_shell_args, build_shell_stdin_payload, build_ssh_args, truncate_output,
    HelperRequest, HelperResponse,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn resolve_path(p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        exe_dir().join(path)
    }
}

fn local_shell_executable(exe_name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(root) = std::env::var("SystemRoot") {
            let candidates: Vec<PathBuf> = match exe_name {
                "cmd.exe" => vec![PathBuf::from(&root).join("System32").join("cmd.exe")],
                "powershell.exe" => vec![PathBuf::from(&root)
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe")],
                _ => Vec::new(),
            };
            for c in candidates {
                if c.exists() {
                    return c;
                }
            }
        }
        PathBuf::from(exe_name)
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(exe_name)
    }
}

fn ssh_executable() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(root) = std::env::var("SystemRoot") {
            let sys = PathBuf::from(root)
                .join("System32")
                .join("OpenSSH")
                .join("ssh.exe");
            if sys.exists() {
                return sys;
            }
        }
        PathBuf::from("ssh.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("ssh")
    }
}

fn read_capped<R: Read + Send + 'static>(mut r: R, cap: usize) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < cap {
                        let take = n.min(cap - buf.len());
                        buf.extend_from_slice(&chunk[..take]);
                    }
                    // cap を超えてもパイプ詰まりを防ぐため最後までドレインする
                }
            }
        }
        buf
    })
}

fn emit_response(res: &HelperResponse) {
    let mut out = std::io::stdout();
    let _ = out.write_all(res.to_json_string().as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

pub fn run() {
    let mut input = String::new();
    let mut stdin = std::io::stdin().take(1024 * 1024);
    if let Err(e) = stdin.read_to_string(&mut input) {
        emit_response(&HelperResponse {
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
            timed_out: false,
            error: Some(format!("failed to read helper stdin: {}", e)),
        });
        return;
    }

    let mut req = match HelperRequest::from_json_str(input.trim()) {
        Ok(r) => r,
        Err(e) => {
            emit_response(&HelperResponse {
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                error: Some(e),
            });
            return;
        }
    };

    let mut cmd = if req.is_local() {
        let (exe_name, local_args) = build_local_shell_args(&req.shell);
        let mut c = Command::new(local_shell_executable(exe_name));
        c.args(&local_args);
        c
    } else {
        req.key_file = resolve_path(&req.key_file).to_string_lossy().into_owned();
        req.known_hosts_file = resolve_path(&req.known_hosts_file)
            .to_string_lossy()
            .into_owned();
        let args = build_ssh_args(&req);
        let mut c = Command::new(ssh_executable());
        c.args(&args);
        c
    };
    cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            emit_response(&HelperResponse {
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                truncated: false,
                timed_out: false,
                error: Some(format!("failed to spawn command runner: {}", e)),
            });
            return;
        }
    };

    // stdout / stderr のドレインスレッドを先に起こし、stdin 書き込みも別スレッドに
    // 逃がすことで 4KB 超のコマンド送信時でもパイプ詰まりやタイムアウト無効化を防ぐ。
    let read_cap = req.max_output_bytes.saturating_add(1);
    let out_handle = child.stdout.take().map(|s| read_capped(s, read_cap));
    let err_handle = child.stderr.take().map(|s| read_capped(s, read_cap));

    let stdin_handle = child.stdin.take().map(|mut child_stdin| {
        let payload = build_shell_stdin_payload(&req.shell, &req.command);
        std::thread::spawn(move || {
            let _ = child_stdin.write_all(payload.as_bytes());
            let _ = child_stdin.flush();
            // drop して EOF を送り、コマンド終了で ssh.exe が抜けるようにする
        })
    });

    let deadline = Instant::now() + Duration::from_millis(req.timeout_ms);
    let mut timed_out = false;
    let mut exit_code = -1i32;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                emit_response(&HelperResponse {
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    truncated: false,
                    timed_out: false,
                    error: Some(format!("wait failed: {}", e)),
                });
                return;
            }
        }
    }

    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    let raw_out = out_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let raw_err = err_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    let dec_out = crate::win32::decode_console_bytes(&raw_out);
    let dec_err = crate::win32::decode_console_bytes(&raw_err);
    let raw_truncated = raw_out.len() > req.max_output_bytes || raw_err.len() > req.max_output_bytes;
    let (stdout, stderr, dec_truncated) =
        truncate_output(dec_out.as_bytes(), dec_err.as_bytes(), req.max_output_bytes);
    let truncated = raw_truncated || dec_truncated;

    emit_response(&HelperResponse {
        exit_code,
        stdout,
        stderr,
        truncated,
        timed_out,
        error: if timed_out {
            Some("command timed out".into())
        } else {
            None
        },
    });
}
