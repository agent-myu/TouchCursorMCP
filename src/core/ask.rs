//! F18: 持ち主入力のロングポーリング (`ask` ツール) の純粋ロジックと待機キュー管理。
//!
//! Win32 API に依存しない形で、引数バリデーション・待機エントリ管理・
//! 同一相手による置き換え・最古順ソート・断り後クールダウン (60 秒)・
//! 共有停止時の中断・トースト通知用 XML 生成をまとめる。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `timeout_ms` の既定値 (55 秒)
pub const DEFAULT_TIMEOUT_MS: u64 = 55_000;
/// `timeout_ms` の上限 (120 秒)
pub const MAX_TIMEOUT_MS: u64 = 120_000;
/// 質問文の最大文字数
pub const MAX_QUESTION_CHARS: usize = 1_000;
/// 回答文の最大文字数
pub const MAX_ANSWER_CHARS: usize = 10_000;
/// 断られたあとの同一相手クールダウン (60 秒)
pub const DECLINE_COOLDOWN_SECS: u64 = 60;
/// Windows トースト通知用の AppUserModelID
pub const TOAST_AUMID: &str = "TouchCursorMCP.App";
/// `SetWindowDisplayAffinity` 用: キャプチャ制限なし (キャプチャに含める)
pub const WDA_NONE: u32 = 0x0000_0000;
/// `SetWindowDisplayAffinity` 用: キャプチャから除外する (既定)
pub const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

/// 待機中の `ask` が終了する理由
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskOutcome {
    /// 持ち主が回答を送信した
    Answered(String),
    /// 持ち主が断った（× / Esc / 断るボタン）
    Declined,
    /// 共有停止により中断された（クールダウンは付けない）
    SharingStopped,
    /// 同じ相手からの新しい `ask` に置き換えられた（クールダウンは付けない）
    Replaced,
}

/// GUI の宛先一覧に表示する待機スナップショット
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAskSummary {
    pub id: u64,
    pub caller: String,
    pub question: String,
    pub created_at: Instant,
}

struct PendingAskEntry {
    id: u64,
    caller: String,
    question: String,
    created_at: Instant,
    tx: Sender<AskOutcome>,
}

struct AskQueueInner {
    /// 呼び出し元名 (`caller`) -> 待機エントリ (1 相手につき最大 1 件)
    pending: HashMap<String, PendingAskEntry>,
    /// 断られた相手のクールダウン期限
    cooldowns: HashMap<String, Instant>,
}

/// 複数エージェントの `ask` 待機と断りクールダウンを管理するスレッドセーフなキュー
pub struct AskQueue {
    next_id: AtomicU64,
    inner: Mutex<AskQueueInner>,
}

impl Default for AskQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl AskQueue {
    pub fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            inner: Mutex::new(AskQueueInner {
                pending: HashMap::new(),
                cooldowns: HashMap::new(),
            }),
        }
    }

    /// 新しい `ask` 待機を登録する。
    ///
    /// - クールダウン中なら `Err(残り秒数)` を返す。
    /// - 同じ `caller` の既存待機があれば `AskOutcome::Replaced` で解放して置き換える。
    pub fn register(
        &self,
        caller: &str,
        question: String,
        now: Instant,
    ) -> Result<(u64, Receiver<AskOutcome>), u64> {
        let mut g = self.inner.lock().unwrap();
        if let Some(&until) = g.cooldowns.get(caller) {
            if now < until {
                let rem = until.duration_since(now).as_secs().saturating_add(1);
                return Err(rem);
            }
            g.cooldowns.remove(caller);
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        if let Some(old) = g.pending.insert(
            caller.to_string(),
            PendingAskEntry {
                id,
                caller: caller.to_string(),
                question,
                created_at: now,
                tx,
            },
        ) {
            let _ = old.tx.send(AskOutcome::Replaced);
        }
        Ok((id, rx))
    }

    /// 待機中の一覧を「一番長く待っている相手」順 (`created_at` 昇順、同値なら `id` 昇順) で返す。
    pub fn ordered_pending(&self) -> Vec<PendingAskSummary> {
        let g = self.inner.lock().unwrap();
        let mut list: Vec<PendingAskSummary> = g
            .pending
            .values()
            .map(|e| PendingAskSummary {
                id: e.id,
                caller: e.caller.clone(),
                question: e.question.clone(),
                created_at: e.created_at,
            })
            .collect();
        list.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
        list
    }

    /// 指定 `id` の待機へ回答を送って完了する。該当があれば相手名を返す。
    pub fn answer(&self, id: u64, text: &str) -> Option<String> {
        let clamped = clamp_answer(text);
        let entry = {
            let mut g = self.inner.lock().unwrap();
            let key = g
                .pending
                .iter()
                .find(|(_, e)| e.id == id)
                .map(|(k, _)| k.clone());
            key.and_then(|k| g.pending.remove(&k))
        }?;
        let caller = entry.caller.clone();
        let _ = entry.tx.send(AskOutcome::Answered(clamped));
        Some(caller)
    }

    /// 指定 `id` の待機を断り、60 秒のクールダウンを開始する。該当があれば相手名を返す。
    pub fn decline(&self, id: u64, now: Instant) -> Option<String> {
        let entry = {
            let mut g = self.inner.lock().unwrap();
            let key = g
                .pending
                .iter()
                .find(|(_, e)| e.id == id)
                .map(|(k, _)| k.clone());
            let entry = key.and_then(|k| g.pending.remove(&k))?;
            g.cooldowns.insert(
                entry.caller.clone(),
                now + Duration::from_secs(DECLINE_COOLDOWN_SECS),
            );
            entry
        };
        let caller = entry.caller.clone();
        let _ = entry.tx.send(AskOutcome::Declined);
        Some(caller)
    }

    /// 待機中の全件を断り、各相手に 60 秒のクールダウンを開始する。断った相手名一覧を返す。
    pub fn decline_all(&self, now: Instant) -> Vec<String> {
        let entries: Vec<PendingAskEntry> = {
            let mut g = self.inner.lock().unwrap();
            let drained: Vec<PendingAskEntry> = g.pending.drain().map(|(_, v)| v).collect();
            let until = now + Duration::from_secs(DECLINE_COOLDOWN_SECS);
            for e in &drained {
                g.cooldowns.insert(e.caller.clone(), until);
            }
            drained
        };
        let mut callers = Vec::with_capacity(entries.len());
        for e in entries {
            callers.push(e.caller);
            let _ = e.tx.send(AskOutcome::Declined);
        }
        callers
    }

    /// 共有停止またはアプリ終了時に全待機を即解放する（クールダウンは付けない）。
    pub fn cancel_all_on_stop(&self) -> Vec<String> {
        let entries: Vec<PendingAskEntry> = {
            let mut g = self.inner.lock().unwrap();
            g.pending.drain().map(|(_, v)| v).collect()
        };
        let mut callers = Vec::with_capacity(entries.len());
        for e in entries {
            callers.push(e.caller);
            let _ = e.tx.send(AskOutcome::SharingStopped);
        }
        callers
    }

    /// タイムアウトした待機 `id` を安全に取り除く。
    /// すでに同じ相手が新しい `id` で置き換わっていた場合は触らない (ABA 防止)。
    pub fn remove_if_id(&self, id: u64) -> Option<String> {
        let mut g = self.inner.lock().unwrap();
        let key = g
            .pending
            .iter()
            .find(|(_, e)| e.id == id)
            .map(|(k, _)| k.clone())?;
        g.pending.remove(&key).map(|e| e.caller)
    }
}

/// `timeout_ms` 引数を `[0, MAX_TIMEOUT_MS]` に丸める。省略・負値は既定 55,000 ms。
pub fn clamp_timeout_ms(v: Option<i64>) -> u64 {
    match v {
        None => DEFAULT_TIMEOUT_MS,
        Some(n) if n < 0 => DEFAULT_TIMEOUT_MS,
        Some(n) => (n as u64).min(MAX_TIMEOUT_MS),
    }
}

/// `question` 引数を検証する。省略・空文字は許容し、1,000 文字超はエラー。
pub fn validate_question(q: Option<&str>) -> Result<String, String> {
    let s = q.unwrap_or("");
    let count = s.chars().count();
    if count > MAX_QUESTION_CHARS {
        return Err(format!(
            "question must be at most {} characters (got {})",
            MAX_QUESTION_CHARS, count
        ));
    }
    Ok(s.to_string())
}

/// 回答文を `MAX_ANSWER_CHARS` 文字以内に丸める (UTF-8 文字境界を壊さない)。
pub fn clamp_answer(s: &str) -> String {
    if s.chars().count() <= MAX_ANSWER_CHARS {
        s.to_string()
    } else {
        s.chars().take(MAX_ANSWER_CHARS).collect()
    }
}

/// 呼び出し元ラベルが空のときのフォールバックを揃える (`callout` と同じ `"agent"`)。
pub fn normalize_caller_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "agent".to_string()
    } else {
        trimmed.to_string()
    }
}

/// XML テキストノード用のエスケープ。制御文字 (タブ/改行以外) も除去する。
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\r' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// 指定文字数で短縮し、切り詰めた場合は末尾に `…` を付ける。
pub fn truncate_preview(s: &str, max_chars: usize) -> String {
    let compact = s.replace('\r', " ").replace('\n', " ");
    let trimmed = compact.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", head)
    }
}

/// 右下 callout 風表示の名前ラベル (`<caller>（クリックして返信）`) を組み立てる。
pub fn format_ask_callout_label(caller: &str) -> String {
    format!("{}（クリックして返信）", normalize_caller_label(caller))
}

/// 右下 callout 風表示の本文 (質問プレビュー、空なら案内文) を組み立てる。
pub fn format_ask_callout_text(question: &str) -> String {
    let preview = truncate_preview(question, 110);
    if preview.is_empty() {
        "入力を待っています".to_string()
    } else {
        preview
    }
}

/// `ask_in_capture` 設定値から `SetWindowDisplayAffinity` のフラグ値を返す。
pub fn ask_display_affinity(in_capture: bool) -> u32 {
    if in_capture {
        WDA_NONE
    } else {
        WDA_EXCLUDEFROMCAPTURE
    }
}

/// Windows トースト通知用の XML テンプレート (`ToastGeneric`) を組み立てる。
pub fn build_toast_xml(caller: &str, question: &str) -> String {
    let title = format!("{} からの問いかけ", normalize_caller_label(caller));
    let preview = truncate_preview(question, 140);
    let body = if preview.is_empty() {
        "入力を待っています（クリックして開く）".to_string()
    } else {
        preview
    };
    format!(
        "<toast activationType=\"foreground\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        xml_escape(&title),
        xml_escape(&body)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_clamps_to_default_and_max() {
        assert_eq!(clamp_timeout_ms(None), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(-10)), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(0)), 0);
        assert_eq!(clamp_timeout_ms(Some(30_000)), 30_000);
        assert_eq!(clamp_timeout_ms(Some(500_000)), MAX_TIMEOUT_MS);
    }

    #[test]
    fn question_validation_allows_empty_and_enforces_limit() {
        assert_eq!(validate_question(None).unwrap(), "");
        assert_eq!(validate_question(Some("")).unwrap(), "");
        let exact: String = "あ".repeat(MAX_QUESTION_CHARS);
        assert_eq!(validate_question(Some(&exact)).unwrap().chars().count(), MAX_QUESTION_CHARS);
        let over: String = "あ".repeat(MAX_QUESTION_CHARS + 1);
        assert!(validate_question(Some(&over)).is_err());
    }

    #[test]
    fn answer_clamps_at_char_boundary() {
        let exact: String = "漢".repeat(MAX_ANSWER_CHARS);
        assert_eq!(clamp_answer(&exact).chars().count(), MAX_ANSWER_CHARS);
        let over: String = "漢".repeat(MAX_ANSWER_CHARS + 50);
        assert_eq!(clamp_answer(&over).chars().count(), MAX_ANSWER_CHARS);
    }

    #[test]
    fn queue_orders_oldest_first_and_replaces_same_caller() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let (id1, rx1) = q.register("alpha", "first".into(), t0).unwrap();
        let (id2, _rx2) = q.register("beta", "second".into(), t0 + Duration::from_secs(2)).unwrap();

        let list = q.ordered_pending();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, id1);
        assert_eq!(list[0].caller, "alpha");
        assert_eq!(list[1].id, id2);
        assert_eq!(list[1].caller, "beta");

        // 同じ相手 (alpha) の再 ask は前の待機を Replaced で解放して置き換える
        let (id3, rx3) = q
            .register("alpha", "updated".into(), t0 + Duration::from_secs(5))
            .unwrap();
        assert_eq!(rx1.try_recv().unwrap(), AskOutcome::Replaced);

        // 今は beta が最古 (t0+2s) で先頭になる
        let list2 = q.ordered_pending();
        assert_eq!(list2.len(), 2);
        assert_eq!(list2[0].caller, "beta");
        assert_eq!(list2[1].id, id3);
        assert_eq!(list2[1].question, "updated");

        // 回答すると該当相手へ届く
        assert_eq!(q.answer(id3, "ok!").as_deref(), Some("alpha"));
        assert_eq!(rx3.try_recv().unwrap(), AskOutcome::Answered("ok!".into()));
        assert_eq!(q.ordered_pending().len(), 1);
    }

    #[test]
    fn decline_enforces_60s_cooldown_per_caller() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let (id1, rx1) = q.register("alpha", "q1".into(), t0).unwrap();
        let (_id2, _rx2) = q.register("beta", "q2".into(), t0).unwrap();

        assert_eq!(q.decline(id1, t0 + Duration::from_secs(1)).as_deref(), Some("alpha"));
        assert_eq!(rx1.try_recv().unwrap(), AskOutcome::Declined);

        // 同じ相手は 60 秒間拒否される
        let err = q
            .register("alpha", "retry".into(), t0 + Duration::from_secs(10))
            .unwrap_err();
        assert!(err > 0 && err <= DECLINE_COOLDOWN_SECS);

        // 別の相手は影響されない
        assert!(q
            .register("gamma", "hello".into(), t0 + Duration::from_secs(10))
            .is_ok());

        // 60 秒経過後は再登録できる
        assert!(q
            .register("alpha", "after".into(), t0 + Duration::from_secs(62))
            .is_ok());
    }

    #[test]
    fn stop_ordering_exposes_sharing_false_and_bumped_epoch_to_waiter() {
        use std::sync::atomic::{AtomicBool, AtomicU64};
        use std::sync::Arc;

        let q = Arc::new(AskQueue::new());
        let sharing = Arc::new(AtomicBool::new(true));
        let epoch = Arc::new(AtomicU64::new(1));
        let (_id, rx) = q.register("alpha", "q1".into(), Instant::now()).unwrap();

        let sharing_w = Arc::clone(&sharing);
        let epoch_w = Arc::clone(&epoch);
        let waiter = std::thread::spawn(move || {
            let outcome = rx.recv().unwrap();
            let observed_sharing = sharing_w.load(Ordering::SeqCst);
            let observed_epoch = epoch_w.load(Ordering::SeqCst);
            (outcome, observed_sharing, observed_epoch)
        });

        // stop_sharing と同じ順序: sharing=false / scope_epoch+1 を先に確定してから解放する
        sharing.store(false, Ordering::SeqCst);
        epoch.fetch_add(1, Ordering::SeqCst);
        let _ = q.cancel_all_on_stop();

        let (outcome, observed_sharing, observed_epoch) = waiter.join().unwrap();
        assert_eq!(outcome, AskOutcome::SharingStopped);
        assert!(!observed_sharing);
        assert_eq!(observed_epoch, 2);
    }

    #[test]
    fn cancel_all_on_stop_has_no_cooldown() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let (_id1, rx1) = q.register("alpha", "q1".into(), t0).unwrap();
        let callers = q.cancel_all_on_stop();
        assert_eq!(callers, vec!["alpha".to_string()]);
        assert_eq!(rx1.try_recv().unwrap(), AskOutcome::SharingStopped);
        // 共有停止での中断はクールダウンを付けない
        assert!(q
            .register("alpha", "again".into(), t0 + Duration::from_secs(1))
            .is_ok());
    }

    #[test]
    fn remove_if_id_prevents_aba_after_replace() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let (old_id, _rx1) = q.register("alpha", "old".into(), t0).unwrap();
        let (new_id, _rx2) = q.register("alpha", "new".into(), t0).unwrap();
        assert!(q.remove_if_id(old_id).is_none());
        assert_eq!(q.ordered_pending().len(), 1);
        assert_eq!(q.ordered_pending()[0].id, new_id);
        assert_eq!(q.remove_if_id(new_id).as_deref(), Some("alpha"));
        assert!(q.ordered_pending().is_empty());
    }

    #[test]
    fn toast_xml_escapes_special_chars_and_handles_empty_question() {
        let xml = build_toast_xml("a&b<c>", "hello \"world\" & <script>");
        assert!(xml.contains("a&amp;b&lt;c&gt; からの問いかけ"));
        assert!(xml.contains("hello &quot;world&quot; &amp; &lt;script&gt;"));

        let empty_xml = build_toast_xml("", "");
        assert!(empty_xml.contains("agent からの問いかけ"));
        assert!(empty_xml.contains("入力を待っています"));
    }

    #[test]
    fn ask_callout_label_places_reply_hint_after_caller_and_keeps_body_clean() {
        assert_eq!(format_ask_callout_label(""), "agent（クリックして返信）");
        assert_eq!(format_ask_callout_label("  "), "agent（クリックして返信）");
        assert_eq!(
            format_ask_callout_label("worker-1"),
            "worker-1（クリックして返信）"
        );

        assert_eq!(format_ask_callout_text(""), "入力を待っています");
        assert_eq!(format_ask_callout_text("確認してもよい？"), "確認してもよい？");
        assert!(!format_ask_callout_text("確認してもよい？").contains("クリックして返信"));
        let long_q = "あ".repeat(130);
        let preview = format_ask_callout_text(&long_q);
        assert_eq!(preview.chars().count(), 110);
        assert!(preview.ends_with('…'));
    }

    #[test]
    fn ask_display_affinity_switches_between_exclude_and_none() {
        assert_eq!(ask_display_affinity(false), WDA_EXCLUDEFROMCAPTURE);
        assert_eq!(ask_display_affinity(true), WDA_NONE);
    }
}
