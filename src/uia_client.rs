//! UI Automation のクライアント実装 (bin 専用、Windows のみ)。
//!
//! 設計の要点:
//! - UIA の呼び出しはすべて専用のワーカースレッドで行い、呼び出し
//!   側はチャネルで結果を待つ (必ずタイムアウト付き)。応答しない
//!   アプリの窓があっても、ツール呼び出し自体は必ず期限内に
//!   戻る。ぶら下がったワーカーはプロセス終了まで残ることが
//!   あるが、呼び出し側がそれを待つことはない
//! - 走査は ControlView の深さ優先。要素の取得は 1 件ずつ行い、
//!   件数・深さ・時間の上限 (lib の WalkLedger) を要素ごとに
//!   確認する。結果は途中分も含めて返す (truncated で申告する)
//! - ここが触るのは読み取り (プロパティ取得) と、ui_invoke の
//!   パターン呼び出しだけ。パターンの要否や対象の一意性などの
//!   判断は lib (uia) が担い、ここは COM の実行に徹する

use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use touchcursor_mcp::uia;

/// UIA ワーカーの同時稼働上限 (H-3)。応答しないアプリに
/// ぶら下がったワーカーはプロセス終了まで残り得るため、
/// 無制限に spawn するとスレッドが際限なく増える。上限に
/// 達したら新規ワーカーは作らず、即 busy として返す
const MAX_UIA_WORKERS: usize = 4;
static UIA_WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// ワーカー枠の番人。ワーカースレッドへ move し、Drop で
/// 枠を 1 つ戻す (パニックしても枠が漏れない)
struct WorkerGuard;

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        UIA_WORKERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// ワーカー枠を 1 つ確保する。上限に達していたら None
fn try_acquire_worker() -> Option<WorkerGuard> {
    if UIA_WORKERS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= MAX_UIA_WORKERS {
        UIA_WORKERS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        None
    } else {
        Some(WorkerGuard)
    }
}

/// ui_list での 1 窓分の応答確認の結果
#[derive(Clone, Debug)]
pub struct WindowProbe {
    /// UIA でその窓の要素が取れたか
    pub responded: bool,
    /// 子孫要素のおおよその数 (数えられた場合だけ)
    pub element_count: Option<usize>,
}

/// ui_detail の走査結果。打ち切り時は途中までの行と
/// truncated = true が返る (黙って切り捨てない)
pub struct WalkOutcome {
    pub rows: Vec<uia::ElementRow>,
    pub truncated: bool,
    pub notes: Vec<String>,
}

/// ui_invoke の成功時の結果 (どの要素に何をしたかの記録用)
pub struct InvokeOutcome {
    pub element_name: String,
    pub control_type: String,
}

/// ui_text の結果 (F5)
pub struct TextOutcome {
    pub element_name: String,
    pub control_type: String,
    pub text: String,
    pub truncated: bool,
}

/// ui_list 用: 窓ごとに UIA の応答を調べ、入力と同じ順で返す。
/// 期限までに報告の無かった窓は responded = false で埋める
/// (1 つの窓の無応答で、他の窓の結果まで失わないため、結果は
/// 窓ごとに逐次送る)。ワーカー上限に達していたら Err で
/// busy を明示する (全窓「応答なし」に化けさせない)
pub fn probe_windows(hwnds: &[i64]) -> Result<Vec<WindowProbe>, String> {
    #[cfg(windows)]
    {
        win::probe_windows(hwnds)
    }
    #[cfg(not(windows))]
    {
        Ok(hwnds
            .iter()
            .map(|_| WindowProbe {
                responded: false,
                element_count: None,
            })
            .collect())
    }
}

/// ui_detail 用: 1 つの窓の要素ツリーを走査する。region が
/// Some のときは、中心がその矩形の中にある要素だけを返す
/// (region scope の中心ルール)
pub fn walk_window(
    hwnd: i64,
    filter: &uia::DetailFilter,
    caps: uia::WalkCaps,
    region: Option<uia::UiRect>,
) -> WalkOutcome {
    #[cfg(windows)]
    {
        win::walk_window(hwnd, filter, caps, region)
    }
    #[cfg(not(windows))]
    {
        let _ = (filter, caps, region);
        WalkOutcome {
            rows: Vec::new(),
            truncated: false,
            notes: vec!["UI Automation is only available on Windows".into()],
        }
    }
}

/// ui_invoke 用: 対象要素をその場で引き直し、パターンを実行
/// する。region が Some のときは、中心がその矩形の中にある
/// 要素だけを候補にする (region scope の中心ルール)。
/// move_req は move アクションの移動先、dest_limit は
/// region / monitor scope での行き先の制限矩形 (移動後の
/// 中心がその中になければ拒否する)。
///
/// deadline と still_allowed はタイムアウト後の暴走防止
/// (H-3): 呼び出し側が timeout で諦めた後もワーカーは
/// 走り続けるため、走査中とパターン実行直前に「期限内か・
/// 共有と UIA 操作許可がまだ生きているか」を確認し、
/// どちらかが切れていたら実行せずに中断する
pub fn invoke_on_element(
    hwnd: i64,
    query: &uia::TargetQuery,
    action: uia::InvokeAction,
    value: Option<&str>,
    timeout: Duration,
    region: Option<uia::UiRect>,
    move_req: Option<uia::MoveRequest>,
    dest_limit: Option<uia::UiRect>,
    deadline: Instant,
    still_allowed: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<InvokeOutcome, String> {
    #[cfg(windows)]
    {
        win::invoke_on_element(
            hwnd,
            query,
            action,
            value,
            timeout,
            region,
            move_req,
            dest_limit,
            deadline,
            still_allowed,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (
            hwnd,
            query,
            action,
            value,
            timeout,
            region,
            move_req,
            dest_limit,
            deadline,
            still_allowed,
        );
        Err("UI Automation is only available on Windows".into())
    }
}

/// ui_text 用 (F5): 対象要素をその場で引き直し、TextPattern
/// (無ければ ValuePattern) で本文を読む。パスワード欄は拒否。
/// 門番は UIA 読取のみ (操作チェック不要)
pub fn read_text_on_element(
    hwnd: i64,
    query: &uia::TargetQuery,
    max_chars: i32,
    timeout: Duration,
    region: Option<uia::UiRect>,
    deadline: Instant,
    still_allowed: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<TextOutcome, String> {
    #[cfg(windows)]
    {
        win::read_text_on_element(hwnd, query, max_chars, timeout, region, deadline, still_allowed)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, query, max_chars, timeout, region, deadline, still_allowed);
        Err("UI Automation is only available on Windows".into())
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows::core::BSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
        IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
        IUIAutomationTextPattern, IUIAutomationTransformPattern, IUIAutomationTreeWalker,
        IUIAutomationValuePattern,
        IUIAutomationWindowPattern, CUIAutomation, TreeScope_Descendants,
        UIA_ExpandCollapsePatternId, UIA_InvokePatternId, UIA_SelectionItemPatternId,
        UIA_TextPatternId,
        UIA_TogglePatternId, UIA_TransformPatternId, UIA_ValuePatternId, UIA_WindowPatternId,
        WindowVisualState_Normal,
    };

    /// ui_invoke の対象探索での走査上限 (深さと訪問数)。
    /// detail の上限より広く取るが、無制限にはしない
    const SEARCH_MAX_DEPTH: usize = 32;
    const SEARCH_MAX_VISITED: usize = 8192;

    /// COM アパートメントの番人。CoInitializeEx したスレッドで
    /// UIA オブジェクトより後に破棄される位置に置き、Drop で
    /// CoUninitialize と対にする (従来は初期化だけで解放側が
    /// 無かった)。保持するフラグは CoInitializeEx の成否で、
    /// CoUninitialize は成功した場合にだけ対にするのが原則
    /// (RPC_E_CHANGED_MODE 等で失敗したのに呼ぶと、他の初期化の
    /// 参照カウントを狂わせる)
    struct ComApartment(bool);

    impl Drop for ComApartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// ワーカースレッドで UIA を作る。COM はスレッドごとに
    /// 初期化し、UIA オブジェクトは作ったスレッドからだけ使う。
    /// 戻り値の番人は `let (_com, uia) = ...` のように UIA より
    /// 先に束縛し、後に落とすこと (束縛の逆順に落ちる)
    unsafe fn new_uia() -> Result<(ComApartment, IUIAutomation), String> {
        // S_FALSE (初期化済み) も成功扱いで、対の CoUninitialize
        // が必要なので is_ok で判定する
        let com_ok = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        match CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) {
            Ok(uia) => Ok((ComApartment(com_ok), uia)),
            Err(e) => {
                if com_ok {
                    CoUninitialize();
                }
                Err(format!("UI Automation is unavailable: {}", e))
            }
        }
    }

    unsafe fn element_from_hwnd(uia: &IUIAutomation, hwnd: i64) -> Result<IUIAutomationElement, String> {
        uia.ElementFromHandle(HWND(hwnd as *mut std::ffi::c_void))
            .map_err(|e| format!("window did not answer UI Automation: {}", e))
    }

    /// 要素から 1 行分を読む。外接矩形が読めない (要素が消えた)
    /// 場合は None で、その要素の部分木ごと飛ばす
    unsafe fn read_row(el: &IUIAutomationElement, depth: usize) -> Option<uia::ElementRow> {
        let r = el.CurrentBoundingRectangle().ok()?;
        Some(uia::ElementRow {
            name: el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
            control_type: uia::control_type_name(
                el.CurrentControlType().map(|c| c.0).unwrap_or(0),
            ),
            rect: uia::UiRect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            },
            is_enabled: el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
            is_offscreen: el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            depth,
        })
    }

    /// ControlView を深さ優先で歩く。visit が false を返したら
    /// 全体を止める。子・兄弟の取得失敗 (要素が消えた、ビューに
    /// 無い) は「そこで終わり」として扱う
    unsafe fn traverse(
        walker: &IUIAutomationTreeWalker,
        root: &IUIAutomationElement,
        max_depth: usize,
        visit: &mut dyn FnMut(&IUIAutomationElement, usize) -> bool,
    ) {
        let mut stack: Vec<(IUIAutomationElement, usize)> = vec![(root.clone(), 0)];
        while let Some((el, depth)) = stack.pop() {
            if !visit(&el, depth) {
                return;
            }
            if depth >= max_depth {
                continue;
            }
            // 子を元の並びで visit するため、集めてから逆順に積む
            let mut children = Vec::new();
            let mut cur = walker.GetFirstChildElement(&el).ok();
            while let Some(child) = cur.take() {
                cur = walker.GetNextSiblingElement(&child).ok();
                children.push(child);
            }
            for child in children.into_iter().rev() {
                stack.push((child, depth + 1));
            }
        }
    }

    pub fn probe_windows(hwnds: &[i64]) -> Result<Vec<WindowProbe>, String> {
        let n = hwnds.len();
        // ワーカー枠が無ければ spawn せず busy として即返す
        // (H-3。全窓「応答なし」に化けさせると、サーバ高負荷と
        // 対象アプリの不応答を切り分けられない)
        let Some(guard) = try_acquire_worker() else {
            return Err(
                "UI Automation is busy (too many concurrent UIA operations); try again shortly"
                    .into(),
            );
        };
        // 全体の期限: 窓が増えても際限なく待たない
        let overall = Duration::from_millis((1500 + 800 * n as u64).min(12_000));
        let (tx, rx) = mpsc::channel::<(usize, WindowProbe)>();
        let targets: Vec<i64> = hwnds.to_vec();
        std::thread::spawn(move || {
            let _guard = guard;
            let (_com, uia) = match unsafe { new_uia() } {
                Ok(pair) => pair,
                Err(_) => return,
            };
            for (i, hwnd) in targets.iter().enumerate() {
                let probe = unsafe { probe_one(&uia, *hwnd) };
                if tx.send((i, probe)).is_err() {
                    return;
                }
            }
        });
        let mut out: Vec<Option<WindowProbe>> = (0..n).map(|_| None).collect();
        let deadline = Instant::now() + overall;
        let mut got = 0;
        while got < n {
            let Some(remain) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            match rx.recv_timeout(remain) {
                Ok((i, probe)) => {
                    out[i] = Some(probe);
                    got += 1;
                }
                Err(_) => break,
            }
        }
        Ok(out
            .into_iter()
            .map(|p| {
                p.unwrap_or(WindowProbe {
                    responded: false,
                    element_count: None,
                })
            })
            .collect())
    }

    /// 1 窓分の応答確認: 要素が取れて軽いプロパティが読めれば
    /// 「応答あり」。要素数は子孫の一括列挙で数える (重い窓では
    /// ここが時間を使う。数えられなければ None でよい)
    unsafe fn probe_one(uia: &IUIAutomation, hwnd: i64) -> WindowProbe {
        let none = WindowProbe {
            responded: false,
            element_count: None,
        };
        let el = match element_from_hwnd(uia, hwnd) {
            Ok(el) => el,
            Err(_) => return none,
        };
        if el.CurrentControlType().is_err() {
            return none;
        }
        let count = (|| {
            let cond = uia.CreateTrueCondition().ok()?;
            let arr = el.FindAll(TreeScope_Descendants, &cond).ok()?;
            arr.Length().ok().map(|l| l as usize)
        })();
        WindowProbe {
            responded: true,
            element_count: count,
        }
    }

    enum WalkMsg {
        Rows(Vec<uia::ElementRow>),
        Done { truncated: bool },
        Failed(String),
    }

    pub fn walk_window(
        hwnd: i64,
        filter: &uia::DetailFilter,
        caps: uia::WalkCaps,
        region: Option<uia::UiRect>,
    ) -> WalkOutcome {
        // ワーカー枠が無ければ spawn せず busy として即返す (H-3)
        let Some(guard) = try_acquire_worker() else {
            return WalkOutcome {
                rows: Vec::new(),
                truncated: true,
                notes: vec![
                    "UI Automation is busy (too many concurrent UIA operations); try again shortly"
                        .into(),
                ],
            };
        };
        let (tx, rx) = mpsc::channel::<WalkMsg>();
        let filter = filter.clone();
        std::thread::spawn(move || {
            let _guard = guard;
            let (_com, uia) = match unsafe { new_uia() } {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = tx.send(WalkMsg::Failed(e));
                    return;
                }
            };
            let root = match unsafe { element_from_hwnd(&uia, hwnd) } {
                Ok(el) => el,
                Err(e) => {
                    let _ = tx.send(WalkMsg::Failed(e));
                    return;
                }
            };
            let walker = match unsafe { uia.ControlViewWalker() } {
                Ok(w) => w,
                Err(e) => {
                    let _ = tx.send(WalkMsg::Failed(format!("UI Automation walker unavailable: {}", e)));
                    return;
                }
            };
            let started = Instant::now();
            let mut ledger = uia::WalkLedger::new(caps);
            let mut batch: Vec<uia::ElementRow> = Vec::new();
            unsafe {
                traverse(&walker, &root, caps.max_depth, &mut |el, depth| {
                    if !ledger.can_continue(started.elapsed()) {
                        // 件数上限か時間切れ。どちらも不完全な結果
                        ledger.mark_truncated();
                        return false;
                    }
                    let Some(row) = read_row(el, depth) else {
                        return true; // 要素が消えた。部分木ごと飛ばす
                    };
                    // 深さ上限の要素に子があるなら、掘れなかった
                    // 分だけ結果は不完全になる
                    if depth >= caps.max_depth
                        && walker.GetFirstChildElement(el).is_ok()
                    {
                        ledger.mark_truncated();
                    }
                    // region scope では中心ルールで要素を絞る。
                    // 絞り込みは DetailFilter と同じく「返す行」
                    // への適用で、走査 (子への降下) は範囲外の
                    // 要素でも続ける (範囲内の要素が、範囲外の
                    // 親の下にあることが普通のため)
                    if let Some(region) = region {
                        if !uia::element_in_region(row.rect, region) {
                            return true;
                        }
                    }
                    if filter.matches(&row.name, &row.control_type) {
                        if !ledger.record() {
                            return false;
                        }
                        batch.push(row);
                        if batch.len() >= 32 {
                            let rows = std::mem::take(&mut batch);
                            if tx.send(WalkMsg::Rows(rows)).is_err() {
                                return false;
                            }
                        }
                    }
                    true
                });
            }
            if !batch.is_empty() {
                let _ = tx.send(WalkMsg::Rows(batch));
            }
            let _ = tx.send(WalkMsg::Done {
                truncated: ledger.truncated(),
            });
        });
        // 呼び出し側の待ちは「時間予算 + 猶予」。ワーカーが予算内で
        // 自ら止めるのが本筋で、ここは無応答アプリへの保険
        let deadline = Instant::now() + caps.budget + Duration::from_secs(2);
        let mut out = WalkOutcome {
            rows: Vec::new(),
            truncated: false,
            notes: Vec::new(),
        };
        loop {
            let Some(remain) = deadline.checked_duration_since(Instant::now()) else {
                out.truncated = true;
                out.notes.push(
                    "UIA walk did not finish within the time budget; partial result".into(),
                );
                return out;
            };
            match rx.recv_timeout(remain) {
                Ok(WalkMsg::Rows(rows)) => out.rows.extend(rows),
                Ok(WalkMsg::Done { truncated }) => {
                    out.truncated = truncated;
                    return out;
                }
                Ok(WalkMsg::Failed(e)) => {
                    out.notes.push(e);
                    return out;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    out.truncated = true;
                    out.notes.push(
                        "UIA walk did not finish within the time budget; partial result".into(),
                    );
                    return out;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    out.truncated = true;
                    out.notes.push("UIA worker stopped unexpectedly".into());
                    return out;
                }
            }
        }
    }

    pub fn invoke_on_element(
        hwnd: i64,
        query: &uia::TargetQuery,
        action: uia::InvokeAction,
        value: Option<&str>,
        timeout: Duration,
        region: Option<uia::UiRect>,
        move_req: Option<uia::MoveRequest>,
        dest_limit: Option<uia::UiRect>,
        deadline: Instant,
        still_allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<InvokeOutcome, String> {
        // ワーカー枠が無ければ spawn せず busy として即返す (H-3)
        let Some(guard) = try_acquire_worker() else {
            return Err(
                "UI Automation is busy (too many concurrent UIA operations); try again shortly"
                    .into(),
            );
        };
        let (tx, rx) = mpsc::channel::<Result<InvokeOutcome, String>>();
        let query = query.clone();
        let value = value.map(|v| v.to_string());
        std::thread::spawn(move || {
            let _guard = guard;
            let result = unsafe {
                do_invoke(
                    hwnd,
                    &query,
                    action,
                    value.as_deref(),
                    region,
                    move_req,
                    dest_limit,
                    deadline,
                    &still_allowed,
                )
            };
            let _ = tx.send(result);
        });
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => Err(
                "UI Automation did not respond in time (the target application may be busy)"
                    .into(),
            ),
        }
    }


    pub fn read_text_on_element(
        hwnd: i64,
        query: &uia::TargetQuery,
        max_chars: i32,
        timeout: Duration,
        region: Option<uia::UiRect>,
        deadline: Instant,
        still_allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<TextOutcome, String> {
        let Some(guard) = try_acquire_worker() else {
            return Err(
                "UI Automation is busy (too many concurrent UIA operations); try again shortly"
                    .into(),
            );
        };
        let (tx, rx) = mpsc::channel::<Result<TextOutcome, String>>();
        let query = query.clone();
        std::thread::spawn(move || {
            let _guard = guard;
            let result = unsafe {
                do_read_text(hwnd, &query, max_chars, region, deadline, &still_allowed)
            };
            let _ = tx.send(result);
        });
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => Err("ui_text timed out".into()),
        }
    }

    unsafe fn do_read_text(
        hwnd: i64,
        query: &uia::TargetQuery,
        max_chars: i32,
        region: Option<uia::UiRect>,
        deadline: Instant,
        still_allowed: &Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<TextOutcome, String> {
        let cancelled = || Instant::now() >= deadline || !still_allowed();
        if cancelled() {
            return Err("ui_text was cancelled (timed out or permission revoked)".into());
        }
        let (_com, uia) = new_uia()?;
        let root = element_from_hwnd(&uia, hwnd)?;
        let walker = uia
            .ControlViewWalker()
            .map_err(|e| format!("UI Automation walker unavailable: {}", e))?;
        let mut found: Vec<(IUIAutomationElement, String, String)> = Vec::new();
        let mut visited = 0usize;
        let mut capped = false;
        let mut aborted = false;
        traverse(&walker, &root, SEARCH_MAX_DEPTH, &mut |el, _depth| {
            visited += 1;
            if visited > SEARCH_MAX_VISITED {
                capped = true;
                return false;
            }
            if cancelled() {
                aborted = true;
                return false;
            }
            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
            let ct = uia::control_type_name(el.CurrentControlType().map(|c| c.0).unwrap_or(0));
            if query.matches(&name, &ct) {
                if let Some(region) = region {
                    let in_region = el
                        .CurrentBoundingRectangle()
                        .map(|r| {
                            uia::element_in_region(
                                uia::UiRect {
                                    left: r.left,
                                    top: r.top,
                                    right: r.right,
                                    bottom: r.bottom,
                                },
                                region,
                            )
                        })
                        .unwrap_or(false);
                    if !in_region {
                        return true;
                    }
                }
                found.push((el.clone(), name, ct));
            }
            true
        });
        if aborted {
            return Err("ui_text was cancelled (timed out or permission revoked)".into());
        }
        let (el, name, ct) = match uia::pick_unique(found) {
            Ok(p) => p,
            Err(f) => {
                let mut msg = f.describe(query);
                if capped {
                    msg.push_str(" (the search hit its size cap; narrow the query)");
                }
                return Err(msg);
            }
        };
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
            return Err("refusing to read a password field".into());
        }
        if cancelled() {
            return Err("ui_text was cancelled (timed out or permission revoked)".into());
        }
        // TextPattern 優先、無ければ ValuePattern (単一行入力欄)
        let text = if let Ok(p) =
            el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        {
            let range = p
                .DocumentRange()
                .map_err(|e| format!("DocumentRange failed: {}", e))?;
            range
                .GetText(max_chars + 1)
                .map(|b| b.to_string())
                .map_err(|e| format!("GetText failed: {}", e))?
        } else if let Ok(p) =
            el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        {
            p.CurrentValue()
                .map(|b| b.to_string())
                .map_err(|e| format!("CurrentValue failed: {}", e))?
        } else {
            return Err(
                "element does not support Text or Value pattern (no readable text)".into(),
            );
        };
        let truncated = text.chars().count() > max_chars as usize;
        let text: String = text.chars().take(max_chars as usize).collect();
        Ok(TextOutcome {
            element_name: name,
            control_type: ct,
            text,
            truncated,
        })
    }

    unsafe fn do_invoke(
        hwnd: i64,
        query: &uia::TargetQuery,
        action: uia::InvokeAction,
        value: Option<&str>,
        region: Option<uia::UiRect>,
        move_req: Option<uia::MoveRequest>,
        dest_limit: Option<uia::UiRect>,
        deadline: Instant,
        still_allowed: &Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<InvokeOutcome, String> {
        // 期限切れ・許可取り消しの判定 (H-3)。呼び出し側が
        // タイムアウトで諦めた後や、持ち主が共有/UIA 操作を
        // 切った後にパターンを実行しないための門番
        let cancelled = || Instant::now() >= deadline || !still_allowed();
        if cancelled() {
            return Err(
                "ui_invoke was cancelled before execution (timed out or permission revoked)"
                    .into(),
            );
        }
        let (_com, uia) = new_uia()?;
        let root = element_from_hwnd(&uia, hwnd)?;
        let walker = uia
            .ControlViewWalker()
            .map_err(|e| format!("UI Automation walker unavailable: {}", e))?;
        // 対象は実行のたびに引き直す。候補は (要素, 名前, 種別) で
        // 集め、lib の照合で一意に特定できた場合だけ実行する
        let mut found: Vec<(IUIAutomationElement, String, String)> = Vec::new();
        let mut visited = 0usize;
        let mut capped = false;
        let mut aborted = false;
        traverse(&walker, &root, SEARCH_MAX_DEPTH, &mut |el, _depth| {
            visited += 1;
            if visited > SEARCH_MAX_VISITED {
                capped = true;
                return false;
            }
            // 走査中も定期的に門番を見る (要素ごとの Instant
            // 取得は安い)。切れていたら即中断する
            if cancelled() {
                aborted = true;
                return false;
            }
            let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
            let ct = uia::control_type_name(el.CurrentControlType().map(|c| c.0).unwrap_or(0));
            if query.matches(&name, &ct) {
                // region scope では中心が範囲内の要素だけを
                // 候補にする (矩形が取れない要素は候補に
                // しない)。ただし restore は最小化中の窓 (矩形
                // が画面外ダミー) を前面へ戻す操作なので、この
                // 絞り込みの対象にしない
                if let Some(region) = region.filter(|_| action != uia::InvokeAction::Restore) {
                    let in_region = el
                        .CurrentBoundingRectangle()
                        .map(|r| {
                            uia::element_in_region(
                                uia::UiRect {
                                    left: r.left,
                                    top: r.top,
                                    right: r.right,
                                    bottom: r.bottom,
                                },
                                region,
                            )
                        })
                        .unwrap_or(false);
                    if !in_region {
                        return true;
                    }
                }
                found.push((el.clone(), name, ct));
            }
            true
        });
        if aborted {
            return Err(
                "ui_invoke was cancelled before execution (timed out or permission revoked)"
                    .into(),
            );
        }
        let picked = match uia::pick_unique(found) {
            Ok(p) => p,
            Err(f) => {
                let mut msg = f.describe(query);
                if capped {
                    msg.push_str(" (the search hit its size cap; narrow the query)");
                }
                return Err(msg);
            }
        };
        let (el, name, ct) = picked;
        // move の行き先チェック: scope の制限矩形がある場合、
        // 移動後の中心がその中になければ実行しない (中心
        // ルールを行き先にも適用する)
        if action == uia::InvokeAction::Move {
            let Some(mv) = move_req else {
                return Err("move requires x and y".into());
            };
            if let Some(limit) = dest_limit {
                let cur = el.CurrentBoundingRectangle().map_err(|e| {
                    format!("could not read the element's current rectangle: {}", e)
                })?;
                let cur = uia::UiRect {
                    left: cur.left,
                    top: cur.top,
                    right: cur.right,
                    bottom: cur.bottom,
                };
                if !uia::element_in_region(mv.result_rect(cur), limit) {
                    return Err(
                        "move destination is outside the shared scope (the moved element's center must stay inside)"
                            .into(),
                    );
                }
            }
        }
        // 実行直前の最終門番 (H-3): ここを過ぎたらパターンは
        // 実行しない
        if cancelled() {
            return Err(
                "ui_invoke was cancelled before execution (timed out or permission revoked)"
                    .into(),
            );
        }
        run_pattern(&el, action, value, move_req)?;
        Ok(InvokeOutcome {
            element_name: name,
            control_type: ct,
        })
    }

    /// パターンを取得して実行する。要素がそのパターンを持たな
    /// ければ、その旨を明確なエラーにする (黙って別の手段に
    /// 落ちることはしない)
    unsafe fn run_pattern(
        el: &IUIAutomationElement,
        action: uia::InvokeAction,
        value: Option<&str>,
        move_req: Option<uia::MoveRequest>,
    ) -> Result<(), String> {
        let unsupported = || {
            format!(
                "element does not support the {} pattern (action: {})",
                action.pattern_name(),
                action.as_str()
            )
        };
        let failed = |e: windows::core::Error| format!("{} failed: {}", action.as_str(), e);
        match action {
            uia::InvokeAction::Invoke => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .map_err(|_| unsupported())?;
                p.Invoke().map_err(failed)
            }
            uia::InvokeAction::Toggle => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .map_err(|_| unsupported())?;
                p.Toggle().map_err(failed)
            }
            uia::InvokeAction::Expand | uia::InvokeAction::Collapse => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                        UIA_ExpandCollapsePatternId,
                    )
                    .map_err(|_| unsupported())?;
                if matches!(action, uia::InvokeAction::Expand) {
                    p.Expand().map_err(failed)
                } else {
                    p.Collapse().map_err(failed)
                }
            }
            uia::InvokeAction::Select => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    )
                    .map_err(|_| unsupported())?;
                p.Select().map_err(failed)
            }
            uia::InvokeAction::SetValue => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .map_err(|_| unsupported())?;
                let v = BSTR::from(value.unwrap_or(""));
                p.SetValue(&v).map_err(failed)
            }
            uia::InvokeAction::Move => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationTransformPattern>(UIA_TransformPatternId)
                    .map_err(|_| unsupported())?;
                let Some(mv) = move_req else {
                    return Err("move requires x and y".into());
                };
                // 動かせない要素 (CanMove が false) は、黙って
                // 失敗させるのでなく理由を返す
                match p.CurrentCanMove() {
                    Ok(can) if !can.as_bool() => {
                        return Err("element cannot be moved (Transform CanMove is false)".into());
                    }
                    _ => {}
                }
                // 大きさの指定がある場合だけ Resize も使う
                // (Transform は Move と Resize が別メソッド)
                if mv.width.is_some() || mv.height.is_some() {
                    match p.CurrentCanResize() {
                        Ok(can) if !can.as_bool() => {
                            return Err(
                                "element cannot be resized (Transform CanResize is false)".into(),
                            );
                        }
                        _ => {}
                    }
                    let cur = el
                        .CurrentBoundingRectangle()
                        .map_err(|e| format!("move failed: {}", e))?;
                    let dest = mv.result_rect(uia::UiRect {
                        left: cur.left,
                        top: cur.top,
                        right: cur.right,
                        bottom: cur.bottom,
                    });
                    p.Resize(dest.width() as f64, dest.height() as f64)
                        .map_err(failed)?;
                }
                p.Move(mv.x as f64, mv.y as f64).map_err(failed)
            }
            uia::InvokeAction::Restore => {
                let p = el
                    .GetCurrentPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId)
                    .map_err(|_| unsupported())?;
                p.SetWindowVisualState(WindowVisualState_Normal)
                    .map_err(failed)
            }
        }
    }
}
