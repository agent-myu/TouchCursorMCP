//! `key` ツールのキー指定 ("ctrl+l" 等) に関する純粋ロジック。
//!
//! ここにあるのは OS 脱出ショートカットの判定だけ。実際の
//! 仮想キーへの変換と注入は bin 側 (win32::key_combo) が担う。
//! 判定は key_combo と同じ切り方 (最後の要素が主キー、それ
//! 以前が修飾キー) で行い、別名 (meta / cmd / escape /
//! control) も key_combo が受け付ける表記に合わせて正規化する。

/// キー名を判定用の正規形にする (小文字化＋別名の統一)。
/// key_combo の vk_of が受け付ける別名と揃える
fn normalize(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "meta" | "cmd" => "win".to_string(),
        "escape" => "esc".to_string(),
        "control" => "ctrl".to_string(),
        other => other.to_string(),
    }
}

/// OS 脱出ショートカットかどうか。共有範囲が画面全体でない
/// とき、これらを送るとフォーカスが共有範囲の外へ出てしまい、
/// 以後のキー入力が範囲外の窓へ届くため禁止する (C-1)。
///
/// 対象:
/// - win キーを含む組み合わせ全部 (win 単体・win+r 等。
///   スタートメニューや OS 機能への入口になる)
/// - alt+tab / alt+esc (窓切り替え。shift 等が付いても同じ)
/// - ctrl+esc (スタートメニュー。ctrl+shift+esc のタスク
///   マネージャも含む)
///
/// alt+f4 は対象にしない: 共有中の窓を閉じる操作であり、
/// 範囲内の窓への操作として扱う。ctrl+alt+del は SendInput
/// では送れない (セキュアアテンション) ので判定不要
pub fn is_escape_combo(spec: &str) -> bool {
    let parts: Vec<String> = spec.split('+').map(normalize).collect();
    let Some((main, mods)) = parts.split_last() else {
        return false;
    };
    if parts.iter().any(|p| p == "win") {
        return true;
    }
    let has = |m: &str| mods.iter().any(|p| p == m);
    match main.as_str() {
        "tab" => has("alt"),
        "esc" => has("alt") || has("ctrl"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_key_anywhere_is_escape() {
        assert!(is_escape_combo("win"));
        assert!(is_escape_combo("win+r"));
        assert!(is_escape_combo("win+shift+s"));
        assert!(is_escape_combo("meta+l"));
        assert!(is_escape_combo("cmd+tab"));
        // 主キーの位置に win が来る書き方でも拾う
        assert!(is_escape_combo("r+win"));
        assert!(is_escape_combo("WIN+R"));
    }

    #[test]
    fn window_switching_is_escape() {
        assert!(is_escape_combo("alt+tab"));
        assert!(is_escape_combo("shift+alt+tab"));
        assert!(is_escape_combo("alt+esc"));
        assert!(is_escape_combo("alt+escape"));
        assert!(is_escape_combo("ctrl+esc"));
        assert!(is_escape_combo("ctrl+shift+esc"));
        assert!(is_escape_combo("control+escape"));
    }

    #[test]
    fn ordinary_combos_are_allowed() {
        assert!(!is_escape_combo("ctrl+l"));
        assert!(!is_escape_combo("enter"));
        assert!(!is_escape_combo("tab"));
        assert!(!is_escape_combo("shift+tab"));
        assert!(!is_escape_combo("esc"));
        assert!(!is_escape_combo("alt+f4"));
        assert!(!is_escape_combo("ctrl+shift+t"));
        assert!(!is_escape_combo("kanji"));
        assert!(!is_escape_combo(""));
        // 名前の一部に win を含むだけのキーは対象外
        assert!(!is_escape_combo("ctrl+w"));
    }
}
