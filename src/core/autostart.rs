//! 自動起動の3状態 (オフ / ユーザー / 管理者) の純粋ロジック。
//! TouchCursor (TC) の `logic::Autostart` と同形。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    Off,
    User,
    Admin,
}

impl Autostart {
    pub fn as_str(self) -> &'static str {
        match self {
            Autostart::Off => "off",
            Autostart::User => "user",
            Autostart::Admin => "admin",
        }
    }
}

/// ini の `autostart` 値をパースする ("user" / "admin" 以外は Off)。
pub fn parse_autostart(s: &str) -> Autostart {
    match s.trim() {
        "user" => Autostart::User,
        "admin" => Autostart::Admin,
        _ => Autostart::Off,
    }
}

/// OS の実態 (HKCU Run キーと管理者ログオンタスクの有無) から現在状態を決める。
/// ini と食い違う場合は実態を優先する。両方残っていた場合は特権側の Admin を優先。
pub fn resolve_autostart(has_user_run: bool, has_admin_task: bool) -> Autostart {
    if has_admin_task {
        Autostart::Admin
    } else if has_user_run {
        Autostart::User
    } else {
        Autostart::Off
    }
}

/// `--autostart-admin` 昇格ヘルパーが受け取る実行ファイルパスの最低限の安全性チェック。
/// 空・制御文字・ダブルクォートを含む引数を拒否する。
pub fn is_safe_autostart_exe_path(exe: &str) -> bool {
    let t = exe.trim();
    if t.is_empty() || t.len() > 2048 {
        return false;
    }
    !t.chars().any(|c| c.is_control() || c == '"')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_autostart_variants() {
        assert_eq!(parse_autostart("user"), Autostart::User);
        assert_eq!(parse_autostart(" admin "), Autostart::Admin);
        assert_eq!(parse_autostart("off"), Autostart::Off);
        assert_eq!(parse_autostart(""), Autostart::Off);
        assert_eq!(parse_autostart("yes"), Autostart::Off);
        assert_eq!(parse_autostart("1"), Autostart::Off);
    }

    #[test]
    fn autostart_as_str_roundtrip() {
        for m in [Autostart::Off, Autostart::User, Autostart::Admin] {
            assert_eq!(parse_autostart(m.as_str()), m);
        }
    }

    #[test]
    fn resolve_autostart_prefers_actual_state() {
        assert_eq!(resolve_autostart(false, false), Autostart::Off);
        assert_eq!(resolve_autostart(true, false), Autostart::User);
        assert_eq!(resolve_autostart(false, true), Autostart::Admin);
        assert_eq!(resolve_autostart(true, true), Autostart::Admin);
    }

    #[test]
    fn exe_path_rejects_quotes_and_control_chars() {
        assert!(is_safe_autostart_exe_path(r"C:\Users\me\AppData\Local\TouchCursorMCP\TouchCursorMCP.exe"));
        assert!(!is_safe_autostart_exe_path(""));
        assert!(!is_safe_autostart_exe_path("   "));
        assert!(!is_safe_autostart_exe_path(r#"C:\bad"path.exe"#));
        assert!(!is_safe_autostart_exe_path("C:\\bad\npath.exe"));
    }
}
