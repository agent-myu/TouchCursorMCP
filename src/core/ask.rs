//! F18: 非同期持ち主入力 (`ask` / `ask_result` ツール) の純粋ロジックとジョブキュー管理。
//!
//! Win32 API に依存しない形で、引数バリデーション・ジョブ ID 生成・
//! 待機/完了ジョブ管理・所有権照合・同一相手による置き換え (`cancelled`)・
//! 期限切れの遅延判定 (`expired`)・結果保持 (TTL / 件数上限)・最古順ソート・
//! 断り後クールダウン (60 秒)・共有停止時の中断 (`cancelled`)・
//! ISO 8601 (ローカル TZ オフセット付き) 時刻整形・トースト通知用 XML 生成をまとめる。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// `timeout_ms` の既定値 (30 分)
pub const DEFAULT_TIMEOUT_MS: u64 = 1_800_000;
/// `timeout_ms` の下限 (1 秒)
pub const MIN_TIMEOUT_MS: u64 = 1_000;
/// `timeout_ms` の上限 (4 時間)
pub const MAX_TIMEOUT_MS: u64 = 14_400_000;
/// `ask_result` の `wait_ms` 既定値 (120 秒)
pub const DEFAULT_WAIT_MS: u64 = 120_000;
/// `ask_result` の `wait_ms` 上限 (120 秒)
pub const MAX_WAIT_MS: u64 = 120_000;
/// 質問文の最大文字数
pub const MAX_QUESTION_CHARS: usize = 1_000;
/// 回答文の最大文字数
pub const MAX_ANSWER_CHARS: usize = 10_000;
/// 断られたあとの同一相手クールダウン (60 秒)
pub const DECLINE_COOLDOWN_SECS: u64 = 60;
/// 完了・終了後の結果保持期間 (30 分)
pub const RESULT_TTL_SECS: u64 = 1_800;
/// メモリ内に保持するジョブ数の上限 (Pending は退避しない)
pub const MAX_RETAINED_JOBS: usize = 64;
/// Windows トースト通知用の AppUserModelID
pub const TOAST_AUMID: &str = "TouchCursorMCP.App";
/// `SetWindowDisplayAffinity` 用: キャプチャ制限なし (キャプチャに含める)
pub const WDA_NONE: u32 = 0x0000_0000;
/// `SetWindowDisplayAffinity` 用: キャプチャから除外する (既定)
pub const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

static JOB_ID_FALLBACK_SEQ: AtomicU64 = AtomicU64::new(1);

/// 8 ランダムバイトから 16 文字の小文字 hex `job_id` を生成する (`shell_jobs.rs` と同形)。
pub fn generate_job_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    } else {
        let seq = JOB_ID_FALLBACK_SEQ.fetch_add(1, Ordering::Relaxed);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{:x}-{:x}", ts, seq)
    }
}

/// UNIX 秒と UTC オフセット (分) からローカル暦日・時刻 `(year, month, day, hour, min, sec)` を返す。
fn unix_to_local_parts(unix_secs: i64, offset_minutes: i32) -> (i64, i64, i64, i64, i64, i64) {
    let local_secs = unix_secs.saturating_add((offset_minutes as i64).saturating_mul(60));
    let days = local_secs.div_euclid(86_400);
    let secs = local_secs.rem_euclid(86_400);
    // civil from days (Howard Hinnant のアルゴリズム)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, secs / 3_600, (secs % 3_600) / 60, secs % 60)
}

/// UNIX 秒と UTC オフセット (分、東向き正: JST = +540, EST = -300) から
/// ISO 8601 文字列 (例: `2026-12-18T21:30:00+09:00`) を生成する。
pub fn format_iso8601_with_offset(unix_secs: i64, offset_minutes: i32) -> String {
    let (y, m, d, hh, mm, ss) = unix_to_local_parts(unix_secs, offset_minutes);
    let sign = if offset_minutes >= 0 { '+' } else { '-' };
    let abs_off = offset_minutes.unsigned_abs();
    let off_h = abs_off / 60;
    let off_m = abs_off % 60;

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{}{:02}:{:02}",
        y, m, d, hh, mm, ss, sign, off_h, off_m
    )
}

/// 問いかけの受信・期限時刻をローカル `HH:MM` または `MM/DD HH:MM` に整形する。
pub fn format_ask_time(unix_secs: i64, offset_minutes: i32, include_date: bool) -> String {
    let (_, m, d, hh, mm, _) = unix_to_local_parts(unix_secs, offset_minutes);
    if include_date {
        format!("{:02}/{:02} {:02}:{:02}", m, d, hh, mm)
    } else {
        format!("{:02}:{:02}", hh, mm)
    }
}

fn needs_date_prefix(
    created_at_unix: i64,
    expires_at_unix: i64,
    now_unix: i64,
    offset_minutes: i32,
) -> bool {
    let (cy, cm, cd, _, _, _) = unix_to_local_parts(created_at_unix, offset_minutes);
    let (ey, em, ed, _, _, _) = unix_to_local_parts(expires_at_unix, offset_minutes);
    let (ny, nm, nd, _, _, _) = unix_to_local_parts(now_unix, offset_minutes);
    (cy, cm, cd) != (ny, nm, nd) || (ey, em, ed) != (ny, nm, nd) || (cy, cm, cd) != (ey, em, ed)
}

/// `ask` ダイアログのコンボボックス 1 行を整形する。
/// 当日内に収まる場合は `HH:MM`、日付跨ぎ・当日以外は誤解防止のため `MM/DD HH:MM` を付ける。
pub fn format_ask_combo_item(
    index: usize,
    total: usize,
    caller: &str,
    created_at_unix: i64,
    expires_at_unix: i64,
    now_unix: i64,
    offset_minutes: i32,
) -> String {
    let show_date = needs_date_prefix(created_at_unix, expires_at_unix, now_unix, offset_minutes);
    let recv = format_ask_time(created_at_unix, offset_minutes, show_date);
    let exp = format_ask_time(expires_at_unix, offset_minutes, show_date);
    if total > 1 {
        format!("#{} {} {} 受信 / {} 期限", index + 1, caller, recv, exp)
    } else {
        format!("{} {} 受信 / {} 期限", caller, recv, exp)
    }
}

/// `ask` ダイアログのポーリング状態 1 行を整形する。
pub fn format_ask_poll_status(
    waiting_count: usize,
    last_polled_at_unix: Option<i64>,
    offset_minutes: i32,
) -> String {
    if waiting_count > 0 {
        "相手は待機中".to_string()
    } else if let Some(ts) = last_polled_at_unix {
        let (_, _, _, hh, mm, ss) = unix_to_local_parts(ts, offset_minutes);
        format!("最終確認 {:02}:{:02}:{:02}", hh, mm, ss)
    } else {
        "まだ確認なし".to_string()
    }
}

/// `ask` ジョブの状態
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskStatus {
    /// 持ち主の入力待ち
    Pending,
    /// 持ち主が回答を送信した
    Answered,
    /// 持ち主が断った（× / Esc / 断るボタン）
    Declined,
    /// 期限切れになった
    Expired,
    /// 共有停止・終了、または同一呼び出し元の再 `ask` 置き換えで中断された
    Cancelled,
}

impl AskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Answered => "answered",
            Self::Declined => "declined",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        self != Self::Pending
    }
}

/// `ask` 登録直後の戻り情報
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisteredAsk {
    pub job_id: String,
    pub timeout_ms: u64,
    pub expires_at_unix: i64,
    /// 同一呼び出し元の先行 `Pending` ジョブを置き換えて `Cancelled` にした場合の旧 ID
    pub replaced_job_id: Option<String>,
}

/// `ask_result` が返すジョブ結果スナップショット
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskResult {
    pub job_id: String,
    pub status: AskStatus,
    pub text: Option<String>,
    pub acted_at_unix: Option<i64>,
    pub waited_ms: u64,
}

/// GUI の宛先一覧に表示する待機スナップショット
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAskSummary {
    pub job_id: String,
    pub caller: String,
    pub question: String,
    pub created_at: Instant,
    pub created_at_unix: i64,
    pub deadline: Instant,
    pub expires_at_unix: i64,
}

/// 期限切れになった 1 件の情報 (タイマによる通知・UI 更新・ログ用)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpiredAsk {
    pub job_id: String,
    pub caller: String,
    pub waited_ms: u64,
    pub acted_at_unix: i64,
}

/// 回答・拒否・キャンセルの確定結果 (UI 同期・ログ用)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskActionOutcome {
    pub job_id: String,
    pub caller: String,
    pub status: AskStatus,
    pub waited_ms: u64,
    pub acted_at_unix: i64,
    pub answer_chars: usize,
}

/// トーストや callout クリック時に `job_id` の現在状態を調べるための結果
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskJobState {
    Pending(PendingAskSummary),
    Terminal { caller: String, status: AskStatus },
    NotFound,
}

struct AskJobRecord {
    job_id: String,
    owner_id: String,
    caller: String,
    question: String,
    status: AskStatus,
    text: Option<String>,
    created_at: Instant,
    created_at_unix: i64,
    deadline: Instant,
    expires_at_unix: i64,
    acted_at_instant: Option<Instant>,
    acted_at_unix: Option<i64>,
    waited_ms: Option<u64>,
    waiting_count: usize,
    last_polled_at_unix: Option<i64>,
    seq: u64,
}

struct AskQueueInner {
    /// 全保持ジョブ (`job_id` -> 記録)
    jobs: HashMap<String, AskJobRecord>,
    /// 挿入順 (最古の終端ジョブから退避するための順序キュー)
    order: VecDeque<String>,
    /// 呼び出し元プリンシパル (`owner_id`) -> 待機中 `job_id` (1 プリンシパルにつき最大 1 件)
    pending_by_owner: HashMap<String, String>,
    /// 断られたプリンシパル (`owner_id`) のクールダウン期限
    cooldowns: HashMap<String, Instant>,
    /// 遅延期限切れで遷移済みだが、まだ `expire_due` で回収されていない件
    unnotified_expired: Vec<ExpiredAsk>,
    /// 終端ジョブの保持上限件数
    max_retained: usize,
    /// 終端ジョブの保持期間 (秒)
    ttl_secs: u64,
    /// 最古順ソートのタイブレーカ用単調連番
    next_seq: u64,
}

/// 複数エージェントの非同期 `ask` 待機・結果保持・期限切れ・断りクールダウンを管理するスレッドセーフなキュー
pub struct AskQueue {
    inner: Mutex<AskQueueInner>,
    cond: Condvar,
}

impl Default for AskQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl AskQueue {
    pub fn new() -> Self {
        Self::with_retention(MAX_RETAINED_JOBS, RESULT_TTL_SECS)
    }

    pub fn with_retention(max_retained: usize, ttl_secs: u64) -> Self {
        Self {
            inner: Mutex::new(AskQueueInner {
                jobs: HashMap::new(),
                order: VecDeque::new(),
                pending_by_owner: HashMap::new(),
                cooldowns: HashMap::new(),
                unnotified_expired: Vec::new(),
                max_retained: max_retained.max(1),
                ttl_secs: ttl_secs.max(1),
                next_seq: 1,
            }),
            cond: Condvar::new(),
        }
    }

    /// 期限超過した `Pending` ジョブを `Expired` へ遷移し、TTL 超過・上限超過の終端ジョブを整理する。
    /// 1 件以上が新たに `Expired` へ遷移したら `true` を返す (呼び出し元で `cond.notify_all()` するため)。
    fn expire_due_inner(g: &mut AskQueueInner, now: Instant, now_unix: i64) -> bool {
        let due_owners: Vec<(String, String)> = g
            .pending_by_owner
            .iter()
            .filter_map(|(owner_id, jid)| {
                let rec = g.jobs.get(jid)?;
                if rec.status == AskStatus::Pending && now >= rec.deadline {
                    Some((owner_id.clone(), jid.clone()))
                } else {
                    None
                }
            })
            .collect();

        let mut any_expired = false;
        for (owner_id, jid) in due_owners {
            g.pending_by_owner.remove(&owner_id);
            if let Some(rec) = g.jobs.get_mut(&jid) {
                if rec.status == AskStatus::Pending {
                    let waited_ms = now.saturating_duration_since(rec.created_at).as_millis() as u64;
                    rec.status = AskStatus::Expired;
                    rec.acted_at_instant = Some(now);
                    rec.acted_at_unix = Some(now_unix);
                    rec.waited_ms = Some(waited_ms);
                    g.unnotified_expired.push(ExpiredAsk {
                        job_id: jid,
                        caller: rec.caller.clone(),
                        waited_ms,
                        acted_at_unix: now_unix,
                    });
                    any_expired = true;
                }
            }
        }

        Self::prune_expired_results(g, now);
        let cap = g.max_retained;
        Self::evict_terminal_to_cap(g, cap);
        any_expired
    }

    /// 完了・終了から `ttl_secs` 秒以上経過した終端ジョブを削除する (`Pending` は絶対に消さない)。
    fn prune_expired_results(g: &mut AskQueueInner, now: Instant) {
        let ttl = Duration::from_secs(g.ttl_secs);
        let mut keep = VecDeque::with_capacity(g.order.len());
        while let Some(jid) = g.order.pop_front() {
            let remove = match g.jobs.get(&jid) {
                None => true,
                Some(rec) => {
                    rec.status.is_terminal()
                        && rec
                            .acted_at_instant
                            .map(|t| now.saturating_duration_since(t) >= ttl)
                            .unwrap_or(false)
                }
            };
            if remove {
                g.jobs.remove(&jid);
            } else {
                keep.push_back(jid);
            }
        }
        g.order = keep;
    }

    /// `jobs.len()` が `cap` を超えている間、最も古い終端ジョブから退避する (`Pending` は退避しない)。
    fn evict_terminal_to_cap(g: &mut AskQueueInner, cap: usize) {
        while g.jobs.len() > cap {
            let pos = g.order.iter().position(|id| {
                g.jobs
                    .get(id)
                    .map_or(true, |rec| rec.status.is_terminal())
            });
            match pos {
                Some(idx) => {
                    if let Some(evict_id) = g.order.remove(idx) {
                        g.jobs.remove(&evict_id);
                    } else {
                        break;
                    }
                }
                None => break,
            }
        }
    }

    /// 期限切れを処理し、前回回収以降に期限切れへ遷移した一覧を返す。
    pub fn expire_due(&self, now: Instant, now_unix: i64) -> Vec<ExpiredAsk> {
        let (any_expired, expired) = {
            let mut g = self.inner.lock().unwrap();
            let any = Self::expire_due_inner(&mut g, now, now_unix);
            (any, std::mem::take(&mut g.unnotified_expired))
        };
        if any_expired {
            self.cond.notify_all();
        }
        expired
    }

    /// 新しい非同期 `ask` を登録し、`job_id` と期限情報を返す。
    ///
    /// - クールダウン中なら `Err(残り秒数)` を返す。
    /// - 同じ `owner_id` に既存の `Pending` ジョブがあれば `Cancelled` に遷移させて置き換える。
    pub fn register(
        &self,
        owner_id: &str,
        caller: &str,
        question: String,
        timeout_ms: u64,
        now: Instant,
        now_unix: i64,
    ) -> Result<RegisteredAsk, u64> {
        let (result, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let mut notify = Self::expire_due_inner(&mut g, now, now_unix);

            if let Some(&until) = g.cooldowns.get(owner_id) {
                if now < until {
                    let rem = until.duration_since(now).as_secs().saturating_add(1);
                    drop(g);
                    if notify {
                        self.cond.notify_all();
                    }
                    return Err(rem);
                }
                g.cooldowns.remove(owner_id);
            }

            let replaced_job_id = if let Some(old_id) = g.pending_by_owner.remove(owner_id) {
                if let Some(old) = g.jobs.get_mut(&old_id) {
                    if old.status == AskStatus::Pending {
                        let waited_ms =
                            now.saturating_duration_since(old.created_at).as_millis() as u64;
                        old.status = AskStatus::Cancelled;
                        old.acted_at_instant = Some(now);
                        old.acted_at_unix = Some(now_unix);
                        old.waited_ms = Some(waited_ms);
                        notify = true;
                        Some(old_id)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            // 新規 1 件分の枠を空ける (終端ジョブのみ退避、Pending は退避しない)
            let cap = g.max_retained.saturating_sub(1);
            Self::evict_terminal_to_cap(&mut g, cap);

            let mut job_id = generate_job_id();
            while g.jobs.contains_key(&job_id) {
                job_id = generate_job_id();
            }
            let seq = g.next_seq;
            g.next_seq = g.next_seq.saturating_add(1);

            let deadline = now + Duration::from_millis(timeout_ms);
            let timeout_secs = (timeout_ms.saturating_add(999) / 1_000) as i64;
            let expires_at_unix = now_unix.saturating_add(timeout_secs);

            g.jobs.insert(
                job_id.clone(),
                AskJobRecord {
                    job_id: job_id.clone(),
                    owner_id: owner_id.to_string(),
                    caller: caller.to_string(),
                    question,
                    status: AskStatus::Pending,
                    text: None,
                    created_at: now,
                    created_at_unix: now_unix,
                    deadline,
                    expires_at_unix,
                    acted_at_instant: None,
                    acted_at_unix: None,
                    waited_ms: None,
                    waiting_count: 0,
                    last_polled_at_unix: None,
                    seq,
                },
            );
            g.order.push_back(job_id.clone());
            g.pending_by_owner
                .insert(owner_id.to_string(), job_id.clone());

            (
                RegisteredAsk {
                    job_id,
                    timeout_ms,
                    expires_at_unix,
                    replaced_job_id,
                },
                notify,
            )
        };
        if should_notify {
            self.cond.notify_all();
        }
        Ok(result)
    }

    /// `ask_result` 用 (即時): 所有者 (`owner_id`) が一致するジョブの現在状態を返す。
    pub fn get_result(
        &self,
        owner_id: &str,
        job_id: &str,
        now: Instant,
        now_unix: i64,
    ) -> Option<AskResult> {
        let (res, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let notify = Self::expire_due_inner(&mut g, now, now_unix);
            let rec = match g.jobs.get_mut(job_id) {
                Some(rec) if rec.owner_id == owner_id => rec,
                _ => {
                    drop(g);
                    if notify {
                        self.cond.notify_all();
                    }
                    return None;
                }
            };
            rec.last_polled_at_unix = Some(now_unix);
            let waited_ms = rec
                .waited_ms
                .unwrap_or_else(|| now.saturating_duration_since(rec.created_at).as_millis() as u64);
            (
                AskResult {
                    job_id: rec.job_id.clone(),
                    status: rec.status,
                    text: rec.text.clone(),
                    acted_at_unix: rec.acted_at_unix,
                    waited_ms,
                },
                notify,
            )
        };
        if should_notify {
            self.cond.notify_all();
        }
        Some(res)
    }

    /// `ask_result` 用 (ロングポーリング): `pending` の間は最大 `min(wait_ms, ジョブ残期限)` まで待機する。
    /// 終端状態 (`answered` / `declined` / `expired` / `cancelled`) へ遷移したら即座に返却する。
    pub fn wait_result(
        &self,
        owner_id: &str,
        job_id: &str,
        wait_ms: u64,
        now_unix_fn: impl Fn() -> i64,
    ) -> Option<AskResult> {
        struct WaitGuard<'a> {
            queue: &'a AskQueue,
            job_id: &'a str,
            active: bool,
        }
        impl Drop for WaitGuard<'_> {
            fn drop(&mut self) {
                if self.active {
                    let mut g = self.queue.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(rec) = g.jobs.get_mut(self.job_id) {
                        rec.waiting_count = rec.waiting_count.saturating_sub(1);
                    }
                }
            }
        }

        let start_now = Instant::now();
        let start_unix = now_unix_fn();
        // ガードを MutexGuard より先に宣言し、万一のパニック時は先にロックが解放される順序を保つ
        let mut guard = WaitGuard {
            queue: self,
            job_id,
            active: false,
        };
        let mut g = self.inner.lock().unwrap();
        let mut notify = Self::expire_due_inner(&mut g, start_now, start_unix);

        let job_deadline = match g.jobs.get_mut(job_id) {
            Some(rec) if rec.owner_id == owner_id => {
                rec.last_polled_at_unix = Some(start_unix);
                if rec.status.is_terminal() || wait_ms == 0 {
                    let waited_ms = rec.waited_ms.unwrap_or_else(|| {
                        start_now.saturating_duration_since(rec.created_at).as_millis() as u64
                    });
                    let res = AskResult {
                        job_id: rec.job_id.clone(),
                        status: rec.status,
                        text: rec.text.clone(),
                        acted_at_unix: rec.acted_at_unix,
                        waited_ms,
                    };
                    drop(g);
                    if notify {
                        self.cond.notify_all();
                    }
                    return Some(res);
                }
                rec.waiting_count = rec.waiting_count.saturating_add(1);
                guard.active = true;
                rec.deadline
            }
            _ => {
                drop(g);
                if notify {
                    self.cond.notify_all();
                }
                return None;
            }
        };

        if notify {
            self.cond.notify_all();
        }

        let wait_deadline = start_now + Duration::from_millis(wait_ms);
        let deadline = wait_deadline.min(job_deadline);

        loop {
            let cur_now = Instant::now();
            if cur_now >= deadline {
                let wake_unix = now_unix_fn();
                notify = Self::expire_due_inner(&mut g, cur_now, wake_unix);
                let res = g.jobs.get_mut(job_id).and_then(|rec| {
                    if rec.owner_id != owner_id {
                        return None;
                    }
                    rec.waiting_count = rec.waiting_count.saturating_sub(1);
                    guard.active = false;
                    let waited_ms = rec.waited_ms.unwrap_or_else(|| {
                        cur_now.saturating_duration_since(rec.created_at).as_millis() as u64
                    });
                    Some(AskResult {
                        job_id: rec.job_id.clone(),
                        status: rec.status,
                        text: rec.text.clone(),
                        acted_at_unix: rec.acted_at_unix,
                        waited_ms,
                    })
                });
                guard.active = false;
                drop(g);
                if notify {
                    self.cond.notify_all();
                }
                return res;
            }
            let remaining = deadline.saturating_duration_since(cur_now);
            let (mut g_next, _) = self.cond.wait_timeout(g, remaining).unwrap();
            let wake_now = Instant::now();
            let wake_unix = now_unix_fn();
            notify = Self::expire_due_inner(&mut g_next, wake_now, wake_unix);

            let done = match g_next.jobs.get_mut(job_id) {
                None => {
                    guard.active = false;
                    Some(None)
                }
                Some(rec) if rec.owner_id != owner_id => {
                    rec.waiting_count = rec.waiting_count.saturating_sub(1);
                    guard.active = false;
                    Some(None)
                }
                Some(rec) if rec.status.is_terminal() || wake_now >= deadline => {
                    rec.waiting_count = rec.waiting_count.saturating_sub(1);
                    guard.active = false;
                    let waited_ms = rec.waited_ms.unwrap_or_else(|| {
                        wake_now.saturating_duration_since(rec.created_at).as_millis() as u64
                    });
                    Some(Some(AskResult {
                        job_id: rec.job_id.clone(),
                        status: rec.status,
                        text: rec.text.clone(),
                        acted_at_unix: rec.acted_at_unix,
                        waited_ms,
                    }))
                }
                Some(_) => None,
            };

            if let Some(res) = done {
                drop(g_next);
                if notify {
                    self.cond.notify_all();
                }
                return res;
            }
            if notify {
                self.cond.notify_all();
            }
            g = g_next;
        }
    }

    /// GUI 用: 指定 `job_id` の `(waiting_count, last_polled_at_unix)` を返す。
    pub fn poll_status(&self, job_id: &str) -> Option<(usize, Option<i64>)> {
        let g = self.inner.lock().unwrap();
        let rec = g.jobs.get(job_id)?;
        Some((rec.waiting_count, rec.last_polled_at_unix))
    }

    /// GUI 用: `job_id` の現在状態を調べる (所有者制限なし)。
    pub fn inspect_job(&self, job_id: &str, now: Instant, now_unix: i64) -> AskJobState {
        let (state, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let notify = Self::expire_due_inner(&mut g, now, now_unix);
            let st = match g.jobs.get(job_id) {
                None => AskJobState::NotFound,
                Some(rec) if rec.status == AskStatus::Pending => {
                    AskJobState::Pending(PendingAskSummary {
                        job_id: rec.job_id.clone(),
                        caller: rec.caller.clone(),
                        question: rec.question.clone(),
                        created_at: rec.created_at,
                        created_at_unix: rec.created_at_unix,
                        deadline: rec.deadline,
                        expires_at_unix: rec.expires_at_unix,
                    })
                }
                Some(rec) => AskJobState::Terminal {
                    caller: rec.caller.clone(),
                    status: rec.status,
                },
            };
            (st, notify)
        };
        if should_notify {
            self.cond.notify_all();
        }
        state
    }

    /// 待機中の一覧を「一番長く待っている相手」順 (`created_at` 昇順、同値なら登録順) で返す。
    pub fn ordered_pending(&self, now: Instant, now_unix: i64) -> Vec<PendingAskSummary> {
        let (list, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let notify = Self::expire_due_inner(&mut g, now, now_unix);
            let mut list: Vec<(u64, PendingAskSummary)> = g
                .pending_by_owner
                .values()
                .filter_map(|jid| {
                    let rec = g.jobs.get(jid)?;
                    if rec.status != AskStatus::Pending {
                        return None;
                    }
                    Some((
                        rec.seq,
                        PendingAskSummary {
                            job_id: rec.job_id.clone(),
                            caller: rec.caller.clone(),
                            question: rec.question.clone(),
                            created_at: rec.created_at,
                            created_at_unix: rec.created_at_unix,
                            deadline: rec.deadline,
                            expires_at_unix: rec.expires_at_unix,
                        },
                    ))
                })
                .collect();
            list.sort_by(|a, b| {
                a.1.created_at
                    .cmp(&b.1.created_at)
                    .then_with(|| a.0.cmp(&b.0))
            });
            (list.into_iter().map(|(_, s)| s).collect(), notify)
        };
        if should_notify {
            self.cond.notify_all();
        }
        list
    }

    /// 指定 `job_id` の待機へ回答を確定する。すでに終端なら `None`。
    pub fn answer(
        &self,
        job_id: &str,
        text: &str,
        now: Instant,
        now_unix: i64,
    ) -> Option<AskActionOutcome> {
        let clamped = clamp_answer(text);
        let answer_chars = clamped.chars().count();
        let (outcome, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let notify = Self::expire_due_inner(&mut g, now, now_unix);

            let (owner_id, caller) = {
                let rec = match g.jobs.get(job_id) {
                    Some(rec) if rec.status == AskStatus::Pending => rec,
                    _ => {
                        drop(g);
                        if notify {
                            self.cond.notify_all();
                        }
                        return None;
                    }
                };
                (rec.owner_id.clone(), rec.caller.clone())
            };
            if g.pending_by_owner.get(&owner_id).map(String::as_str) == Some(job_id) {
                g.pending_by_owner.remove(&owner_id);
            }
            let rec = g.jobs.get_mut(job_id)?;
            let waited_ms = now.saturating_duration_since(rec.created_at).as_millis() as u64;
            rec.status = AskStatus::Answered;
            rec.text = Some(clamped);
            rec.acted_at_instant = Some(now);
            rec.acted_at_unix = Some(now_unix);
            rec.waited_ms = Some(waited_ms);

            let outcome = AskActionOutcome {
                job_id: rec.job_id.clone(),
                caller,
                status: AskStatus::Answered,
                waited_ms,
                acted_at_unix: now_unix,
                answer_chars,
            };
            let cap = g.max_retained;
            Self::evict_terminal_to_cap(&mut g, cap);
            (outcome, true)
        };
        if should_notify {
            self.cond.notify_all();
        }
        Some(outcome)
    }

    /// 指定 `job_id` の待機を断り、60 秒のクールダウンを開始する。すでに終端なら `None`。
    pub fn decline(
        &self,
        job_id: &str,
        now: Instant,
        now_unix: i64,
    ) -> Option<AskActionOutcome> {
        let (outcome, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let notify = Self::expire_due_inner(&mut g, now, now_unix);

            let (owner_id, caller) = {
                let rec = match g.jobs.get(job_id) {
                    Some(rec) if rec.status == AskStatus::Pending => rec,
                    _ => {
                        drop(g);
                        if notify {
                            self.cond.notify_all();
                        }
                        return None;
                    }
                };
                (rec.owner_id.clone(), rec.caller.clone())
            };
            if g.pending_by_owner.get(&owner_id).map(String::as_str) == Some(job_id) {
                g.pending_by_owner.remove(&owner_id);
            }
            g.cooldowns
                .insert(owner_id, now + Duration::from_secs(DECLINE_COOLDOWN_SECS));

            let rec = g.jobs.get_mut(job_id)?;
            let waited_ms = now.saturating_duration_since(rec.created_at).as_millis() as u64;
            rec.status = AskStatus::Declined;
            rec.acted_at_instant = Some(now);
            rec.acted_at_unix = Some(now_unix);
            rec.waited_ms = Some(waited_ms);

            let outcome = AskActionOutcome {
                job_id: rec.job_id.clone(),
                caller,
                status: AskStatus::Declined,
                waited_ms,
                acted_at_unix: now_unix,
                answer_chars: 0,
            };
            let cap = g.max_retained;
            Self::evict_terminal_to_cap(&mut g, cap);
            (outcome, true)
        };
        if should_notify {
            self.cond.notify_all();
        }
        Some(outcome)
    }

    /// 共有停止またはアプリ終了時に全待機を `Cancelled` へ遷移する（クールダウンは付けない）。
    pub fn cancel_all_on_stop(&self, now: Instant, now_unix: i64) -> Vec<AskActionOutcome> {
        let (outcomes, should_notify) = {
            let mut g = self.inner.lock().unwrap();
            let mut notify = Self::expire_due_inner(&mut g, now, now_unix);

            let drained: Vec<(String, String)> = g.pending_by_owner.drain().collect();
            let mut outcomes = Vec::with_capacity(drained.len());
            for (_owner_id, jid) in drained {
                if let Some(rec) = g.jobs.get_mut(&jid) {
                    if rec.status == AskStatus::Pending {
                        let waited_ms =
                            now.saturating_duration_since(rec.created_at).as_millis() as u64;
                        rec.status = AskStatus::Cancelled;
                        rec.acted_at_instant = Some(now);
                        rec.acted_at_unix = Some(now_unix);
                        rec.waited_ms = Some(waited_ms);
                        notify = true;
                        outcomes.push(AskActionOutcome {
                            job_id: jid,
                            caller: rec.caller.clone(),
                            status: AskStatus::Cancelled,
                            waited_ms,
                            acted_at_unix: now_unix,
                            answer_chars: 0,
                        });
                    }
                }
            }
            let cap = g.max_retained;
            Self::evict_terminal_to_cap(&mut g, cap);
            (outcomes, notify)
        };
        if should_notify {
            self.cond.notify_all();
        }
        outcomes
    }
}

/// `timeout_ms` 引数を `[MIN_TIMEOUT_MS, MAX_TIMEOUT_MS]` に丸める。省略・負値は既定 1,800,000 ms (30 分)。
pub fn clamp_timeout_ms(v: Option<i64>) -> u64 {
    match v {
        None => DEFAULT_TIMEOUT_MS,
        Some(n) if n < 0 => DEFAULT_TIMEOUT_MS,
        Some(n) => (n as u64).clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS),
    }
}

/// `wait_ms` 引数を `[0, MAX_WAIT_MS]` に丸める。省略時は既定 `DEFAULT_WAIT_MS` (120 秒)、負値は `0`。
pub fn clamp_wait_ms(v: Option<i64>) -> u64 {
    match v {
        None => DEFAULT_WAIT_MS,
        Some(n) if n <= 0 => 0,
        Some(n) => (n as u64).min(MAX_WAIT_MS),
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

    const BASE_UNIX: i64 = 1797597000; // 2026-12-18T12:30:00Z = 2026-12-18T21:30:00+09:00

    #[test]
    fn timeout_clamps_to_default_min_and_max() {
        assert_eq!(clamp_timeout_ms(None), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(-10)), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(0)), MIN_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(500)), MIN_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(1_000)), 1_000);
        assert_eq!(clamp_timeout_ms(Some(30_000)), 30_000);
        assert_eq!(clamp_timeout_ms(Some(14_400_000)), MAX_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(99_999_999)), MAX_TIMEOUT_MS);
    }

    #[test]
    fn iso8601_formatting_supports_positive_negative_and_zero_offsets() {
        // 1970-01-01T00:00:00Z
        assert_eq!(format_iso8601_with_offset(0, 0), "1970-01-01T00:00:00+00:00");
        assert_eq!(format_iso8601_with_offset(0, 540), "1970-01-01T09:00:00+09:00");
        assert_eq!(format_iso8601_with_offset(0, -300), "1969-12-31T19:00:00-05:00");
        assert_eq!(format_iso8601_with_offset(0, 330), "1970-01-01T05:30:00+05:30");
        // 2026-12-18T21:30:00+09:00
        assert_eq!(
            format_iso8601_with_offset(BASE_UNIX, 540),
            "2026-12-18T21:30:00+09:00"
        );
        // Leap day: 2024-02-29T23:59:59Z = 1709251199
        assert_eq!(
            format_iso8601_with_offset(1_709_251_199, 0),
            "2024-02-29T23:59:59+00:00"
        );
        assert_eq!(
            format_iso8601_with_offset(1_709_251_199, 540),
            "2024-03-01T08:59:59+09:00"
        );
    }

    #[test]
    fn job_id_is_16_lowercase_hex_chars_and_unique() {
        let a = generate_job_id();
        let b = generate_job_id();
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, b);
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
    fn lifecycle_pending_to_answered_records_acted_at_and_waited_ms() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let reg = q
            .register("owner-a", "alpha", "proceed?".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        assert_eq!(reg.timeout_ms, 60_000);
        assert_eq!(reg.expires_at_unix, BASE_UNIX + 60);
        assert!(reg.replaced_job_id.is_none());

        // Pending 状態では text / acted_at は None、waited_ms は経過時間
        let pending = q
            .get_result("owner-a", &reg.job_id, t0 + Duration::from_millis(1_500), BASE_UNIX + 1)
            .unwrap();
        assert_eq!(pending.status, AskStatus::Pending);
        assert_eq!(pending.text, None);
        assert_eq!(pending.acted_at_unix, None);
        assert_eq!(pending.waited_ms, 1_500);

        // 回答すると Answered になり、acted_at と waited_ms が確定する
        let outcome = q
            .answer(&reg.job_id, "yes, go ahead", t0 + Duration::from_millis(4_200), BASE_UNIX + 4)
            .unwrap();
        assert_eq!(outcome.caller, "alpha");
        assert_eq!(outcome.status, AskStatus::Answered);
        assert_eq!(outcome.waited_ms, 4_200);
        assert_eq!(outcome.acted_at_unix, BASE_UNIX + 4);
        assert_eq!(outcome.answer_chars, 13);

        // 回答後に ask_result を何度呼んでも同じ確定値が返る
        let res = q
            .get_result("owner-a", &reg.job_id, t0 + Duration::from_secs(10), BASE_UNIX + 10)
            .unwrap();
        assert_eq!(res.status, AskStatus::Answered);
        assert_eq!(res.text.as_deref(), Some("yes, go ahead"));
        assert_eq!(res.acted_at_unix, Some(BASE_UNIX + 4));
        assert_eq!(res.waited_ms, 4_200);
        assert_eq!(
            format_iso8601_with_offset(res.acted_at_unix.unwrap(), 540),
            "2026-12-18T21:30:04+09:00"
        );
        // 二重回答は None
        assert!(q
            .answer(&reg.job_id, "duplicate", t0 + Duration::from_secs(11), BASE_UNIX + 11)
            .is_none());
    }

    #[test]
    fn queue_orders_oldest_first_and_replaces_same_caller_as_cancelled() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let r1 = q
            .register("owner-a", "alpha", "first".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        let r2 = q
            .register(
                "owner-b",
                "beta",
                "second".into(),
                60_000,
                t0 + Duration::from_secs(2),
                BASE_UNIX + 2,
            )
            .unwrap();

        let list = q.ordered_pending(t0 + Duration::from_secs(3), BASE_UNIX + 3);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].job_id, r1.job_id);
        assert_eq!(list[0].caller, "alpha");
        assert_eq!(list[1].job_id, r2.job_id);
        assert_eq!(list[1].caller, "beta");

        // 同じ相手 (alpha) の再 ask は前の待機を Cancelled にして置き換える
        let r3 = q
            .register(
                "owner-a",
                "alpha",
                "updated".into(),
                60_000,
                t0 + Duration::from_secs(5),
                BASE_UNIX + 5,
            )
            .unwrap();
        assert_eq!(r3.replaced_job_id.as_deref(), Some(r1.job_id.as_str()));

        // 旧ジョブは ask_result で cancelled + acted_at 付きで取得できる
        let old_res = q
            .get_result("owner-a", &r1.job_id, t0 + Duration::from_secs(6), BASE_UNIX + 6)
            .unwrap();
        assert_eq!(old_res.status, AskStatus::Cancelled);
        assert_eq!(old_res.text, None);
        assert_eq!(old_res.acted_at_unix, Some(BASE_UNIX + 5));
        assert_eq!(old_res.waited_ms, 5_000);

        // 今は beta が最古 (t0+2s) で先頭になる
        let list2 = q.ordered_pending(t0 + Duration::from_secs(6), BASE_UNIX + 6);
        assert_eq!(list2.len(), 2);
        assert_eq!(list2[0].caller, "beta");
        assert_eq!(list2[1].job_id, r3.job_id);
        assert_eq!(list2[1].question, "updated");

        // 新ジョブへ回答すると該当相手へ届く
        assert!(q
            .answer(&r3.job_id, "ok!", t0 + Duration::from_secs(7), BASE_UNIX + 7)
            .is_some());
        let new_res = q
            .get_result("owner-a", &r3.job_id, t0 + Duration::from_secs(7), BASE_UNIX + 7)
            .unwrap();
        assert_eq!(new_res.status, AskStatus::Answered);
        assert_eq!(new_res.text.as_deref(), Some("ok!"));
        assert_eq!(q.ordered_pending(t0 + Duration::from_secs(7), BASE_UNIX + 7).len(), 1);
    }

    #[test]
    fn decline_enforces_60s_cooldown_per_caller() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let r1 = q
            .register("owner-a", "alpha", "q1".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        let _r2 = q
            .register("owner-b", "beta", "q2".into(), 60_000, t0, BASE_UNIX)
            .unwrap();

        let dec = q
            .decline(&r1.job_id, t0 + Duration::from_secs(1), BASE_UNIX + 1)
            .unwrap();
        assert_eq!(dec.caller, "alpha");
        assert_eq!(dec.status, AskStatus::Declined);

        let res = q
            .get_result("owner-a", &r1.job_id, t0 + Duration::from_secs(2), BASE_UNIX + 2)
            .unwrap();
        assert_eq!(res.status, AskStatus::Declined);
        assert_eq!(res.text, None);
        assert_eq!(res.acted_at_unix, Some(BASE_UNIX + 1));

        // 同じ相手は 60 秒間拒否される
        let err = q
            .register(
                "owner-a",
                "alpha",
                "retry".into(),
                60_000,
                t0 + Duration::from_secs(10),
                BASE_UNIX + 10,
            )
            .unwrap_err();
        assert!(err > 0 && err <= DECLINE_COOLDOWN_SECS);

        // 別の相手は影響されない
        assert!(q
            .register(
                "owner-c",
                "gamma",
                "hello".into(),
                60_000,
                t0 + Duration::from_secs(10),
                BASE_UNIX + 10,
            )
            .is_ok());

        // 60 秒経過後は再登録できる
        assert!(q
            .register(
                "owner-a",
                "alpha",
                "after".into(),
                60_000,
                t0 + Duration::from_secs(62),
                BASE_UNIX + 62,
            )
            .is_ok());
    }

    #[test]
    fn cancel_all_on_stop_marks_cancelled_with_acted_at_and_no_cooldown() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let r1 = q
            .register("owner-a", "alpha", "q1".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        let outcomes = q.cancel_all_on_stop(t0 + Duration::from_secs(3), BASE_UNIX + 3);
        assert_eq!(outcomes.len(), 1);
        assert_eq!(outcomes[0].job_id, r1.job_id);
        assert_eq!(outcomes[0].status, AskStatus::Cancelled);

        let res = q
            .get_result("owner-a", &r1.job_id, t0 + Duration::from_secs(4), BASE_UNIX + 4)
            .unwrap();
        assert_eq!(res.status, AskStatus::Cancelled);
        assert_eq!(res.text, None);
        assert_eq!(res.acted_at_unix, Some(BASE_UNIX + 3));
        assert_eq!(res.waited_ms, 3_000);

        // 共有停止での中断はクールダウンを付けない
        assert!(q
            .register(
                "owner-a",
                "alpha",
                "again".into(),
                60_000,
                t0 + Duration::from_secs(4),
                BASE_UNIX + 4,
            )
            .is_ok());
    }

    #[test]
    fn expiration_transitions_lazily_and_notifies_expire_due_once() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let r1 = q
            .register("owner-a", "alpha", "time?".into(), 5_000, t0, BASE_UNIX)
            .unwrap();

        // 期限前は Pending
        assert!(q
            .expire_due(t0 + Duration::from_secs(4), BASE_UNIX + 4)
            .is_empty());
        assert_eq!(
            q.inspect_job(&r1.job_id, t0 + Duration::from_secs(4), BASE_UNIX + 4),
            AskJobState::Pending(PendingAskSummary {
                job_id: r1.job_id.clone(),
                caller: "alpha".into(),
                question: "time?".into(),
                created_at: t0,
                created_at_unix: BASE_UNIX,
                deadline: t0 + Duration::from_secs(5),
                expires_at_unix: BASE_UNIX + 5,
            })
        );

        // get_result が先に遅延期限切れを起こしても、直後の expire_due が通知を取りこぼさない
        let res = q
            .get_result("owner-a", &r1.job_id, t0 + Duration::from_secs(6), BASE_UNIX + 6)
            .unwrap();
        assert_eq!(res.status, AskStatus::Expired);
        assert_eq!(res.text, None);
        assert_eq!(res.acted_at_unix, Some(BASE_UNIX + 6));
        assert_eq!(res.waited_ms, 6_000);

        let expired = q.expire_due(t0 + Duration::from_secs(6), BASE_UNIX + 6);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].job_id, r1.job_id);
        assert_eq!(expired[0].caller, "alpha");

        // 2 回目の expire_due では重複通知しない
        assert!(q
            .expire_due(t0 + Duration::from_secs(7), BASE_UNIX + 7)
            .is_empty());

        // 期限切れ後は回答も拒否も受け付けない
        assert!(q
            .answer(&r1.job_id, "late", t0 + Duration::from_secs(7), BASE_UNIX + 7)
            .is_none());
        assert!(q
            .decline(&r1.job_id, t0 + Duration::from_secs(7), BASE_UNIX + 7)
            .is_none());
        assert_eq!(
            q.inspect_job(&r1.job_id, t0 + Duration::from_secs(7), BASE_UNIX + 7),
            AskJobState::Terminal {
                caller: "alpha".into(),
                status: AskStatus::Expired,
            }
        );
    }

    #[test]
    fn owner_isolation_hides_other_callers_jobs() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let reg = q
            .register("key:owner-1", "alpha", "secret".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        assert!(q.get_result("key:owner-1", &reg.job_id, t0, BASE_UNIX).is_some());
        assert!(q.get_result("key:owner-2", &reg.job_id, t0, BASE_UNIX).is_none());
        assert!(q.get_result("bearer:owner-1", &reg.job_id, t0, BASE_UNIX).is_none());
        assert!(q.get_result("key:owner-1", "nonexistent", t0, BASE_UNIX).is_none());
    }

    #[test]
    fn distinct_owners_with_same_caller_label_do_not_replace_or_share_cooldown() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let r1 = q
            .register("key:owner-1", "agent", "from key 1".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        let r2 = q
            .register(
                "bearer:owner-2",
                "agent",
                "from bearer 2".into(),
                60_000,
                t0 + Duration::from_secs(1),
                BASE_UNIX + 1,
            )
            .unwrap();
        // 表示名が同じでも owner_id が異なれば置き換えない
        assert!(r2.replaced_job_id.is_none());
        let pending = q.ordered_pending(t0 + Duration::from_secs(2), BASE_UNIX + 2);
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].job_id, r1.job_id);
        assert_eq!(pending[1].job_id, r2.job_id);

        // owner-1 を断っても、同じ表示名を持つ owner-2 や owner-3 はクールダウンを受けない
        q.decline(&r1.job_id, t0 + Duration::from_secs(3), BASE_UNIX + 3)
            .unwrap();
        assert!(q
            .register(
                "key:owner-1",
                "agent",
                "retry 1".into(),
                60_000,
                t0 + Duration::from_secs(5),
                BASE_UNIX + 5,
            )
            .is_err());
        // owner-2 の待機はそのまま生きている
        assert_eq!(
            q.get_result("bearer:owner-2", &r2.job_id, t0 + Duration::from_secs(5), BASE_UNIX + 5)
                .unwrap()
                .status,
            AskStatus::Pending
        );
        // owner-3 も同じ表示名で即座に登録できる
        let r3 = q
            .register(
                "key:owner-3",
                "agent",
                "from key 3".into(),
                60_000,
                t0 + Duration::from_secs(5),
                BASE_UNIX + 5,
            )
            .unwrap();
        assert!(r3.replaced_job_id.is_none());
    }

    #[test]
    fn retention_ttl_and_capacity_eviction_preserve_pending_jobs() {
        // TTL 退避テスト
        let q_ttl = AskQueue::with_retention(8, 30);
        let t0 = Instant::now();
        let r1 = q_ttl
            .register("owner-a", "alpha", "q1".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        q_ttl
            .answer(&r1.job_id, "done", t0 + Duration::from_secs(2), BASE_UNIX + 2)
            .unwrap();
        // 完了から 29 秒後はまだ残っている
        assert!(q_ttl
            .get_result("owner-a", &r1.job_id, t0 + Duration::from_secs(31), BASE_UNIX + 31)
            .is_some());
        // 完了から 30 秒後は TTL で消える
        assert!(q_ttl
            .get_result("owner-a", &r1.job_id, t0 + Duration::from_secs(32), BASE_UNIX + 32)
            .is_none());

        // 容量退避テスト (max_retained = 3): Pending は退避せず、最古の終端ジョブだけ退避する
        let q_cap = AskQueue::with_retention(3, 1_800);
        let p1 = q_cap
            .register("owner-a", "c1", "pending-1".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        let t1 = q_cap
            .register("owner-b", "c2", "term-1".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        q_cap.answer(&t1.job_id, "a1", t0, BASE_UNIX).unwrap();
        let t2 = q_cap
            .register("owner-c", "c3", "term-2".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        q_cap.answer(&t2.job_id, "a2", t0, BASE_UNIX).unwrap();

        // 4 件目を登録すると、最古の終端ジョブ t1 が退避され、Pending の p1 は残る
        let p2 = q_cap
            .register("owner-d", "c4", "pending-2".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        assert!(q_cap.get_result("owner-a", &p1.job_id, t0, BASE_UNIX).is_some());
        assert!(q_cap.get_result("owner-b", &t1.job_id, t0, BASE_UNIX).is_none());
        assert!(q_cap.get_result("owner-c", &t2.job_id, t0, BASE_UNIX).is_some());
        assert!(q_cap.get_result("owner-d", &p2.job_id, t0, BASE_UNIX).is_some());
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
    #[test]
    fn ask_time_display_formats_same_day_without_date_and_rollover_with_date() {
        // 2026-12-18T22:13:00+09:00 = BASE_UNIX + 43*60
        let recv_same = BASE_UNIX + 43 * 60;
        let exp_same = recv_same + 30 * 60; // 22:43
        let now_same = recv_same + 60;
        assert_eq!(
            format_ask_combo_item(0, 1, "agent", recv_same, exp_same, now_same, 540),
            "agent 22:13 受信 / 22:43 期限"
        );
        assert_eq!(
            format_ask_combo_item(1, 2, "agent", recv_same, exp_same, now_same, 540),
            "#2 agent 22:13 受信 / 22:43 期限"
        );

        // Midnight rollover: 12/18 23:30 -> 12/19 00:00 (JST)
        let recv_late = BASE_UNIX + 2 * 3600;
        let exp_midnight = recv_late + 30 * 60;
        assert_eq!(
            format_ask_combo_item(0, 1, "agent", recv_late, exp_midnight, recv_late, 540),
            "agent 12/18 23:30 受信 / 12/19 00:00 期限"
        );

        // Max 4-hour rollover: 12/18 23:30 -> 12/19 03:30 (JST)
        let exp_4h = recv_late + 4 * 3600;
        assert_eq!(
            format_ask_combo_item(0, 1, "agent", recv_late, exp_4h, recv_late, 540),
            "agent 12/18 23:30 受信 / 12/19 03:30 期限"
        );

        // Non-today received date (both yesterday relative to now)
        let now_next_day = exp_4h + 60; // 12/19 03:31
        let recv_yest = recv_late - 3 * 3600; // 12/18 20:30
        let exp_yest = recv_yest + 3600; // 12/18 21:30
        assert_eq!(
            format_ask_combo_item(0, 1, "agent", recv_yest, exp_yest, now_next_day, 540),
            "agent 12/18 20:30 受信 / 12/18 21:30 期限"
        );

        // Year rollover: 2026-12-31 23:30 -> 2027-01-01 01:30 (JST)
        let recv_nye = recv_late + 13 * 86_400;
        let exp_nyd = recv_nye + 2 * 3600;
        assert_eq!(
            format_ask_combo_item(0, 1, "agent", recv_nye, exp_nyd, recv_nye, 540),
            "agent 12/31 23:30 受信 / 01/01 01:30 期限"
        );
    }

    #[test]
    fn pending_summary_carries_created_at_unix() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let reg = q
            .register("owner-a", "agent", "hi".into(), 1_800_000, t0, BASE_UNIX)
            .unwrap();
        let list = q.ordered_pending(t0, BASE_UNIX);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].job_id, reg.job_id);
        assert_eq!(list[0].created_at_unix, BASE_UNIX);
        assert_eq!(list[0].expires_at_unix, BASE_UNIX + 1_800);
    }

    #[test]
    fn wait_ms_clamps_to_default_zero_and_max() {
        assert_eq!(clamp_wait_ms(None), DEFAULT_WAIT_MS);
        assert_eq!(DEFAULT_WAIT_MS, 120_000);
        assert_eq!(clamp_wait_ms(Some(-1)), 0);
        assert_eq!(clamp_wait_ms(Some(-100_000)), 0);
        assert_eq!(clamp_wait_ms(Some(0)), 0);
        assert_eq!(clamp_wait_ms(Some(500)), 500);
        assert_eq!(clamp_wait_ms(Some(120_000)), MAX_WAIT_MS);
        assert_eq!(clamp_wait_ms(Some(999_999)), MAX_WAIT_MS);
    }

    #[test]
    fn poll_status_formats_all_three_states() {
        assert_eq!(format_ask_poll_status(0, None, 540), "まだ確認なし");
        assert_eq!(
            format_ask_poll_status(0, Some(BASE_UNIX), 540),
            "最終確認 21:30:00"
        );
        assert_eq!(
            format_ask_poll_status(1, Some(BASE_UNIX), 540),
            "相手は待機中"
        );
        assert_eq!(format_ask_poll_status(2, None, 540), "相手は待機中");
    }

    #[test]
    fn wait_result_zero_returns_immediately_and_updates_last_polled_only_for_owner() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let reg = q
            .register("owner-a", "alpha", "q".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        assert_eq!(q.poll_status(&reg.job_id), Some((0, None)));

        // 別オーナーからの確認では last_polled_at_unix は更新されない
        assert!(q
            .wait_result("owner-b", &reg.job_id, 0, || BASE_UNIX + 5)
            .is_none());
        assert_eq!(q.poll_status(&reg.job_id), Some((0, None)));

        // 所有者による wait_ms: 0 は即返りし、waiting_count は増えず last_polled_at_unix が更新される
        let start = Instant::now();
        let res = q
            .wait_result("owner-a", &reg.job_id, 0, || BASE_UNIX + 10)
            .unwrap();
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(res.status, AskStatus::Pending);
        assert_eq!(q.poll_status(&reg.job_id), Some((0, Some(BASE_UNIX + 10))));
    }

    #[test]
    fn wait_result_times_out_with_pending_and_clears_waiting_count() {
        let q = AskQueue::new();
        let t0 = Instant::now();
        let reg = q
            .register("owner-a", "alpha", "q".into(), 60_000, t0, BASE_UNIX)
            .unwrap();
        let start = Instant::now();
        let res = q
            .wait_result("owner-a", &reg.job_id, 80, || BASE_UNIX + 20)
            .unwrap();
        assert_eq!(res.status, AskStatus::Pending);
        assert!(start.elapsed() >= Duration::from_millis(60));
        assert_eq!(q.poll_status(&reg.job_id), Some((0, Some(BASE_UNIX + 20))));
    }

    #[test]
    fn wait_result_wakes_all_concurrent_waiters_on_answer() {
        use std::sync::Arc;
        use std::thread;

        let q = Arc::new(AskQueue::new());
        let t0 = Instant::now();
        let reg = q
            .register("owner-a", "alpha", "q".into(), 60_000, t0, BASE_UNIX)
            .unwrap();

        let q1 = Arc::clone(&q);
        let id1 = reg.job_id.clone();
        let h1 = thread::spawn(move || {
            q1.wait_result("owner-a", &id1, 5_000, || BASE_UNIX + 1)
                .unwrap()
        });

        let q2 = Arc::clone(&q);
        let id2 = reg.job_id.clone();
        let h2 = thread::spawn(move || {
            q2.wait_result("owner-a", &id2, 5_000, || BASE_UNIX + 2)
                .unwrap()
        });

        // 2 スレッドとも待機に入るのを少し待つ
        let wait_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < wait_deadline {
            if let Some((cnt, _)) = q.poll_status(&reg.job_id) {
                if cnt == 2 {
                    break;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(q.poll_status(&reg.job_id).map(|p| p.0), Some(2));

        let answer_time = Instant::now();
        q.answer(&reg.job_id, "done!", answer_time, BASE_UNIX + 3)
            .unwrap();

        let r1 = h1.join().unwrap();
        let r2 = h2.join().unwrap();
        assert!(answer_time.elapsed() < Duration::from_millis(500));
        assert_eq!(r1.status, AskStatus::Answered);
        assert_eq!(r1.text.as_deref(), Some("done!"));
        assert_eq!(r2.status, AskStatus::Answered);
        assert_eq!(r2.text.as_deref(), Some("done!"));
        assert_eq!(q.poll_status(&reg.job_id).map(|p| p.0), Some(0));
    }

    #[test]
    fn wait_result_wakes_immediately_on_decline_stop_replace_and_expiry() {
        use std::sync::Arc;
        use std::thread;

        let wait_until_waiting = |q: &AskQueue, job_id: &str| {
            let dl = Instant::now() + Duration::from_millis(500);
            while Instant::now() < dl {
                if q.poll_status(job_id).map(|p| p.0) == Some(1) {
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("waiter did not enter waiting state");
        };

        // 1. decline
        {
            let q = Arc::new(AskQueue::new());
            let reg = q
                .register("owner-a", "a", "q".into(), 60_000, Instant::now(), BASE_UNIX)
                .unwrap();
            let qc = Arc::clone(&q);
            let id = reg.job_id.clone();
            let h = thread::spawn(move || qc.wait_result("owner-a", &id, 5_000, || BASE_UNIX).unwrap());
            wait_until_waiting(&q, &reg.job_id);
            let t = Instant::now();
            q.decline(&reg.job_id, t, BASE_UNIX + 1).unwrap();
            let res = h.join().unwrap();
            assert!(t.elapsed() < Duration::from_millis(500));
            assert_eq!(res.status, AskStatus::Declined);
        }

        // 2. cancel_all_on_stop
        {
            let q = Arc::new(AskQueue::new());
            let reg = q
                .register("owner-a", "a", "q".into(), 60_000, Instant::now(), BASE_UNIX)
                .unwrap();
            let qc = Arc::clone(&q);
            let id = reg.job_id.clone();
            let h = thread::spawn(move || qc.wait_result("owner-a", &id, 5_000, || BASE_UNIX).unwrap());
            wait_until_waiting(&q, &reg.job_id);
            let t = Instant::now();
            q.cancel_all_on_stop(t, BASE_UNIX + 1);
            let res = h.join().unwrap();
            assert!(t.elapsed() < Duration::from_millis(500));
            assert_eq!(res.status, AskStatus::Cancelled);
        }

        // 3. same-owner replace
        {
            let q = Arc::new(AskQueue::new());
            let reg = q
                .register("owner-a", "a", "q1".into(), 60_000, Instant::now(), BASE_UNIX)
                .unwrap();
            let qc = Arc::clone(&q);
            let id = reg.job_id.clone();
            let h = thread::spawn(move || qc.wait_result("owner-a", &id, 5_000, || BASE_UNIX).unwrap());
            wait_until_waiting(&q, &reg.job_id);
            let t = Instant::now();
            let reg2 = q
                .register("owner-a", "a", "q2".into(), 60_000, t, BASE_UNIX + 1)
                .unwrap();
            assert_eq!(reg2.replaced_job_id.as_deref(), Some(reg.job_id.as_str()));
            let res = h.join().unwrap();
            assert!(t.elapsed() < Duration::from_millis(500));
            assert_eq!(res.status, AskStatus::Cancelled);
        }

        // 4. deadline expiry during wait
        {
            let q = AskQueue::new();
            let t0 = Instant::now();
            let reg = q
                .register("owner-a", "a", "short".into(), 80, t0, BASE_UNIX)
                .unwrap();
            let res = q
                .wait_result("owner-a", &reg.job_id, 5_000, || BASE_UNIX + 1)
                .unwrap();
            assert!(t0.elapsed() < Duration::from_millis(500));
            assert_eq!(res.status, AskStatus::Expired);
            assert_eq!(q.poll_status(&reg.job_id).map(|p| p.0), Some(0));
        }
    }
}
