//! UI Automation (ui_list / ui_detail / ui_invoke) に関する
//! 純粋ロジック。
//!
//! UIA は画面のピクセルではなく OS の構造データ (要素ツリー) を
//! 読む経路で、キャプチャでは見えない要素 (他の窓に隠れた部分、
//! 画面外の項目) も対象になり得る。そのため読み取り (ui_list /
//! ui_detail) と操作 (ui_invoke) は持ち主がピッカーで別々に
//! 有効化する設計で、ここにあるのはその判断材料になる値の変換
//! と照合だけ (実際の COM 呼び出しは bin 側の uia_client が担う):
//!
//! - コントロール種別 ID → 正規名の変換
//! - ini の有効/無効フラグ ("1" のときだけ有効) のパース
//! - モニタ scope での「そのモニタの窓か」の判定 (窓の中心で見る)
//! - ui_detail の絞り込み条件と、走査の上限 (深さ・件数・時間)
//!   の台帳
//! - ui_invoke のアクション名 → 要求パターンの対応と、対象要素
//!   の一意な特定 (0 件・複数件はどちらも「特定できない」)

use std::time::Duration;

/// 画面上の絶対矩形 (ピクセル、right / bottom は排他)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl UiRect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    /// 中心点。計算は i64 で行い、極端な座標でも溢れない
    pub fn center(&self) -> (i32, i32) {
        (
            ((self.left as i64 + self.right as i64) / 2) as i32,
            ((self.top as i64 + self.bottom as i64) / 2) as i32,
        )
    }
}

/// ini の UIA フラグ (uia_enabled / uia_invoke_enabled) をパース
/// する。"1" のときだけ true で、それ以外 (未設定含む) は false
/// (有効化は持ち主の明示操作だけ、という側に倒す)
pub fn parse_uia_flag(s: &str) -> bool {
    s.trim() == "1"
}

/// UIA のコントロール種別 ID (UIA_CONTROLTYPE_ID) を正規名
/// ("Button" など) へ変換する。知らない ID は "Unknown(<id>)"
/// として、情報を落とさず区別できる形で返す
pub fn control_type_name(id: i32) -> String {
    let name = match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => return format!("Unknown({})", id),
    };
    name.to_string()
}

/// モニタ scope で「その窓が共有モニタの窓か」を判定する。
/// 規則は「窓の中心がモニタ矩形の中にあること」。2 面にまたがる
/// 窓は、面積の過半ではなく中心の所属で決める (単純で、持ち主
/// にも説明しやすい規則として選んだ)。最小化窓はこの判定の
/// 対象外: 現在の矩形は画面外ダミーで意味を持たないため、
/// 呼び出し側は最小化窓をこの判定に通さず、ui_list には
/// モニタ所属を問わず常に出す (存在の表示は許可の対象外。
/// 中身の読み取り・操作は最小化中は不可で、前面への復元
/// restore だけがチェック付きで許可される)
pub fn window_on_monitor(win: UiRect, monitor: UiRect) -> bool {
    let (cx, cy) = win.center();
    cx >= monitor.left && cx < monitor.right && cy >= monitor.top && cy < monitor.bottom
}

/// region scope で「その要素が共有範囲の要素か」を判定する。
/// 規則は「要素の中心が範囲の中にあること」で、モニタの窓
/// 所属 (window_on_monitor) と同じ中心ルールを要素に適用
/// したもの。中心はその要素を指す点であり、範囲内への
/// ポインタ操作と意味が揃う (中心が範囲内 = その要素は
/// 今の共有でも普通に触れる位置にある)。空の矩形 (幅・
/// 高さが 0 以下) は中心で指せないので対象にしない
pub fn element_in_region(el: UiRect, region: UiRect) -> bool {
    if el.width() <= 0 || el.height() <= 0 {
        return false;
    }
    let (cx, cy) = el.center();
    cx >= region.left && cx < region.right && cy >= region.top && cy < region.bottom
}

/// ui_detail が返す要素 1 行分 (COM の型は持ち込まない)
#[derive(Clone, Debug, PartialEq)]
pub struct ElementRow {
    /// 要素の名前 (Name プロパティ。空のことも多い)
    pub name: String,
    /// コントロール種別の正規名 (control_type_name の結果)
    pub control_type: String,
    /// 画面の絶対座標での外接矩形
    pub rect: UiRect,
    pub is_enabled: bool,
    /// 画面外 (スクロールアウト・別デスクトップ等) かどうか
    pub is_offscreen: bool,
    /// 対象窓の要素を 0 とする深さ
    pub depth: usize,
}

/// ui_list が返す窓 1 件分 (COM の型は持ち込まない)。
/// RPC の応答、ピッカー「UIA」タブのスナップショットと表表示で
/// 共用する
#[derive(Clone, Debug, PartialEq)]
pub struct ListRow {
    pub hwnd: i64,
    /// 窓の題名
    pub title: String,
    /// 画面の絶対座標での外接矩形
    pub rect: UiRect,
    /// 最小化されているか (矩形は画面外ダミー)
    pub minimized: bool,
    /// UIA でその窓の要素が取れたか
    pub responded: bool,
    /// 子孫要素のおおよその数 (数えられた場合だけ)
    pub element_count: Option<usize>,
}

/// 矩形の短い表記 ("left, top, WxH")。ピッカーの表の矩形列で使う
pub fn format_rect(r: UiRect) -> String {
    format!("{}, {}, {}x{}", r.left, r.top, r.width(), r.height())
}

/// 窓 1 件をピッカーの表の 4 セル (名前 / 種別 / 矩形 / 補足)
/// へ変換する。補足は、最小化・UIA 無応答・要素数をこの優先で
/// 並べたもの (該当するものだけ)
pub fn list_row_cells(row: &ListRow) -> [String; 4] {
    let mut notes: Vec<String> = Vec::new();
    if row.minimized {
        notes.push("最小化中".to_string());
    }
    if !row.responded {
        notes.push("UIA 応答なし".to_string());
    } else if let Some(n) = row.element_count {
        notes.push(format!("要素数 {}", n));
    }
    [
        row.title.clone(),
        "Window".to_string(),
        format_rect(row.rect),
        notes.join(" "),
    ]
}

/// 要素 1 行をピッカーの表の 4 セル (名前 / 種別 / 矩形 / 補足)
/// へ変換する。名前は深さぶん字下げしてツリーの階層を表す。
/// 補足は無効・画面外のフラグ (該当するものだけ)
pub fn element_row_cells(row: &ElementRow) -> [String; 4] {
    let mut notes: Vec<String> = Vec::new();
    if !row.is_enabled {
        notes.push("無効".to_string());
    }
    if row.is_offscreen {
        notes.push("画面外".to_string());
    }
    [
        format!("{}{}", "  ".repeat(row.depth), row.name),
        row.control_type.clone(),
        format_rect(row.rect),
        notes.join(" "),
    ]
}

/// UIA 取得の種類 (ピッカーのスナップショットの判別用)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquireKind {
    /// ui_list 相当の窓一覧
    WindowList,
    /// ui_detail 相当の要素ツリー
    ElementTree,
}

/// UIA 取得の出どころ (ピッカーのスナップショットの表示用)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcquireSource {
    /// 持ち主がピッカーのボタンで取った
    Manual,
    /// 操作側が RPC (ui_list / ui_detail) で取った
    Remote,
}

/// ピッカー「UIA」タブの「最後の取得: …」ラベルの文面。
/// kind が ElementTree のときだけ title (対象窓) を使う
pub fn describe_last_acquire(
    kind: AcquireKind,
    source: AcquireSource,
    title: &str,
    time: &str,
    count: usize,
    truncated: bool,
) -> String {
    let source = match source {
        AcquireSource::Manual => "手動",
        AcquireSource::Remote => "操作側",
    };
    match kind {
        AcquireKind::WindowList => {
            format!("最後の取得: 窓一覧（{}） {} · {} 件", source, time, count)
        }
        AcquireKind::ElementTree => format!(
            "最後の取得: 要素ツリー「{}」（{}） {} · {} 件{}",
            title,
            source,
            time,
            count,
            if truncated { "（打ち切り）" } else { "" }
        ),
    }
}

/// ui_detail の絞り込み条件。どちらも任意で、両方あれば AND。
/// 絞り込みは「返す行」に対して掛かり、走査 (子要素への降下)
/// は条件に関係なく行う (一致する要素が、一致しない親の下に
/// あることが普通のため)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetailFilter {
    /// 名前にこの文字列を含む要素だけを返す
    pub name_contains: Option<String>,
    /// コントロール種別の正規名と完全一致する要素だけを返す
    pub control_type: Option<String>,
}

impl DetailFilter {
    pub fn matches(&self, name: &str, control_type: &str) -> bool {
        if let Some(q) = &self.name_contains {
            if !name.contains(q.as_str()) {
                return false;
            }
        }
        if let Some(ct) = &self.control_type {
            if control_type != ct {
                return false;
            }
        }
        true
    }
}

/// ui_detail の走査上限の既定と、引数で指定できる最大値。
/// ブラウザ等の要素数は数千規模になり得るので、既定でも
/// 必ず打ち切りが入る
pub const DEFAULT_MAX_DEPTH: usize = 6;
pub const DEFAULT_MAX_ITEMS: usize = 200;
pub const MAX_DEPTH_LIMIT: usize = 16;
pub const MAX_ITEMS_LIMIT: usize = 1000;
/// 走査の時間予算 (ミリ秒) の既定。UIA に応答しない窓で
/// 呼び出しがぶら下がらないための上限
pub const DEFAULT_BUDGET_MS: u64 = 4000;

/// ui_detail の走査上限 (深さ・件数・時間予算)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WalkCaps {
    pub max_depth: usize,
    pub max_items: usize,
    pub budget: Duration,
}

impl WalkCaps {
    /// 引数 (任意) から上限を決める。0 以下は未指定として既定
    /// へ寄せ、過大な指定は上限で頭打ちにする
    pub fn from_args(max_depth: Option<i64>, max_items: Option<i64>) -> WalkCaps {
        let depth = match max_depth {
            Some(v) if v > 0 => (v as usize).min(MAX_DEPTH_LIMIT),
            _ => DEFAULT_MAX_DEPTH,
        };
        let items = match max_items {
            Some(v) if v > 0 => (v as usize).min(MAX_ITEMS_LIMIT),
            _ => DEFAULT_MAX_ITEMS,
        };
        WalkCaps {
            max_depth: depth,
            max_items: items,
            budget: Duration::from_millis(DEFAULT_BUDGET_MS),
        }
    }
}

/// 走査の進行台帳: 取り込んだ件数と、打ち切りの有無を持つ。
/// 「上限に達したら黙って切り捨てず、truncated として返す」
/// ための記録で、時間の判定は経過時間を引数で受ける
/// (Instant を持ち込まないのでテストで決定的にできる)
pub struct WalkLedger {
    caps: WalkCaps,
    count: usize,
    truncated: bool,
}

impl WalkLedger {
    pub fn new(caps: WalkCaps) -> WalkLedger {
        WalkLedger {
            caps,
            count: 0,
            truncated: false,
        }
    }

    pub fn caps(&self) -> WalkCaps {
        self.caps
    }
    pub fn count(&self) -> usize {
        self.count
    }
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// 時間予算を使い切ったか
    pub fn over_budget(&self, elapsed: Duration) -> bool {
        elapsed >= self.caps.budget
    }

    /// まだ要素を走査し続けられるか (件数上限と時間予算)
    pub fn can_continue(&self, elapsed: Duration) -> bool {
        !self.truncated && self.count < self.caps.max_items && !self.over_budget(elapsed)
    }

    /// 行を 1 件取り込む。取り込めたら true。件数上限に達して
    /// いたら truncated を立てて false を返す
    pub fn record(&mut self) -> bool {
        if self.count >= self.caps.max_items {
            self.truncated = true;
            return false;
        }
        self.count += 1;
        true
    }

    /// 深さ上限で子を掘らなかった、時間切れで止めた、等の
    /// 「結果が不完全になった」ことを記録する
    pub fn mark_truncated(&mut self) {
        self.truncated = true;
    }
}

/// ui_invoke のアクション。引数の文字列と、要求する UIA
/// パターンの対応はここで決める (bin 側はパターンの取得と
/// 呼び出しだけを行う)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvokeAction {
    Invoke,
    Toggle,
    Expand,
    Collapse,
    Select,
    SetValue,
    Move,
    Restore,
}

impl InvokeAction {
    /// 引数 action の文字列をパースする (これ以外は不正)
    pub fn parse(s: &str) -> Option<InvokeAction> {
        match s {
            "invoke" => Some(InvokeAction::Invoke),
            "toggle" => Some(InvokeAction::Toggle),
            "expand" => Some(InvokeAction::Expand),
            "collapse" => Some(InvokeAction::Collapse),
            "select" => Some(InvokeAction::Select),
            "set_value" => Some(InvokeAction::SetValue),
            "move" => Some(InvokeAction::Move),
            "restore" => Some(InvokeAction::Restore),
            _ => None,
        }
    }

    /// 引数表記 (ログと応答に使う)
    pub fn as_str(&self) -> &'static str {
        match self {
            InvokeAction::Invoke => "invoke",
            InvokeAction::Toggle => "toggle",
            InvokeAction::Expand => "expand",
            InvokeAction::Collapse => "collapse",
            InvokeAction::Select => "select",
            InvokeAction::SetValue => "set_value",
            InvokeAction::Move => "move",
            InvokeAction::Restore => "restore",
        }
    }

    /// このアクションが要求する UIA パターンの正規名。
    /// expand / collapse は同じ ExpandCollapse パターンの
    /// 別メソッド
    pub fn pattern_name(&self) -> &'static str {
        match self {
            InvokeAction::Invoke => "Invoke",
            InvokeAction::Toggle => "Toggle",
            InvokeAction::Expand | InvokeAction::Collapse => "ExpandCollapse",
            InvokeAction::Select => "SelectionItem",
            InvokeAction::SetValue => "Value",
            InvokeAction::Move => "Transform",
            InvokeAction::Restore => "Window",
        }
    }

    /// value 引数を必要とするか (set_value のみ)
    pub fn needs_value(&self) -> bool {
        matches!(self, InvokeAction::SetValue)
    }

    /// x / y 引数を必要とするか (move のみ)
    pub fn needs_point(&self) -> bool {
        matches!(self, InvokeAction::Move)
    }
}

/// move アクションの移動先 (画面の絶対座標)。幅・高さは
/// 任意で、省略したら現在の大きさを保つ
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveRequest {
    pub x: i32,
    pub y: i32,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

impl MoveRequest {
    /// 移動後の外接矩形。幅・高さは、指定があればそれを、
    /// 無ければ現在の矩形の大きさを使う。right / bottom は
    /// 飽和加算で求める: x / y は操作側から渡る未検証の値で、
    /// 素の加算だと i32 の範囲を超えて巻き戻り、行き先の
    /// 中心ルール判定 (element_in_region) が誤動作しうる
    pub fn result_rect(&self, current: UiRect) -> UiRect {
        UiRect {
            left: self.x,
            top: self.y,
            right: self.x.saturating_add(self.width.unwrap_or_else(|| current.width())),
            bottom: self.y.saturating_add(self.height.unwrap_or_else(|| current.height())),
        }
    }
}

/// ui_invoke の対象要素の照合条件。要素は呼び出しのたびに
/// 引き直す (UIA の要素は呼び出しをまたぐ安定したハンドル
/// ではない) ので、特定は名前と種別だけで行う
#[derive(Clone, Debug, PartialEq)]
pub struct TargetQuery {
    /// 要素の名前。既定は完全一致 (contains = false)
    pub name: String,
    /// true のとき名前は部分一致で見る
    pub contains: bool,
    /// コントロール種別の正規名 (任意)。あれば完全一致も条件
    pub control_type: Option<String>,
}

impl TargetQuery {
    pub fn matches(&self, name: &str, control_type: &str) -> bool {
        let name_ok = if self.contains {
            name.contains(self.name.as_str())
        } else {
            name == self.name
        };
        if !name_ok {
            return false;
        }
        match &self.control_type {
            Some(ct) => control_type == ct,
            None => true,
        }
    }

    /// ログ・エラーメッセージ用の条件の短い表記
    pub fn describe(&self) -> String {
        match &self.control_type {
            Some(ct) => format!("\"{}\" ({})", self.name, ct),
            None => format!("\"{}\"", self.name),
        }
    }
}

/// ui_invoke の対象特定の失敗。0 件も複数件も「特定できない」
/// として扱い、推測で選ぶことは決してしない
#[derive(Clone, Debug, PartialEq)]
pub enum MatchFailure {
    /// 条件に合う要素が無い
    None,
    /// 条件に合う要素が複数ある (件数)
    Multiple(usize),
}

impl MatchFailure {
    pub fn describe(&self, query: &TargetQuery) -> String {
        match self {
            MatchFailure::None => format!("no element matches {}", query.describe()),
            MatchFailure::Multiple(n) => format!(
                "{} elements match {}: refusing to guess which one",
                n,
                query.describe()
            ),
        }
    }
}

/// 候補の集合から 1 件だけを選び出す。ちょうど 1 件のとき
/// だけ成功し、それ以外は MatchFailure にする
pub fn pick_unique<T>(mut matches: Vec<T>) -> Result<T, MatchFailure> {
    match matches.len() {
        0 => Err(MatchFailure::None),
        1 => Ok(matches.pop().unwrap()),
        n => Err(MatchFailure::Multiple(n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> UiRect {
        UiRect {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    #[test]
    fn uia_flag_is_opt_in_only() {
        assert!(parse_uia_flag("1"));
        assert!(parse_uia_flag(" 1 "));
        assert!(!parse_uia_flag("0"));
        assert!(!parse_uia_flag(""));
        assert!(!parse_uia_flag("true"));
        assert!(!parse_uia_flag("2"));
    }

    #[test]
    fn control_type_names_cover_common_ids() {
        assert_eq!(control_type_name(50000), "Button");
        assert_eq!(control_type_name(50004), "Edit");
        assert_eq!(control_type_name(50011), "MenuItem");
        assert_eq!(control_type_name(50032), "Window");
        assert_eq!(control_type_name(50033), "Pane");
    }

    #[test]
    fn control_type_name_keeps_unknown_ids_distinguishable() {
        assert_eq!(control_type_name(50123), "Unknown(50123)");
        assert_eq!(control_type_name(-1), "Unknown(-1)");
    }

    #[test]
    fn monitor_membership_uses_the_window_center() {
        let mon = rect(0, 0, 1920, 1080);
        // 完全に内側
        assert!(window_on_monitor(rect(100, 100, 700, 500), mon));
        // 中心が内側なら、はみ出していてもそのモニタの窓
        assert!(window_on_monitor(rect(1700, 100, 2100, 500), mon));
        // 中心が外なら、重なっていても違うモニタの窓
        assert!(!window_on_monitor(rect(1900, 100, 2600, 500), mon));
        // 左モニタ (負の座標) でも同じ規則
        let left = rect(-1920, 0, 0, 1080);
        assert!(window_on_monitor(rect(-1500, 200, -900, 600), left));
        assert!(!window_on_monitor(rect(-100, 200, 500, 600), left));
    }

    #[test]
    fn region_membership_uses_the_element_center() {
        let region = rect(100, 100, 500, 400);
        // 完全に内側
        assert!(element_in_region(rect(150, 150, 250, 200), region));
        // はみ出していても中心が内側なら範囲の要素
        assert!(element_in_region(rect(300, 250, 600, 450), region));
        // 重なっていても中心が外なら対象外
        assert!(!element_in_region(rect(450, 350, 900, 600), region));
        // 範囲をすっぽり含む大きな要素は、中心が範囲の外に
        // あれば対象外 (コンテナが漏れない)
        assert!(!element_in_region(rect(0, 0, 1920, 1080), region));
        // 空の矩形は中心で指せないので常に対象外
        assert!(!element_in_region(rect(200, 200, 200, 200), region));
        assert!(!element_in_region(rect(200, 200, 300, 200), region));
    }

    #[test]
    fn detail_filter_matches_by_substring_and_type() {
        let f = DetailFilter {
            name_contains: Some("保存".into()),
            control_type: None,
        };
        assert!(f.matches("上書き保存", "Button"));
        assert!(!f.matches("開く", "Button"));

        let f = DetailFilter {
            name_contains: None,
            control_type: Some("MenuItem".into()),
        };
        assert!(f.matches("Middle", "MenuItem"));
        assert!(!f.matches("Middle", "Button"));

        // 両方指定は AND
        let f = DetailFilter {
            name_contains: Some("Mid".into()),
            control_type: Some("MenuItem".into()),
        };
        assert!(f.matches("Middle", "MenuItem"));
        assert!(!f.matches("Middle", "ListItem"));
        assert!(!f.matches("Start", "MenuItem"));

        // 無指定は全て通す
        assert!(DetailFilter::default().matches("何でも", "Pane"));
    }

    #[test]
    fn walk_caps_clamp_args_into_range() {
        let d = WalkCaps::from_args(None, None);
        assert_eq!(d.max_depth, DEFAULT_MAX_DEPTH);
        assert_eq!(d.max_items, DEFAULT_MAX_ITEMS);
        assert_eq!(d.budget, Duration::from_millis(DEFAULT_BUDGET_MS));

        let c = WalkCaps::from_args(Some(3), Some(50));
        assert_eq!(c.max_depth, 3);
        assert_eq!(c.max_items, 50);

        // 過大な指定は上限で頭打ち
        let c = WalkCaps::from_args(Some(10_000), Some(10_000));
        assert_eq!(c.max_depth, MAX_DEPTH_LIMIT);
        assert_eq!(c.max_items, MAX_ITEMS_LIMIT);

        // 0 以下は未指定として既定へ
        let c = WalkCaps::from_args(Some(0), Some(-5));
        assert_eq!(c.max_depth, DEFAULT_MAX_DEPTH);
        assert_eq!(c.max_items, DEFAULT_MAX_ITEMS);
    }

    #[test]
    fn walk_ledger_counts_and_marks_truncation() {
        let caps = WalkCaps {
            max_depth: 2,
            max_items: 2,
            budget: Duration::from_millis(100),
        };
        let mut led = WalkLedger::new(caps);
        assert!(led.can_continue(Duration::ZERO));
        assert!(led.record());
        assert!(led.record());
        assert_eq!(led.count(), 2);
        // 件数上限で打ち切りになり、truncated が立つ
        assert!(!led.record());
        assert!(led.truncated());
        assert!(!led.can_continue(Duration::ZERO));

        // 時間予算切れでも続けられない (truncated は走査側が立てる)
        let mut led = WalkLedger::new(caps);
        assert!(led.over_budget(Duration::from_millis(100)));
        assert!(!led.can_continue(Duration::from_millis(150)));
        led.mark_truncated();
        assert!(led.truncated());
    }

    #[test]
    fn invoke_actions_parse_and_map_to_patterns() {
        let cases = [
            ("invoke", InvokeAction::Invoke, "Invoke"),
            ("toggle", InvokeAction::Toggle, "Toggle"),
            ("expand", InvokeAction::Expand, "ExpandCollapse"),
            ("collapse", InvokeAction::Collapse, "ExpandCollapse"),
            ("select", InvokeAction::Select, "SelectionItem"),
            ("set_value", InvokeAction::SetValue, "Value"),
            ("move", InvokeAction::Move, "Transform"),
            ("restore", InvokeAction::Restore, "Window"),
        ];
        for (s, action, pattern) in cases {
            assert_eq!(InvokeAction::parse(s), Some(action));
            assert_eq!(action.as_str(), s);
            assert_eq!(action.pattern_name(), pattern);
        }
        assert_eq!(InvokeAction::parse("click"), None);
        assert_eq!(InvokeAction::parse(""), None);
        assert_eq!(InvokeAction::parse("Invoke"), None); // 大文字小文字は区別する
        assert!(InvokeAction::SetValue.needs_value());
        assert!(!InvokeAction::Invoke.needs_value());
        assert!(InvokeAction::Move.needs_point());
        assert!(!InvokeAction::Invoke.needs_point());
    }

    #[test]
    fn move_request_result_rect_keeps_current_size_by_default() {
        let cur = rect(10, 20, 410, 320); // 400x300
        let mv = MoveRequest { x: 100, y: 200, width: None, height: None };
        assert_eq!(mv.result_rect(cur), rect(100, 200, 500, 500));
        let mv = MoveRequest { x: 100, y: 200, width: Some(250), height: Some(150) };
        assert_eq!(mv.result_rect(cur), rect(100, 200, 350, 350));
    }

    #[test]
    fn move_request_result_rect_saturates_at_i32_edges() {
        // 極端な行き先 + 大きさでも巻き戻らない (素の加算だと
        // right が負側へ回り、行き先の中心判定が壊れる)
        let cur = rect(0, 0, 100, 100);
        let mv = MoveRequest { x: i32::MAX - 10, y: i32::MIN + 10, width: Some(1000), height: Some(50) };
        let r = mv.result_rect(cur);
        assert_eq!(r.right, i32::MAX);
        assert_eq!(r.bottom, i32::MIN + 60);
        // 省略時 (現在の大きさを使う) でも同じ
        let mv = MoveRequest { x: i32::MAX - 10, y: 0, width: None, height: None };
        assert_eq!(mv.result_rect(cur).right, i32::MAX);
        // 中心は i64 計算なので、飽和した矩形でも中心は範囲内に収まる
        let (cx, _cy) = r.center();
        assert!(cx > 0);
    }

    #[test]
    fn target_query_matches_exact_by_default() {
        let q = TargetQuery {
            name: "Middle".into(),
            contains: false,
            control_type: None,
        };
        assert!(q.matches("Middle", "MenuItem"));
        assert!(!q.matches("Middle ", "MenuItem"));
        assert!(!q.matches("Mid", "MenuItem"));

        let q = TargetQuery {
            name: "Mid".into(),
            contains: true,
            control_type: None,
        };
        assert!(q.matches("Middle", "MenuItem"));
        assert!(!q.matches("Start", "MenuItem"));
    }

    #[test]
    fn target_query_filters_by_control_type() {
        let q = TargetQuery {
            name: "OK".into(),
            contains: false,
            control_type: Some("Button".into()),
        };
        assert!(q.matches("OK", "Button"));
        assert!(!q.matches("OK", "Text"));
        assert_eq!(q.describe(), "\"OK\" (Button)");
    }

    #[test]
    fn pick_unique_requires_exactly_one() {
        assert_eq!(pick_unique::<i32>(vec![]), Err(MatchFailure::None));
        assert_eq!(pick_unique(vec![42]), Ok(42));
        assert_eq!(pick_unique(vec![1, 2]), Err(MatchFailure::Multiple(2)));
        let q = TargetQuery {
            name: "OK".into(),
            contains: false,
            control_type: None,
        };
        assert_eq!(
            MatchFailure::None.describe(&q),
            "no element matches \"OK\""
        );
        assert!(MatchFailure::Multiple(3)
            .describe(&q)
            .contains("refusing to guess"));
    }

    fn list_row(minimized: bool, responded: bool, count: Option<usize>) -> ListRow {
        ListRow {
            hwnd: 42,
            title: "メモ帳".into(),
            rect: rect(10, 20, 410, 320),
            minimized,
            responded,
            element_count: count,
        }
    }

    #[test]
    fn format_rect_shows_origin_and_size() {
        assert_eq!(format_rect(rect(10, 20, 410, 320)), "10, 20, 400x300");
        // 負の座標 (左モニタ) でもそのまま出る
        assert_eq!(format_rect(rect(-1920, 0, -10, 1080)), "-1920, 0, 1910x1080");
        assert_eq!(format_rect(rect(0, 0, 0, 0)), "0, 0, 0x0");
    }

    #[test]
    fn list_row_cells_fill_four_columns() {
        // 通常の窓: 補足は要素数
        let cells = list_row_cells(&list_row(false, true, Some(123)));
        assert_eq!(cells, ["メモ帳", "Window", "10, 20, 400x300", "要素数 123"]);
        // 要素数が数えられなかった窓は補足が空
        let cells = list_row_cells(&list_row(false, true, None));
        assert_eq!(cells[3], "");
        // UIA が応答しない窓
        let cells = list_row_cells(&list_row(false, false, None));
        assert_eq!(cells[3], "UIA 応答なし");
        // 最小化中はその旨が先に来る
        let cells = list_row_cells(&list_row(true, true, Some(7)));
        assert_eq!(cells[3], "最小化中 要素数 7");
        let cells = list_row_cells(&list_row(true, false, None));
        assert_eq!(cells[3], "最小化中 UIA 応答なし");
    }

    fn element_row(depth: usize, enabled: bool, offscreen: bool) -> ElementRow {
        ElementRow {
            name: "OK".into(),
            control_type: "Button".into(),
            rect: rect(100, 200, 180, 230),
            is_enabled: enabled,
            is_offscreen: offscreen,
            depth,
        }
    }

    #[test]
    fn element_row_cells_indent_by_depth_and_flag() {
        let cells = element_row_cells(&element_row(0, true, false));
        assert_eq!(cells, ["OK", "Button", "100, 200, 80x30", ""]);
        // 深さ 2 は半角空白 4 つぶん字下げ
        let cells = element_row_cells(&element_row(2, true, false));
        assert_eq!(cells[0], "    OK");
        // フラグは該当するものだけ、無効→画面外の順
        assert_eq!(element_row_cells(&element_row(0, false, false))[3], "無効");
        assert_eq!(element_row_cells(&element_row(0, true, true))[3], "画面外");
        assert_eq!(element_row_cells(&element_row(0, false, true))[3], "無効 画面外");
    }

    #[test]
    fn describe_last_acquire_names_kind_source_and_count() {
        assert_eq!(
            describe_last_acquire(AcquireKind::WindowList, AcquireSource::Manual, "", "09:12:34", 5, false),
            "最後の取得: 窓一覧（手動） 09:12:34 · 5 件"
        );
        assert_eq!(
            describe_last_acquire(AcquireKind::WindowList, AcquireSource::Remote, "", "09:12:34", 0, false),
            "最後の取得: 窓一覧（操作側） 09:12:34 · 0 件"
        );
        assert_eq!(
            describe_last_acquire(AcquireKind::ElementTree, AcquireSource::Remote, "メモ帳", "23:59:58", 42, false),
            "最後の取得: 要素ツリー「メモ帳」（操作側） 23:59:58 · 42 件"
        );
        // 打ち切りは末尾に申告が付く
        assert_eq!(
            describe_last_acquire(AcquireKind::ElementTree, AcquireSource::Manual, "設定", "00:00:01", 200, true),
            "最後の取得: 要素ツリー「設定」（手動） 00:00:01 · 200 件（打ち切り）"
        );
    }
}
