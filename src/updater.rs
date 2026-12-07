//! 設定タブの「アップデートを確認」の実処理: GitHub の最新リリースを
//! 確認し、新しければ配布 zip を取得して exe を差し替える。
//! 方式は TouchCursor のアップデート確認・MCP インストールと
//! 同じ (curl.exe で releases/latest のリダイレクト先から
//! タグを読み、zip を取得して tar.exe で展開、実行中でも
//! 差し替えられるよう既存 exe はリネームで退避する)。
//! 版数の解釈や URL の組み立ては lib の update が担い、ここは
//! プロセス起動とファイル操作だけを行う。
//! 呼び出しはピッカーのワーカースレッドから (curl が数十秒
//! 掛かっても GUI を固めないため)。結果の伝達は呼び出し側の
//! 責任で、ここは Result を返すだけにする。

use std::os::windows::process::CommandExt;
use std::path::PathBuf;

use touchcursor_mcp::update;

use crate::config::exe_dir;

/// CREATE_NO_WINDOW: curl / tar のコンソール窓を出さない
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 差し替え対象の exe (配布 zip の中身と一致させる)
const EXE_NAMES: [&str; 2] = ["TouchCursorMCP.exe", "mcp-call.exe"];

/// curl の失敗を 1 つの文面にまとめる (TC の curl_err と同じ:
/// stderr の先頭 200 文字を付ける。バイト単位で切ると
/// マルチバイト文字の途中でパニックするため文字数で切る)
fn curl_err(prefix: &str, out: &std::process::Output) -> String {
    let e = String::from_utf8_lossy(&out.stderr);
    let e = e.trim();
    if e.is_empty() {
        format!("{} (curl 終了コード: {:?})", prefix, out.status.code())
    } else {
        let head: String = e.chars().take(200).collect();
        format!("{}\n{}", prefix, head)
    }
}

fn run_curl(args: &[&str]) -> Result<std::process::Output, String> {
    std::process::Command::new("curl.exe")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("curl.exe を起動できませんでした: {}", e))
}

/// 最新リリースのタグ ("v0.12.0" の形) を取得する。
/// GitHub API は使わない (レート制限回避。TC と同じ流儀)。
/// URL には時刻のクエリを付ける (経路上のキャッシュが古い
/// リダイレクトを返し続けるのを避けるため。TC と同じ対策)
pub fn fetch_latest_tag() -> Result<String, String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!("{}?t={}", update::LATEST_URL, secs);
    let out = run_curl(&[
        "-fsSL",
        "--connect-timeout",
        "10",
        "--max-time",
        "60",
        "-o",
        "NUL",
        "-w",
        "%{url_effective}",
        url.as_str(),
    ])?;
    if !out.status.success() {
        return Err(curl_err("アップデート情報を取得できませんでした", &out));
    }
    let final_url = String::from_utf8_lossy(&out.stdout).trim().to_string();
    update::extract_tag(&final_url).ok_or_else(|| "最新版のタグを読み取れませんでした".to_string())
}

/// 指定タグの zip を取得・展開し、exe を差し替える。
/// 差し替えた exe の名前一覧を返す。実行中の自 exe も、
/// リネーム退避 (現 exe → *.old) の後に新しい exe を置く
/// ことで差し替えられる。退避分の掃除は次回起動時の
/// cleanup_stale_old が行う (実行中プロセスのイメージは
/// 退避名の方に残っているので、その場では消せない)。
/// 差し替えに失敗したら、退避した旧 exe をその場で戻す
/// (ロールバック。失敗したまま置くと exe が消えた状態に
/// なる)。一時フォルダは成功・失敗どちらの経路でも最後に
/// 消す (download_and_replace が担う)
pub fn download_and_replace(tag: &str) -> Result<Vec<String>, String> {
    let dir = std::env::temp_dir().join("TouchCursorMCP-update");
    let result = download_and_replace_in(tag, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn download_and_replace_in(tag: &str, dir: &std::path::Path) -> Result<Vec<String>, String> {
    let dir = dir.to_path_buf();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    let zip = dir.join("TouchCursorMCP.zip");
    let url = update::download_url(tag);
    let dl = run_curl(&[
        "-fsSL",
        "--connect-timeout",
        "10",
        "--max-time",
        "300",
        "-o",
        zip.to_str().unwrap_or(""),
        &url,
    ])?;
    if !dl.status.success() {
        return Err(curl_err("ダウンロードに失敗しました", &dl));
    }
    let ex = std::process::Command::new("tar.exe")
        .args(["-xf", zip.to_str().unwrap_or(""), "-C", dir.to_str().unwrap_or("")])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("tar.exe を起動できませんでした: {}", e))?;
    if !ex.success() {
        return Err("展開に失敗しました".to_string());
    }
    // 実行中でも差し替えられるよう、既存の exe はリネームで退ける
    // (TC の install_mcp と同じ手順)。退避に失敗したらそこで
    // やめる (退避できない = 差し替え先を掴まれている等で、
    // 続けても中途半端な状態になるだけ)。配置に失敗したら
    // 退避した旧 exe を戻してから失敗を返す
    let mut placed: Vec<String> = Vec::new();
    for name in EXE_NAMES {
        let srcf = dir.join(name);
        if !srcf.exists() {
            continue;
        }
        let dst: PathBuf = exe_dir().join(name);
        let old = dst.with_extension("old");
        let mut backed_up = false;
        if dst.exists() {
            let _ = std::fs::remove_file(&old);
            if std::fs::rename(&dst, &old).is_err() {
                return Err(format!("{} を退避できませんでした", name));
            }
            backed_up = true;
        }
        if std::fs::copy(&srcf, &dst).is_err() {
            if backed_up {
                // ロールバック: 部分コピーの残骸を消してから
                // 旧 exe を元の名前へ戻す
                let _ = std::fs::remove_file(&dst);
                let _ = std::fs::rename(&old, &dst);
            }
            return Err("exe の配置に失敗しました".to_string());
        }
        placed.push(name.to_string());
    }
    if placed.is_empty() {
        return Err("zip の中に exe が見つかりませんでした".to_string());
    }
    Ok(placed)
}

/// 起動時の掃除: 更新で退避した *.old が残っていたら消す。
/// 前回プロセスが終わっていれば消せるはずで、消せなければ
/// (まだ掴まれている等) 無言で諦める (次回また試す)
pub fn cleanup_stale_old() {
    for name in EXE_NAMES {
        let old = exe_dir().join(name).with_extension("old");
        if old.exists() {
            let _ = std::fs::remove_file(&old);
        }
    }
}
