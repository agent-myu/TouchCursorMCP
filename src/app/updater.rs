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

/// System32 配下の exe の絶対パス (H-2)。裸名で起動すると
/// カレントディレクトリや PATH の汚染で別物を掴まされる
/// ため、SystemRoot (未設定時は C:\Windows) から組み立てる
fn system32_exe(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join(name)
}

fn run_curl(args: &[&str]) -> Result<std::process::Output, String> {
    // HTTPS のみ許可する (H-2): リダイレクト先も含め、http へ
    // 落とされる経路を塞ぐ
    std::process::Command::new(system32_exe("curl.exe"))
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(args)
        // 標準入出力は継承しない: Windows サブシステム＋
        // コンソール無しの状態では親の std ハンドルが無効で、
        // 継承させると CreateProcess が ERROR_INVALID_HANDLE
        // (os error 6) で失敗する (実機で tar 起動時に発生)
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("curl.exe を起動できませんでした: {}", e))
}

/// 最新リリースのタグ ("v0.12.0" の形) を取得する。
/// GitHub API は使わない (レート制限回避。TC と同じ流儀)。
/// URL には時刻のクエリを付ける (経路上のキャッシュが古い
/// リダイレクトを返し続けるのを避けるため。TC と同じ対策)
pub fn fetch_latest_tag(include_rc: bool) -> Result<String, String> {
    if include_rc {
        return fetch_latest_tag_including_rc();
    }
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

/// RC 込みの最新タグを Atom フィードから取得する。
/// releases/latest は prerelease (RC) を除外するため、
/// 持ち主が「RC 版も対象にする」を有効にしたときだけ使う
fn fetch_latest_tag_including_rc() -> Result<String, String> {
    // 経路上のキャッシュが古いフィードを返し続けるのを
    // 避けるため、latest 取得と同じく時刻クエリを付ける
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let url = format!("{}?t={}", update::RELEASES_ATOM_URL, secs);
    let out = run_curl(&[
        "-fsSL",
        "--connect-timeout",
        "10",
        "--max-time",
        "60",
        url.as_str(),
    ])?;
    if !out.status.success() {
        return Err(curl_err("アップデート情報を取得できませんでした", &out));
    }
    let atom = String::from_utf8_lossy(&out.stdout);
    update::extract_tag_from_atom(&atom)
        .ok_or_else(|| "最新版のタグを読み取れませんでした".to_string())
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
    // 一時フォルダは固有名にする (H-2): 固定名だと、別
    // プロセスが先回りして中身を仕込む・競合する余地がある。
    // OS 乱数のサフィックスで名前を予測不能にし、create_dir
    // (既存ならエラー) で「自分が作った空フォルダ」である
    // ことを保証する。衝突したら名前を変えて数回だけ粘る
    let mut dir = None;
    for _ in 0..8 {
        let mut bytes = [0u8; 8];
        if getrandom::fill(&mut bytes).is_err() {
            break;
        }
        let suffix: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
        let candidate = std::env::temp_dir().join(format!(
            "TouchCursorMCP-update-{}-{}",
            std::process::id(),
            suffix
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                dir = Some(candidate);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!("一時フォルダを作成できませんでした: {}", e));
            }
        }
    }
    let Some(dir) = dir else {
        return Err("一時フォルダを作成できませんでした".to_string());
    };
    let result = download_and_replace_in(tag, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn download_and_replace_in(tag: &str, dir: &std::path::Path) -> Result<Vec<String>, String> {
    // dir は呼び出し側が作ったばかりの空フォルダ (上記参照)
    let dir = dir.to_path_buf();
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
    let ex = std::process::Command::new(system32_exe("tar.exe"))
        .args(["-xf", zip.to_str().unwrap_or(""), "-C", dir.to_str().unwrap_or("")])
        // std ハンドル継承で os error 6 になるため null にする
        // (curl 側のコメント参照)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("tar.exe を起動できませんでした: {}", e))?;
    if !ex.success() {
        return Err("展開に失敗しました".to_string());
    }
    // 実行中でも差し替えられるよう、既存の exe はリネームで退ける
    // (TC の install_mcp と同じ手順)。途中で失敗したら、既に
    // 差し替えた分も含めて全件ロールバックする (H-2: 新旧
    // 混在のまま残すと、版の組み合わせが想定外になる)。
    // ロールバックは「配置した新 exe を消し、退避した旧 exe を
    // 元の名前へ戻す」を差し替え済みの全件に行う。元々無かった
    // exe は消すだけ
    let mut done: Vec<(String, PathBuf, bool)> = Vec::new(); // (名前, 配置先, 退避したか)
    let rollback = |done: &[(String, PathBuf, bool)]| {
        for (_, dst, backed_up) in done.iter().rev() {
            let _ = std::fs::remove_file(dst);
            if *backed_up {
                let _ = std::fs::rename(dst.with_extension("old"), dst);
            }
        }
    };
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
                rollback(&done);
                return Err(format!("{} を退避できませんでした", name));
            }
            backed_up = true;
        }
        if std::fs::copy(&srcf, &dst).is_err() {
            // この 1 件分も含めて戻す (部分コピーの残骸を消し、
            // 退避した旧 exe を元の名前へ)
            let _ = std::fs::remove_file(&dst);
            if backed_up {
                let _ = std::fs::rename(&old, &dst);
            }
            rollback(&done);
            return Err("exe の配置に失敗しました".to_string());
        }
        done.push((name.to_string(), dst, backed_up));
    }
    if done.is_empty() {
        return Err("zip の中に exe が見つかりませんでした".to_string());
    }
    Ok(done.into_iter().map(|(name, _, _)| name).collect())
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
