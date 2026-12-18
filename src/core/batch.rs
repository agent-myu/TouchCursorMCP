//! バッチ命令 (batch ツール) に関する純粋ロジック。
//!
//! batch は入力系ツールだけを束ねるためのもので、キャプチャ系や
//! batch 自身は対象にしない (結果が画像になるもの・再帰するものを
//! 混ぜると、成否の配列という返し方が崩れるため)。ここにあるのは
//! 対象ツールの判定だけで、実行とログは通常のディスパッチ
//! (call_tool) をそのまま通す。

/// batch の op として実行できる入力系ツール
pub const BATCHABLE_TOOLS: [&str; 9] = [
    "click",
    "mouse_move",
    "scroll",
    "drag",
    "mouse_down",
    "mouse_up",
    "key",
    "type_text",
    "activate_window",
];

/// そのツール名が batch の op として許可されるか
pub fn is_batchable(name: &str) -> bool {
    BATCHABLE_TOOLS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_tools_are_batchable() {
        for name in [
            "click",
            "mouse_move",
            "scroll",
            "drag",
            "mouse_down",
            "mouse_up",
            "key",
            "type_text",
            "activate_window",
        ] {
            assert!(is_batchable(name), "{} should be batchable", name);
        }
        assert_eq!(BATCHABLE_TOOLS.len(), 9);
    }

    #[test]
    fn captures_inspection_and_batch_itself_are_not_batchable() {
        for name in [
            "screenshot",
            "screenshot_window",
            "list_windows",
            "ime_status",
            "ui_list",
            "ui_detail",
            "ui_invoke",
            "ui_text",
            "callout",
            "get_pins",
            "ask",
            "ask_result",
            "batch",
            "exec",
            "exec_result",
            "exec_cancel",
        ] {
            assert!(!is_batchable(name), "{} must not be batchable", name);
        }
    }

    #[test]
    fn unknown_and_empty_names_are_not_batchable() {
        assert!(!is_batchable(""));
        assert!(!is_batchable("Click")); // 大文字小文字は区別する
        assert!(!is_batchable("click ")); // 余分な空白も不可
        assert!(!is_batchable("unknown_tool"));
    }
}
