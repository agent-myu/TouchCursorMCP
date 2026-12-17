//! コマンド設定窓の OS 依存ヘルパー (外部コマンド実行・厳格 ACL・known_hosts 指紋キャッシュ)。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use touchcursor_mcp::shell::{
    extract_known_hosts_for_host, parse_known_hosts_fingerprint, parse_whoami_user_sid,
    verify_strict_icacls_output,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// known_hosts 指紋キャッシュ: (path, host:port, raw_content, parsed_fp)
static SHELL_KH_CACHE: Mutex<Option<(PathBuf, String, String, Option<String>)>> = Mutex::new(None);

pub(super) fn invalidate_kh_cache() {
    *SHELL_KH_CACHE.lock().unwrap() = None;
}

pub(super) fn find_system_exe(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(root) = std::env::var("SystemRoot") {
            let sys_ssh = PathBuf::from(&root).join("System32").join("OpenSSH").join(name);
            if sys_ssh.exists() {
                return sys_ssh;
            }
            let sys32 = PathBuf::from(&root).join("System32").join(name);
            if sys32.exists() {
                return sys32;
            }
        }
    }
    PathBuf::from(name)
}

pub(super) fn command_exists_in_path(exe_name: &str) -> bool {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            if dir.join(exe_name).is_file() {
                return true;
            }
        }
    }
    false
}

pub(super) fn run_hidden_cmd(exe: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output()
        .map_err(|e| format!("{} 実行失敗: {}", exe.display(), e))
}

/// 非対話・タイムアウト付きで外部コマンドを実行する (`ssh-keygen -y` や `ssh` フォールバック用)。
/// パスフレーズ入力待ちや無応答ホストで UI スレッドが固まらないように保護する (#44, #45)。
pub(super) fn run_hidden_cmd_timeout(
    exe: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{} 実行失敗: {}", exe.display(), e))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout_pipe {
            let _ = s.take(256 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let err_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stderr_pipe {
            let _ = s.take(256 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_h.join();
                    let _ = err_h.join();
                    return Err(format!("{} がタイムアウトしました ({}秒)", exe.display(), timeout.as_secs()));
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = out_h.join();
                let _ = err_h.join();
                return Err(format!("{} 待機失敗: {}", exe.display(), e));
            }
        }
    };
    let stdout = out_h.join().unwrap_or_default();
    let stderr = err_h.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// 指定ファイルを `ssh-keygen -lf` で解析して指紋サマリを返す
pub(super) fn read_known_hosts_fingerprint_uncached(kh_path: &Path) -> Option<String> {
    if !kh_path.exists() {
        return None;
    }
    let text = std::fs::read_to_string(kh_path).ok()?;
    if !text
        .lines()
        .any(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
    {
        return None;
    }
    let keygen = find_system_exe("ssh-keygen.exe");
    let path_str = kh_path.to_string_lossy().to_string();
    let out = run_hidden_cmd(&keygen, &["-lf", &path_str]).ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = crate::win32::decode_console_bytes(&out.stdout);
    parse_known_hosts_fingerprint(&stdout)
}

/// known_hosts から特定 `host:port` 分の行だけを抽出して指紋を返す (一時ファイル経由・キャッシュ付き)
pub(super) fn read_known_hosts_fingerprint_for_host_cached(
    kh_path: &Path,
    host: &str,
    port: u16,
) -> Option<String> {
    let content = std::fs::read_to_string(kh_path).unwrap_or_default();
    let host_key = format!("{}:{}", host, port);
    {
        let cache = SHELL_KH_CACHE.lock().unwrap();
        if let Some((cached_path, cached_host, cached_content, cached_fp)) = cache.as_ref() {
            if cached_path == kh_path && cached_host == &host_key && cached_content == &content {
                return cached_fp.clone();
            }
        }
    }
    let extracted = extract_known_hosts_for_host(&content, host, port);
    let fp = if extracted.is_empty() {
        None
    } else {
        let tmp = kh_path.with_extension("fp.tmp");
        let res = if std::fs::write(&tmp, &extracted).is_ok() {
            let v = read_known_hosts_fingerprint_uncached(&tmp);
            let _ = std::fs::remove_file(&tmp);
            v
        } else {
            None
        };
        res
    };
    *SHELL_KH_CACHE.lock().unwrap() = Some((kh_path.to_path_buf(), host_key, content, fp.clone()));
    fp
}

/// 特定 `host:port` の指紋をキャッシュ抜きで取得する (ホスト鍵上書き前の比較用)
pub(super) fn read_known_hosts_fingerprint_for_host_uncached(
    kh_path: &Path,
    host: &str,
    port: u16,
) -> Option<String> {
    let content = std::fs::read_to_string(kh_path).ok()?;
    let extracted = extract_known_hosts_for_host(&content, host, port);
    if extracted.is_empty() {
        return None;
    }
    let tmp = kh_path.with_extension("fp.tmp");
    let res = if std::fs::write(&tmp, &extracted).is_ok() {
        let v = read_known_hosts_fingerprint_uncached(&tmp);
        let _ = std::fs::remove_file(&tmp);
        v
    } else {
        None
    };
    res
}

fn current_user_sid() -> Result<String, String> {
    let whoami = find_system_exe("whoami.exe");
    let out = run_hidden_cmd(&whoami, &["/user", "/fo", "csv", "/nh"])?;
    if !out.status.success() {
        return Err("whoami /user の実行に失敗しました".into());
    }
    let stdout = crate::win32::decode_console_bytes(&out.stdout);
    parse_whoami_user_sid(&stdout)
        .ok_or_else(|| "現在ユーザーの SID を取得できませんでした".into())
}

pub(super) fn apply_strict_key_acl(
    target: &Path,
    mgr: &crate::shell_jobs::ShellManager,
) -> Result<(), String> {
    let icacls = find_system_exe("icacls.exe");
    let sid = current_user_sid()?;
    let grant_user = format!("*{}:(F)", sid);
    let target_str = target.to_string_lossy().to_string();
    let reset_out = run_hidden_cmd(&icacls, &[&target_str, "/reset"])?;
    if !reset_out.status.success() {
        let err = crate::win32::decode_console_bytes(&reset_out.stderr);
        let out_s = crate::win32::decode_console_bytes(&reset_out.stdout);
        return Err(format!("icacls /reset 失敗: {} {}", out_s.trim(), err.trim()));
    }
    let out = run_hidden_cmd(
        &icacls,
        &[&target_str, "/inheritance:r", "/grant:r", &grant_user, "*S-1-5-18:(F)"],
    )?;
    if !out.status.success() {
        let err = crate::win32::decode_console_bytes(&out.stderr);
        let out_s = crate::win32::decode_console_bytes(&out.stdout);
        return Err(format!("icacls 失敗: {} {}", out_s.trim(), err.trim()));
    }
    let verify = run_hidden_cmd(&icacls, &[&target_str])?;
    if !verify.status.success() {
        return Err(format!("ACL 検証コマンド失敗 ({})", target_str));
    }
    let v_out = crate::win32::decode_console_bytes(&verify.stdout);
    if let Err(reason) = verify_strict_icacls_output(&v_out, &target_str) {
        return Err(format!("ACL 検証失敗 ({}): {}", target_str, reason));
    }
    mgr.push_shell_log(&format!("ACL 設定・検証OK ({} + SYSTEM のみ): {}", sid, target_str));
    Ok(())
}

/// 一時ファイル (`tmp`) をバックアップ退避・ロールバック付きで `target` へ差し替える。
pub(super) fn replace_file_with_backup(
    tmp: &Path,
    target: &Path,
    bak: &Path,
    label: &str,
) -> Result<(), String> {
    let _ = std::fs::remove_file(bak);
    let had_old = target.exists();
    if had_old {
        if let Err(e) = std::fs::rename(target, bak) {
            let _ = std::fs::remove_file(tmp);
            return Err(format!("既存 {} の退避失敗: {}", label, e));
        }
    }
    if let Err(e) = std::fs::rename(tmp, target) {
        if had_old {
            let _ = std::fs::rename(bak, target);
        }
        let _ = std::fs::remove_file(tmp);
        return Err(format!("{} の反映失敗: {}", label, e));
    }
    let _ = std::fs::remove_file(bak);
    Ok(())
}

/// 秘密鍵・公開鍵ペアをバックアップ退避・ロールバック付きで差し替える。
pub(super) fn replace_key_pair_with_backup(
    tmp_key: &Path,
    tmp_pub: &Path,
    key_path: &Path,
    pub_path: &Path,
    bak_key: &Path,
    bak_pub: &Path,
) -> Result<(), String> {
    let _ = std::fs::remove_file(bak_key);
    let _ = std::fs::remove_file(bak_pub);
    let had_old_key = key_path.exists();
    let had_old_pub = pub_path.exists();
    if had_old_key {
        if let Err(e) = std::fs::rename(key_path, bak_key) {
            let _ = std::fs::remove_file(tmp_key);
            let _ = std::fs::remove_file(tmp_pub);
            return Err(format!("旧秘密鍵の退避失敗: {}", e));
        }
    }
    if had_old_pub {
        let _ = std::fs::rename(pub_path, bak_pub);
    }
    if let Err(e) = std::fs::rename(tmp_key, key_path) {
        if had_old_key {
            let _ = std::fs::rename(bak_key, key_path);
        }
        if had_old_pub {
            let _ = std::fs::rename(bak_pub, pub_path);
        }
        let _ = std::fs::remove_file(tmp_key);
        let _ = std::fs::remove_file(tmp_pub);
        return Err(format!("秘密鍵の反映失敗: {}", e));
    }
    let _ = std::fs::rename(tmp_pub, pub_path);
    let _ = std::fs::remove_file(bak_key);
    let _ = std::fs::remove_file(bak_pub);
    Ok(())
}
