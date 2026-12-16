use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use reqwest::Url;

const WAKE_THROTTLE_MS: u64 = 50;
const NO_REPORT_MS: u64 = u64::MAX;
const MAX_COMPLETED_STEPS: usize = 256;

/// Throttles per-item `TaskProgress` status/details wakeups inside tight file loops
/// while always emitting on the first item, last item, completion, and small batches.
pub(crate) struct BatchProgressThrottle {
    last_emit: Instant,
    always_emit_small: bool,
}

impl BatchProgressThrottle {
    pub(crate) fn new(total: u64, emit_all_threshold: u64) -> Self {
        Self {
            last_emit: Instant::now(),
            always_emit_small: total <= emit_all_threshold,
        }
    }

    pub(crate) fn should_emit_start(&mut self, index: u64, total: u64) -> bool {
        if self.always_emit_small
            || index == 0
            || index + 1 >= total
            || self.last_emit.elapsed() >= Duration::from_millis(WAKE_THROTTLE_MS)
        {
            self.last_emit = Instant::now();
            true
        } else {
            false
        }
    }

    pub(crate) fn should_emit_done(&mut self, done: u64, total: u64, emitted_start: bool) -> bool {
        if self.always_emit_small
            || emitted_start
            || done <= 1
            || done >= total
            || self.last_emit.elapsed() >= Duration::from_millis(WAKE_THROTTLE_MS)
        {
            self.last_emit = Instant::now();
            true
        } else {
            false
        }
    }
}

/// Truncates a URL for human-friendly display by collapsing middle path segments
/// while stripping credentials and fragments.
pub fn truncate_url_human_friendly(url: &Url, max_len: usize, hard_limit: bool) -> String {
    let mut cleaned = url.clone();
    let _ = cleaned.set_username("");
    let _ = cleaned.set_password(None);
    cleaned.set_fragment(None);

    let str_url = cleaned.to_string();
    if str_url.chars().count() <= max_len {
        return str_url;
    }

    let mut path_parts: Vec<&str> = cleaned.path().split('/').collect();
    let last_segment = path_parts.pop().unwrap_or("");
    if path_parts.first().is_some_and(|s| s.is_empty()) {
        path_parts.remove(0);
    }
    if !path_parts.is_empty() {
        path_parts.pop();
    }

    let host_port = match (cleaned.host_str(), cleaned.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        (None, _) => String::new(),
    };
    let query_suffix = match cleaned.query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    };

    let build_compact = |parts: &[&str]| -> String {
        let middle = if parts.is_empty() {
            format!(".../{last_segment}")
        } else {
            format!("{}/.../{last_segment}", parts.join("/"))
        };
        format!(
            "{}://{}/{}{}",
            cleaned.scheme(),
            host_port,
            middle,
            query_suffix
        )
    };

    let mut url_compact = build_compact(&path_parts);
    while url_compact.chars().count() > max_len && !path_parts.is_empty() {
        path_parts.pop();
        url_compact = build_compact(&path_parts);
    }

    if url_compact.chars().count() >= max_len && hard_limit {
        let keep = max_len.saturating_sub(3);
        let mut truncated: String = str_url.chars().take(keep).collect();
        truncated.push_str("...");
        return truncated;
    }

    url_compact
}

fn platform_uses_si_units() -> bool {
    static USES_SI: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        #[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd"))]
        {
            ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION"]
                .into_iter()
                .any(|key| {
                    std::env::var(key)
                        .is_ok_and(|value| value.to_ascii_lowercase().contains("gnome"))
                })
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd")))]
        {
            cfg!(target_os = "macos")
        }
    });
    *USES_SI
}

/// Formats a byte count using either SI (base 1000) or IEC (base 1024) units.
pub fn human_readable_file_size_with_si(bytes: f64, decimal_points: u32, use_si: bool) -> String {
    const UNITS_SI: [&str; 4] = ["KB", "MB", "GB", "TB"];
    const UNITS_IEC: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];

    let units = if use_si { &UNITS_SI } else { &UNITS_IEC };
    let scale = if use_si { 1000.0 } else { 1024.0 };
    let factor = 10f64.powi(decimal_points.min(15) as i32);

    let mut val = bytes / scale;
    let mut unit_idx = 0usize;
    while (val.abs() * factor).round() / factor >= scale && unit_idx < units.len() - 1 {
        val /= scale;
        unit_idx += 1;
    }
    if val == 0.0 {
        val = 0.0;
    }

    format!(
        "{val:.prec$} {}",
        units[unit_idx],
        prec = decimal_points as usize
    )
}

/// Formats a byte count using the current platform's unit convention (SI on macOS/GNOME, IEC elsewhere).
pub fn human_readable_file_size(bytes: f64, decimal_points: u32) -> String {
    human_readable_file_size_with_si(bytes, decimal_points, platform_uses_si_units())
}

fn push_padded_field(out: &mut String, width: usize, text: &str) {
    let char_len = text.chars().count();
    for _ in char_len..width {
        out.push(' ');
    }
    out.push_str(text);
}

/// Formats a duration in seconds matching upstream `Time::humanReadableDuration` (`MMCTime.cpp`).
pub fn human_readable_duration(seconds: f64, precision: usize) -> String {
    if !seconds.is_finite() || seconds.abs() >= (u64::MAX as f64) {
        return "0ms".to_owned();
    }

    let mut duration = seconds;
    let neg = if duration < 0.0 {
        duration = -duration;
        true
    } else {
        false
    };

    let dc = (duration / 86_400.0).floor() as u64;
    duration -= (dc as f64) * 86_400.0;
    let hc = (duration / 3_600.0).floor() as u64;
    duration -= (hc as f64) * 3_600.0;
    let mc = (duration / 60.0).floor() as u64;
    duration -= (mc as f64) * 60.0;
    let sc = duration.floor() as u64;
    duration -= sc as f64;
    let msc = (duration.max(0.0) * 1_000.0).floor() as u64;

    let mut out = String::new();
    let mut field_width = 0usize;

    if neg {
        out.push('-');
    }
    if dc > 0 {
        push_padded_field(&mut out, field_width, &dc.to_string());
        push_padded_field(&mut out, field_width, "days");
    }
    if hc > 0 {
        if dc > 0 {
            push_padded_field(&mut out, field_width, " ");
        }
        field_width = 2;
        push_padded_field(&mut out, field_width, &hc.to_string());
        push_padded_field(&mut out, field_width, "h");
    }
    if mc > 0 {
        if dc > 0 || hc > 0 {
            push_padded_field(&mut out, field_width, " ");
        }
        field_width = 2;
        push_padded_field(&mut out, field_width, &mc.to_string());
        push_padded_field(&mut out, field_width, "m");
    }
    if dc > 0 || hc > 0 || mc > 0 || sc > 0 {
        if dc > 0 || hc > 0 || mc > 0 {
            push_padded_field(&mut out, field_width, " ");
        }
        field_width = 2;
        push_padded_field(&mut out, field_width, &sc.to_string());
        push_padded_field(&mut out, field_width, "s");
    }
    if (msc > 0 && precision > 0) || !(dc > 0 || hc > 0 || mc > 0 || sc > 0) {
        if dc > 0 || hc > 0 || mc > 0 || sc > 0 {
            push_padded_field(&mut out, field_width, " ");
        }
        field_width = 0;
        push_padded_field(&mut out, field_width, &msc.to_string());
        push_padded_field(&mut out, field_width, "ms");
    }

    out
}

/// Formats two-line transfer telemetry matching upstream `Net::Request::onProgress`.
pub fn format_transfer_details(
    received: u64,
    total: Option<u64>,
    elapsed: Duration,
    speed_bps: f64,
) -> String {
    let recv = human_readable_file_size(received as f64, 2);
    let known_total = total.filter(|&t| t > 0);
    let tot = known_total
        .map(|t| human_readable_file_size(t as f64, 2))
        .unwrap_or_else(|| "unknown".to_owned());

    let line2 = if elapsed.as_millis() > 0 {
        let safe_speed = if speed_bps.is_finite() && speed_bps >= 0.0 {
            speed_bps
        } else {
            0.0
        };
        let spd = human_readable_file_size(safe_speed, 2);
        let eta = match known_total {
            Some(t) if safe_speed > 0.0 => {
                let remaining_secs = t.saturating_sub(received) as f64 / safe_speed;
                human_readable_duration(remaining_secs, 0)
            }
            _ => "unknown".to_owned(),
        };
        format!("{spd} /s ({eta})")
    } else {
        "0 B/s".to_owned()
    };

    format!("{recv} / {tot}\n{line2}")
}

/// Lifecycle state of an individual subtask step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaskStepState {
    Waiting,
    Running,
    Failed,
    Succeeded,
}

/// Immutable snapshot of a single subtask row for UI rendering.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskStepSnapshot {
    pub uid: u64,
    pub parent_uid: Option<u64>,
    pub status: String,
    pub details: String,
    pub current: u64,
    pub total: Option<u64>,
    pub state: TaskStepState,
}

/// Details of an individual failed network request presented in `NetworkJobFailedDialog`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailedTransferInfo {
    pub url: String,
    pub error: String,
}

/// User resolution state for a failed network job retry prompt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetryDecision {
    Pending,
    Retry,
    Abort,
}

/// Active retry dialog payload shared between the download coordinator and UI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetryDialogState {
    pub id: u64,
    pub job_name: String,
    pub attempt: u32,
    pub total_requests: usize,
    pub failed_requests: Arc<[FailedTransferInfo]>,
    pub decision: RetryDecision,
}

/// Point-in-time immutable snapshot of an entire [`TaskProgress`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskSnapshot {
    pub title: String,
    pub status: String,
    pub details: String,
    pub current: u64,
    pub total: Option<u64>,
    pub is_multi_step: bool,
    pub show_abort: bool,
    pub can_abort: bool,
    pub abort_label: String,
    pub steps: Vec<TaskStepSnapshot>,
    pub retry_prompt: Option<RetryDialogState>,
    pub cancelled: bool,
    pub finished: bool,
}

struct GlobalProgressFields {
    title: String,
    status: String,
    details: String,
    current: u64,
    total: Option<u64>,
    is_multi_step: bool,
    show_abort: bool,
    can_abort: bool,
    abort_label: String,
}

struct TaskState {
    global: GlobalProgressFields,
    last_step: u64,
    active_steps: BTreeMap<u64, TaskStepSnapshot>,
    completed_steps: VecDeque<TaskStepSnapshot>,
    download_groups: BTreeSet<u64>,
}

impl TaskState {
    fn update_download_summary(&mut self) {
        let (done, total) = self.download_groups.iter().fold((0, 0), |(done, total), uid| {
            let group = &self.active_steps[uid];
            (done + group.current, total + group.total.unwrap_or_default())
        });
        self.global.current = done;
        self.global.total = Some(total);
        self.global.details = format!("{done} out of {total} complete");
    }
}

#[derive(Default)]
struct RetryQueue {
    next_id: u64,
    dialogs: VecDeque<RetryDialogState>,
}

fn assign_if_changed<T: PartialEq>(dst: &mut T, val: T) -> bool {
    if *dst == val {
        false
    } else {
        *dst = val;
        true
    }
}

/// Thread-safe, UI-agnostic task progress and retry/abort coordinator.
pub struct TaskProgress {
    state: Mutex<TaskState>,
    cancelled: Arc<AtomicBool>,
    finished: AtomicBool,
    retry_gate: (Mutex<RetryQueue>, Condvar),
    origin: Instant,
    last_wake_ms: AtomicU64,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl TaskProgress {
    /// Creates a new [`TaskProgress`] with the given dialog title and UI wake callback.
    pub fn new(title: impl Into<String>, wake: Arc<dyn Fn() + Send + Sync>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(TaskState {
                global: GlobalProgressFields {
                    title: title.into(),
                    status: String::new(),
                    details: String::new(),
                    current: 0,
                    total: None,
                    is_multi_step: false,
                    show_abort: false,
                    can_abort: false,
                    abort_label: "Abort".to_owned(),
                },
                last_step: 0,
                active_steps: BTreeMap::new(),
                completed_steps: VecDeque::new(),
                download_groups: BTreeSet::new(),
            }),
            cancelled: Arc::new(AtomicBool::new(false)),
            finished: AtomicBool::new(false),
            retry_gate: (Mutex::new(RetryQueue::default()), Condvar::new()),
            origin: Instant::now(),
            last_wake_ms: AtomicU64::new(NO_REPORT_MS),
            wake,
        })
    }

    /// Creates a [`TaskProgress`] with the default `"Please wait..."` title and a wake callback.
    pub fn with_wake(wake: Arc<dyn Fn() + Send + Sync>) -> Arc<Self> {
        Self::new("Please wait...", wake)
    }

    /// Creates a headless [`TaskProgress`] with a no-op wake callback.
    pub fn noop() -> Arc<Self> {
        Self::with_wake(Arc::new(|| {}))
    }

    fn lock_state(&self) -> MutexGuard<'_, TaskState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn elapsed_ms(&self) -> u64 {
        self.origin
            .elapsed()
            .as_millis()
            .min((u64::MAX - 1) as u128) as u64
    }

    fn wake_now(&self) {
        self.last_wake_ms.store(self.elapsed_ms(), Ordering::Relaxed);
        (self.wake)();
    }

    fn wake_throttled(&self) {
        let now_ms = self.elapsed_ms();
        loop {
            let last = self.last_wake_ms.load(Ordering::Relaxed);
            if last != NO_REPORT_MS && now_ms.saturating_sub(last) < WAKE_THROTTLE_MS {
                return;
            }
            if self
                .last_wake_ms
                .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                (self.wake)();
                return;
            }
        }
    }

    fn update_global(&self, immediate_wake: bool, mutate: impl FnOnce(&mut GlobalProgressFields) -> bool) {
        let changed = {
            let mut state = self.lock_state();
            mutate(&mut state.global)
        };
        if changed {
            if immediate_wake {
                self.wake_now();
            } else {
                self.wake_throttled();
            }
        }
    }

    fn update_step(
        &self,
        uid: u64,
        immediate_wake: bool,
        mutate: impl FnOnce(&mut TaskStepSnapshot, Option<&mut GlobalProgressFields>) -> bool,
    ) {
        let changed = {
            let mut guard = self.lock_state();
            let state = &mut *guard;
            let single_step = !state.global.is_multi_step
                && state.active_steps.len() == 1
                && uid == state.last_step;
            let global = single_step.then_some(&mut state.global);
            let Some(step) = state.active_steps.get_mut(&uid) else {
                return;
            };
            if matches!(step.state, TaskStepState::Waiting) {
                step.state = TaskStepState::Running;
            }
            mutate(step, global)
        };
        if changed {
            if immediate_wake {
                self.wake_now();
            } else {
                self.wake_throttled();
            }
        }
    }

    /// Updates the progress window title and wakes the UI immediately.
    pub fn set_title(&self, title: impl Into<String>) {
        let title = title.into();
        self.update_global(true, |g| assign_if_changed(&mut g.title, title));
    }

    /// Updates the global status line and wakes the UI immediately.
    pub fn set_status(&self, status: impl Into<String>) {
        let status = status.into();
        self.update_global(true, |g| assign_if_changed(&mut g.status, status));
    }

    pub(crate) fn set_status_if_empty(&self, status: &str) {
        self.update_global(true, |g| {
            if g.status.is_empty() && !status.is_empty() {
                g.status.push_str(status);
                true
            } else {
                false
            }
        });
    }

    pub(crate) fn has_started_steps(&self) -> bool {
        self.lock_state().last_step != 0
    }

    pub(crate) fn is_multi_step(&self) -> bool {
        self.lock_state().global.is_multi_step
    }

    /// Updates the global right-aligned details label and wakes the UI immediately.
    pub fn set_details(&self, details: impl Into<String>) {
        let details = details.into();
        self.update_global(true, |g| assign_if_changed(&mut g.details, details));
    }

    /// Updates the global progress bar values and wakes the UI (throttled to 50ms).
    pub fn set_progress(&self, current: u64, total: Option<u64>) {
        self.update_global(false, |g| {
            assign_if_changed(&mut g.current, current) | assign_if_changed(&mut g.total, total)
        });
    }

    /// Marks the task as multi-step. Once enabled, multi-step mode is sticky.
    pub fn set_multi_step(&self, multi: bool) {
        if !multi {
            return;
        }
        self.update_global(true, |g| assign_if_changed(&mut g.is_multi_step, true));
    }

    /// Configures whether the Abort/Skip button is shown and enabled.
    pub fn set_abortable(&self, show: bool, can_abort: bool) {
        self.update_global(true, |g| {
            assign_if_changed(&mut g.show_abort, show)
                | assign_if_changed(&mut g.can_abort, can_abort)
        });
    }

    /// Sets the label for the Abort/Skip button (e.g. `"Abort"` or `"Skip"`).
    pub fn set_abort_label(&self, label: impl Into<String>) {
        let label = label.into();
        self.update_global(true, |g| assign_if_changed(&mut g.abort_label, label));
    }

    /// Starts a new subtask step in [`TaskStepState::Running`] and returns its RAII handle.
    ///
    /// A second step automatically promotes `is_multi_step` to `true`. When only one step
    /// exists and `is_multi_step` is `false`, non-empty initial status propagates to global status.
    pub fn begin_step(self: &Arc<Self>, status: impl Into<String>) -> TaskStepHandle {
        self.begin_step_with_mode(status, true)
    }

    pub(crate) fn begin_step_with_mode(
        self: &Arc<Self>,
        status: impl Into<String>,
        promote_multi: bool,
    ) -> TaskStepHandle {
        self.begin_step_under(status.into(), promote_multi, None, None)
    }

    pub(crate) fn begin_download_group(self: &Arc<Self>, status: &str, total: u64) -> TaskStepHandle {
        self.begin_step_under(status.to_owned(), true, None, Some(total))
    }

    pub(crate) fn report_flat_download_count(&self, done: u64, total: u64) {
        let changed = {
            let mut state = self.lock_state();
            if !state.download_groups.is_empty() {
                return;
            }
            let global = &mut state.global;
            assign_if_changed(&mut global.current, done)
                | assign_if_changed(&mut global.total, Some(total))
                | assign_if_changed(&mut global.details, format!("{done} out of {total} complete"))
        };
        if changed {
            self.wake_now();
        }
    }

    fn begin_step_under(
        self: &Arc<Self>,
        status: String,
        promote_multi: bool,
        parent_uid: Option<u64>,
        download_total: Option<u64>,
    ) -> TaskStepHandle {
        let uid = {
            let mut state = self.lock_state();
            state.last_step += 1;
            let uid = state.last_step;
            if download_total.is_some() || (promote_multi && uid > 1) {
                state.global.is_multi_step = true;
            } else if !state.global.is_multi_step {
                if !status.is_empty() {
                    state.global.status.clone_from(&status);
                }
                state.global.details.clear();
                state.global.current = 0;
                state.global.total = None;
            }
            state.active_steps.insert(uid, TaskStepSnapshot {
                uid,
                parent_uid,
                status,
                details: download_total.map_or_else(String::new, |total| format!("0 out of {total} complete")),
                current: 0,
                total: download_total,
                state: TaskStepState::Running,
            });
            if download_total.is_some() {
                state.download_groups.insert(uid);
                state.update_download_summary();
            }
            uid
        };
        self.wake_now();

        TaskStepHandle {
            progress: Arc::clone(self),
            uid,
            done: false,
            last_report_ms: AtomicU64::new(NO_REPORT_MS),
        }
    }

    fn cancel_retry_waiters(&self) {
        let (lock, cvar) = &self.retry_gate;
        let mut gate = lock.lock().unwrap_or_else(|e| e.into_inner());
        gate.dialogs.clear();
        cvar.notify_all();
    }

    /// Signals task cancellation, unblocks any pending retry prompt with [`RetryDecision::Abort`],
    /// and wakes the UI immediately.
    pub fn abort(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.cancel_retry_waiters();
        self.wake_now();
    }

    /// Marks the task finished, unblocks any pending retry prompt, and wakes the UI immediately.
    pub fn finish(&self) {
        self.finished.store(true, Ordering::Release);
        self.cancel_retry_waiters();
        self.wake_now();
    }

    /// Returns whether [`TaskProgress::abort`] has been triggered.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Returns whether [`TaskProgress::finish`] has been called.
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    /// Returns a lock-free reference to the underlying cancellation flag for worker loops.
    pub fn cancelled_flag(&self) -> &AtomicBool {
        &self.cancelled
    }

    /// Returns a shared handle to the underlying cancellation flag for background tasks.
    pub fn cancelled_arc(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// Blocks the calling worker thread until the UI resolves a retry/abort prompt or cancels.
    pub fn prompt_retry(
        &self,
        job_name: impl Into<String>,
        attempt: u32,
        total_requests: usize,
        failed_requests: Vec<FailedTransferInfo>,
    ) -> RetryDecision {
        if self.is_cancelled() || self.is_finished() {
            return RetryDecision::Abort;
        }

        let (lock, cvar) = &self.retry_gate;
        let mut gate = lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled() || self.is_finished() {
            return RetryDecision::Abort;
        }

        gate.next_id += 1;
        let id = gate.next_id;
        gate.dialogs.push_back(RetryDialogState {
            id,
            job_name: job_name.into(),
            attempt,
            total_requests,
            failed_requests: failed_requests.into(),
            decision: RetryDecision::Pending,
        });
        drop(gate);
        self.wake_now();

        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut guard = cvar
            .wait_while(guard, |g| {
                !self.is_cancelled()
                    && !self.is_finished()
                    && g.dialogs.iter().find(|d| d.id == id)
                        .is_some_and(|d| d.decision == RetryDecision::Pending)
            })
            .unwrap_or_else(|e| e.into_inner());

        let decision = guard.dialogs.iter().position(|d| d.id == id)
            .and_then(|index| guard.dialogs.remove(index))
            .filter(|_| !self.is_cancelled() && !self.is_finished())
            .map_or(RetryDecision::Abort, |dialog| dialog.decision);
        drop(guard);
        self.wake_now();
        decision
    }

    /// Resolves an active retry prompt from the UI thread and wakes the waiting worker.
    pub fn resolve_retry_prompt(&self, id: u64, decision: RetryDecision) {
        if decision == RetryDecision::Pending {
            return;
        }
        let (lock, cvar) = &self.retry_gate;
        let mut gate = lock.lock().unwrap_or_else(|e| e.into_inner());
        let next = gate.dialogs.iter_mut().find(|d| d.decision == RetryDecision::Pending);
        if let Some(dialog) = next.filter(|d| d.id == id) {
            dialog.decision = decision;
        } else {
            return;
        }
        cvar.notify_all();
        drop(gate);
        self.wake_now();
    }

    #[cfg(test)]
    pub fn resolve_retry(&self, decision: RetryDecision) {
        if let Some(prompt) = self.snapshot().retry_prompt {
            self.resolve_retry_prompt(prompt.id, decision);
        }
    }

    /// The dialog only renders active transfers. Retry details are kept separately.
    pub(crate) fn ui_snapshot(&self) -> TaskSnapshot {
        self.snapshot_with_steps(|state| {
            let mut steps: Vec<_> = state.active_steps.values().cloned().collect();
            steps.sort_unstable_by_key(|step| (step.parent_uid.unwrap_or(step.uid), step.uid));
            steps
        })
    }

    /// Includes a bounded history of completed transfers for diagnostics and tests.
    pub fn snapshot(&self) -> TaskSnapshot {
        self.snapshot_with_steps(|state| {
            let mut steps: Vec<_> = state.completed_steps.iter()
                .chain(state.active_steps.values())
                .cloned()
                .collect();
            steps.sort_unstable_by_key(|step| step.uid);
            steps
        })
    }

    fn snapshot_with_steps(
        &self,
        collect_steps: impl FnOnce(&TaskState) -> Vec<TaskStepSnapshot>,
    ) -> TaskSnapshot {
        let (global, steps) = {
            let state = self.lock_state();
            (
                (
                    state.global.title.clone(),
                    state.global.status.clone(),
                    state.global.details.clone(),
                    state.global.current,
                    state.global.total,
                    state.global.is_multi_step,
                    state.global.show_abort,
                    state.global.can_abort,
                    state.global.abort_label.clone(),
                ),
                collect_steps(&state),
            )
        };
        let retry_prompt = {
            let gate = self.retry_gate.0.lock().unwrap_or_else(|e| e.into_inner());
            gate.dialogs.iter()
                .find(|d| d.decision == RetryDecision::Pending)
                .cloned()
        };

        TaskSnapshot {
            title: global.0,
            status: global.1,
            details: global.2,
            current: global.3,
            total: global.4,
            is_multi_step: global.5,
            show_abort: global.6,
            can_abort: global.7,
            abort_label: global.8,
            steps,
            retry_prompt,
            cancelled: self.is_cancelled(),
            finished: self.is_finished(),
        }
    }
}

/// RAII handle for an active subtask step inside a [`TaskProgress`].
///
/// Dropping a handle without calling [`finish_ok`](Self::finish_ok) or
/// [`finish_err`](Self::finish_err) marks the step [`TaskStepState::Failed`].
pub struct TaskStepHandle {
    progress: Arc<TaskProgress>,
    uid: u64,
    done: bool,
    last_report_ms: AtomicU64,
}

impl TaskStepHandle {
    pub(crate) fn begin_child(&self, status: impl Into<String>) -> TaskStepHandle {
        self.progress.begin_step_under(status.into(), true, Some(self.uid), None)
    }

    pub(crate) fn report_download_count(&self, done: u64, total: u64) {
        {
            let mut state = self.progress.lock_state();
            let Some(group) = state.active_steps.get_mut(&self.uid) else {
                return;
            };
            group.current = done;
            group.details = format!("{done} out of {total} complete");
            state.update_download_summary();
        }
        self.progress.wake_now();
    }

    /// Sets this step's status line and wakes the UI immediately.
    pub fn set_status(&self, status: impl Into<String>) {
        let status = status.into();
        self.progress.update_step(self.uid, true, |step, global| {
            let mut changed = assign_if_changed(&mut step.status, status.clone());
            if let Some(g) = global {
                changed |= assign_if_changed(&mut g.status, status);
            }
            changed
        });
    }

    /// Sets this step's details label and wakes the UI immediately.
    pub fn set_details(&self, details: impl Into<String>) {
        let details = details.into();
        self.progress.update_step(self.uid, true, |step, global| {
            let mut changed = assign_if_changed(&mut step.details, details.clone());
            if let Some(g) = global {
                changed |= assign_if_changed(&mut g.details, details);
            }
            changed
        });
    }

    /// Sets this step's byte/unit progress and wakes the UI (throttled to 50ms).
    pub fn set_progress(&self, current: u64, total: Option<u64>) {
        self.progress.update_step(self.uid, false, |step, global| {
            let mut changed = assign_if_changed(&mut step.current, current)
                | assign_if_changed(&mut step.total, total);
            if let Some(g) = global {
                changed |= assign_if_changed(&mut g.current, current)
                    | assign_if_changed(&mut g.total, total);
            }
            changed
        });
    }

    /// Formats transfer speed/ETA telemetry and updates step progress, throttling intermediate
    /// updates to once every 50ms while always recording the initial and final chunks.
    pub fn record_transfer_progress(&self, received: u64, total: Option<u64>, elapsed: Duration) {
        let elapsed_ms = elapsed.as_millis().min((u64::MAX - 1) as u128) as u64;
        let prev = self.last_report_ms.load(Ordering::Relaxed);
        let is_initial = prev == NO_REPORT_MS;
        let is_finished = total.is_some_and(|t| t > 0 && received >= t);

        if !is_initial && !is_finished && elapsed_ms.saturating_sub(prev) < WAKE_THROTTLE_MS {
            return;
        }
        self.last_report_ms.store(elapsed_ms, Ordering::Relaxed);

        let secs = elapsed.as_secs_f64();
        let speed_bps = if secs > 0.0 {
            received as f64 / secs
        } else {
            0.0
        };
        let details = format_transfer_details(received, total, elapsed, speed_bps);

        self.progress
            .update_step(self.uid, is_initial || is_finished, |step, global| {
                step.details = details.clone();
                step.current = received;
                step.total = total;
                if let Some(g) = global {
                    g.details = details;
                    g.current = received;
                    g.total = total;
                }
                true
            });
    }

    /// Returns whether [`TaskProgress::abort`] has been triggered on the parent task.
    pub fn is_cancelled(&self) -> bool {
        self.progress.is_cancelled()
    }

    /// Marks the step [`TaskStepState::Succeeded`] and wakes the UI immediately.
    pub fn finish_ok(mut self) {
        self.finish_with(TaskStepState::Succeeded);
    }

    /// Marks the step [`TaskStepState::Failed`] and wakes the UI immediately.
    pub fn finish_err(mut self) {
        self.finish_with(TaskStepState::Failed);
    }

    fn finish_with(&mut self, target_state: TaskStepState) {
        if self.done {
            return;
        }
        self.done = true;
        let changed = {
            let mut state = self.progress.lock_state();
            if let Some(mut step) = state.active_steps.remove(&self.uid) {
                if state.download_groups.remove(&self.uid) && !state.download_groups.is_empty() {
                    state.update_download_summary();
                }
                step.state = target_state;
                if state.completed_steps.len() >= MAX_COMPLETED_STEPS {
                    state.completed_steps.pop_front();
                }
                state.completed_steps.push_back(step);
                true
            } else {
                false
            }
        };
        if changed {
            self.progress.wake_now();
        }
    }
}

impl Drop for TaskStepHandle {
    fn drop(&mut self) {
        self.finish_with(TaskStepState::Failed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn truncate_url_strips_credentials_and_fragment_and_keeps_short_urls() {
        let url = reqwest::Url::parse(
            "https://alice:s3cr3t@cdn.modrinth.com/data/mod.jar?v=1#frag",
        )
        .unwrap();
        assert_eq!(
            truncate_url_human_friendly(&url, 80, false),
            "https://cdn.modrinth.com/data/mod.jar?v=1"
        );
    }

    #[test]
    fn truncate_url_middle_truncates_and_preserves_query_when_it_fits() {
        let url = reqwest::Url::parse(
            "https://cdn.modrinth.com/data/m6RyHSbV/versions/abcd1234/LegendaryMonuments-Cobbleverse.jar",
        )
        .unwrap();
        assert_eq!(
            truncate_url_human_friendly(&url, 80, false),
            "https://cdn.modrinth.com/data/m6RyHSbV/.../LegendaryMonuments-Cobbleverse.jar"
        );

        let with_query =
            reqwest::Url::parse("http://127.0.0.1:8080/a/b/c/d/file.jar?token=xyz").unwrap();
        assert_eq!(
            truncate_url_human_friendly(&with_query, 45, false),
            "http://127.0.0.1:8080/.../file.jar?token=xyz"
        );
    }

    #[test]
    fn truncate_url_applies_hard_limit_when_compact_is_still_too_long() {
        let url = reqwest::Url::parse(
            "https://user:pass@cdn.modrinth.com/data/m6RyHSbV/versions/abcd1234/LegendaryMonuments-Cobbleverse.jar#end",
        )
        .unwrap();
        assert_eq!(
            truncate_url_human_friendly(&url, 30, false),
            "https://cdn.modrinth.com/.../LegendaryMonuments-Cobbleverse.jar"
        );
        let hard = truncate_url_human_friendly(&url, 30, true);
        assert_eq!(hard, "https://cdn.modrinth.com/da...");
        assert_eq!(hard.chars().count(), 30);
        assert!(!hard.contains("user"));
        assert!(!hard.contains("pass"));
        assert!(!hard.contains("end"));
    }

    #[test]
    fn human_readable_file_size_matches_iec_and_si_and_rollover() {
        assert_eq!(human_readable_file_size_with_si(0.0, 2, false), "0.00 KiB");
        assert_eq!(
            human_readable_file_size_with_si(211.20 * 1024.0, 2, false),
            "211.20 KiB"
        );
        assert_eq!(
            human_readable_file_size_with_si(5.47 * 1024.0 * 1024.0, 2, false),
            "5.47 MiB"
        );
        assert_eq!(
            human_readable_file_size_with_si(1023.999 * 1024.0, 2, false),
            "1.00 MiB"
        );

        assert_eq!(human_readable_file_size_with_si(0.0, 2, true), "0.00 KB");
        assert_eq!(
            human_readable_file_size_with_si(211.20 * 1000.0, 2, true),
            "211.20 KB"
        );
        assert_eq!(
            human_readable_file_size_with_si(5.47 * 1000.0 * 1000.0, 2, true),
            "5.47 MB"
        );
        assert_eq!(
            human_readable_file_size_with_si(999.999 * 1000.0, 2, true),
            "1.00 MB"
        );
    }

    #[test]
    fn human_readable_duration_matches_mmctime_spacing() {
        assert_eq!(human_readable_duration(60.0, 0), " 1 m   0 s");
        assert_eq!(human_readable_duration(0.0, 0), "0ms");
        assert_eq!(human_readable_duration(0.5, 0), "500ms");
        assert_eq!(human_readable_duration(0.5, 2), "500ms");
        assert_eq!(human_readable_duration(1.5, 0), " 1 s");
        assert_eq!(human_readable_duration(1.5, 1), " 1 s  500ms");
        assert_eq!(
            human_readable_duration(86400.0 + 2.0 * 3600.0 + 3.0 * 60.0, 0),
            "1days  2 h   3 m   0 s"
        );
        assert_eq!(human_readable_duration(86405.0, 0), "1days  5 s");
        assert_eq!(human_readable_duration(-60.0, 0), "- 1 m   0 s");
    }

    #[test]
    fn format_transfer_details_formats_known_unknown_and_zero_elapsed() {
        let recv = (211.20f64 * 1024.0).round() as u64;
        let total = (5.47f64 * 1024.0 * 1024.0).round() as u64;
        let remaining = total - recv;
        let speed_bps = remaining as f64 / 60.0;

        let known = format_transfer_details(recv, Some(total), Duration::from_secs(2), speed_bps);
        let expected_recv = human_readable_file_size(recv as f64, 2);
        let expected_total = human_readable_file_size(total as f64, 2);
        let expected_speed = human_readable_file_size(speed_bps, 2);
        assert_eq!(
            known,
            format!("{expected_recv} / {expected_total}\n{expected_speed} /s ( 1 m   0 s)")
        );

        #[cfg(target_os = "windows")]
        assert_eq!(
            known,
            "211.20 KiB / 5.47 MiB\n89.83 KiB /s ( 1 m   0 s)"
        );

        let unknown_none =
            format_transfer_details(recv, None, Duration::from_secs(2), 88.44 * 1024.0);
        let exp_spd = human_readable_file_size(88.44 * 1024.0, 2);
        assert_eq!(
            unknown_none,
            format!("{expected_recv} / unknown\n{exp_spd} /s (unknown)")
        );

        let unknown_zero =
            format_transfer_details(recv, Some(0), Duration::from_secs(2), 88.44 * 1024.0);
        assert_eq!(unknown_zero, unknown_none);

        let zero_elapsed = format_transfer_details(0, Some(1024 * 1024), Duration::ZERO, 0.0);
        assert_eq!(
            zero_elapsed,
            format!(
                "{} / {}\n0 B/s",
                human_readable_file_size(0.0, 2),
                human_readable_file_size((1024 * 1024) as f64, 2)
            )
        );
    }

    #[test]
    fn completed_steps_are_bounded_and_excluded_from_ui_snapshots() {
        let progress = TaskProgress::noop();
        let first_active = progress.begin_step("Still running");
        for _ in 0..(MAX_COMPLETED_STEPS * 2) {
            progress.begin_step("Finished file").finish_ok();
        }
        assert_eq!(progress.snapshot().steps.len(), MAX_COMPLETED_STEPS + 1);
        assert_eq!(progress.ui_snapshot().steps.len(), 1);
        first_active.set_progress(2, Some(4));
        let snapshot = progress.ui_snapshot();
        assert!(snapshot.is_multi_step);
        assert_eq!(snapshot.steps[0].current, 2);
        assert_eq!(snapshot.steps[0].status, "Still running");
        first_active.finish_ok();
        assert!(progress.ui_snapshot().steps.is_empty());
        assert!(progress.has_started_steps());
    }

    #[test]
    fn task_progress_single_step_propagates_and_second_step_promotes_multi_step() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let progress = TaskProgress::new(
            "Please wait...",
            Arc::new(move || {
                wakes_cb.fetch_add(1, Ordering::Relaxed);
            }),
        );

        let snap0 = progress.snapshot();
        assert!(!snap0.is_multi_step);
        assert!(!snap0.show_abort);
        assert!(!snap0.can_abort);
        assert_eq!(snap0.abort_label, "Abort");

        let step1 = progress.begin_step("Requesting https://example.com/a.jar");
        let snap1 = progress.snapshot();
        assert!(!snap1.is_multi_step);
        assert_eq!(snap1.steps.len(), 1);
        assert_eq!(snap1.steps[0].state, TaskStepState::Running);
        assert_eq!(snap1.status, "Requesting https://example.com/a.jar");

        step1.record_transfer_progress(512, Some(1024), Duration::from_millis(100));
        let snap1b = progress.snapshot();
        assert_eq!(snap1b.current, 512);
        assert_eq!(snap1b.total, Some(1024));
        assert!(!snap1b.details.is_empty());
        assert_eq!(snap1b.details, snap1b.steps[0].details);

        let step2 = progress.begin_step("Requesting https://example.com/b.jar");
        progress.set_multi_step(false);
        let snap2 = progress.snapshot();
        assert!(snap2.is_multi_step);
        assert_eq!(snap2.steps.len(), 2);

        progress.set_status("Executing 2 tasks");
        step2.set_status("Downloading b.jar");
        assert_eq!(progress.snapshot().status, "Executing 2 tasks");

        step1.finish_ok();
        drop(step2);

        let snap_end = progress.snapshot();
        assert_eq!(snap_end.steps[0].state, TaskStepState::Succeeded);
        assert_eq!(snap_end.steps[1].state, TaskStepState::Failed);
        assert!(wakes.load(Ordering::Relaxed) >= 4);
    }

    #[test]
    fn task_step_record_transfer_progress_throttles_intermediate_chunks_under_50ms() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));
        let step = progress.begin_step("Requesting file");
        let wakes_after_start = wakes.load(Ordering::Relaxed);

        step.record_transfer_progress(100, Some(1000), Duration::from_millis(10));
        let snap = progress.snapshot();
        assert_eq!(snap.current, 100);
        let wakes_after_initial = wakes.load(Ordering::Relaxed);
        assert!(wakes_after_initial > wakes_after_start);

        step.record_transfer_progress(200, Some(1000), Duration::from_millis(25));
        assert_eq!(progress.snapshot().current, 100);
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_after_initial);

        step.record_transfer_progress(1000, Some(1000), Duration::from_millis(30));
        assert_eq!(progress.snapshot().current, 1000);
        assert!(wakes.load(Ordering::Relaxed) > wakes_after_initial);
    }

    #[test]
    fn prompt_retry_unblocks_on_resolve_retry_and_on_abort() {
        let progress = TaskProgress::noop();
        let p_worker = Arc::clone(&progress);
        let handle = thread::spawn(move || {
            p_worker.prompt_retry(
                "Mods Download",
                3,
                4,
                vec![FailedTransferInfo {
                    url: "https://example.com/mod.jar".to_owned(),
                    error: "HTTP 500".to_owned(),
                }],
            )
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(prompt) = progress.snapshot().retry_prompt {
                assert_eq!(prompt.job_name, "Mods Download");
                assert_eq!(prompt.attempt, 3);
                assert_eq!(prompt.total_requests, 4);
                assert_eq!(prompt.failed_requests.len(), 1);
                assert_eq!(prompt.decision, RetryDecision::Pending);
                break;
            }
            assert!(Instant::now() < deadline, "timed out waiting for retry prompt");
            thread::sleep(Duration::from_millis(5));
        }

        progress.resolve_retry(RetryDecision::Retry);
        let decision = handle.join().unwrap();
        assert_eq!(decision, RetryDecision::Retry);
        assert!(!progress.is_cancelled());
        assert!(progress.snapshot().retry_prompt.is_none());

        let p_worker2 = Arc::clone(&progress);
        let handle2 = thread::spawn(move || p_worker2.prompt_retry("Mods Download", 4, 4, vec![]));

        let deadline2 = Instant::now() + Duration::from_secs(2);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline2, "timed out waiting for second retry prompt");
            thread::sleep(Duration::from_millis(5));
        }

        progress.abort();
        let decision2 = handle2.join().unwrap();
        assert_eq!(decision2, RetryDecision::Abort);
        assert!(progress.is_cancelled());
        assert!(progress.cancelled_flag().load(Ordering::Relaxed));

        assert_eq!(
            progress.prompt_retry("Mods Download", 5, 4, vec![]),
            RetryDecision::Abort
        );
    }

    #[test]
    fn download_groups_keep_independent_counts_and_order_children_under_their_parent() {
        let progress = TaskProgress::noop();
        let first = progress.begin_download_group("Libraries", 2);
        let second = progress.begin_download_group("Assets", 4);
        let first_child = first.begin_child("Library 2");
        let second_child = second.begin_child("Asset 4");
        first.report_download_count(1, 2);
        second.report_download_count(3, 4);
        progress.report_flat_download_count(1, 1);

        let visible = progress.ui_snapshot();
        assert_eq!((visible.current, visible.total), (4, Some(6)));
        let rows: Vec<_> = visible.steps.iter()
            .map(|step| (step.status.as_str(), step.current, step.parent_uid))
            .collect();
        assert_eq!(rows, [
            ("Libraries", 1, None),
            ("Library 2", 0, Some(first.uid)),
            ("Assets", 3, None),
            ("Asset 4", 0, Some(second.uid)),
        ]);

        first_child.finish_ok();
        first.finish_ok();
        let visible = progress.ui_snapshot();
        assert_eq!((visible.current, visible.total), (3, Some(4)));
        assert_eq!(visible.steps[0].status, "Assets");
        second_child.finish_ok();
        second.finish_ok();
    }

    #[test]
    fn concurrent_retry_prompts_keep_waiters_and_decisions_separate() {
        let (woke_tx, woke_rx) = std::sync::mpsc::channel();
        let progress = TaskProgress::new("Parallel jobs", Arc::new(move || {
            let _ = woke_tx.send(());
        }));
        thread::scope(|scope| {
            let first = scope.spawn(|| progress.prompt_retry("First", 1, 1, vec![]));
            woke_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let first_id = progress.snapshot().retry_prompt.unwrap().id;
            let second = scope.spawn(|| progress.prompt_retry("Second", 1, 1, vec![]));
            woke_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let third = scope.spawn(|| progress.prompt_retry("Third", 1, 1, vec![]));
            woke_rx.recv_timeout(Duration::from_secs(2)).unwrap();

            let visible_first = progress.snapshot().retry_prompt.unwrap();
            progress.resolve_retry_prompt(first_id, RetryDecision::Retry);
            let first_decision = first.join().unwrap();
            let visible_second = progress.snapshot().retry_prompt.unwrap();
            progress.resolve_retry_prompt(first_id, RetryDecision::Retry);
            let after_stale_decision = progress.snapshot().retry_prompt.unwrap();
            progress.resolve_retry_prompt(visible_second.id, RetryDecision::Abort);
            let second_decision = second.join().unwrap();
            let visible_third = progress.snapshot().retry_prompt.unwrap();
            progress.finish();
            assert_eq!(visible_first.job_name, "First");
            assert_eq!(visible_second.job_name, "Second");
            assert_eq!(after_stale_decision, visible_second);
            assert_eq!(visible_third.job_name, "Third");
            assert_eq!(first_decision, RetryDecision::Retry);
            assert_eq!(second_decision, RetryDecision::Abort);
            assert_eq!(third.join().unwrap(), RetryDecision::Abort);
        });
    }

    #[test]
    fn explicit_multi_step_and_metadata_and_finish_lifecycle() {
        let progress = TaskProgress::noop();
        progress.set_title("Downloading Mods");
        progress.set_status("Preparing...");
        progress.set_details("0 out of 2 complete");
        progress.set_progress(0, Some(2));
        progress.set_abortable(true, false);
        progress.set_abort_label("Skip");
        progress.set_multi_step(true);

        let step = progress.begin_step("Requesting https://example.com/one.jar");
        assert!(!step.is_cancelled());
        step.set_details("1.00 KiB / 2.00 KiB");
        step.set_progress(1024, Some(2048));

        let snap = progress.snapshot();
        assert_eq!(snap.title, "Downloading Mods");
        assert_eq!(snap.status, "Preparing...");
        assert_eq!(snap.details, "0 out of 2 complete");
        assert_eq!(snap.current, 0);
        assert_eq!(snap.total, Some(2));
        assert!(snap.is_multi_step);
        assert!(snap.show_abort);
        assert!(!snap.can_abort);
        assert_eq!(snap.abort_label, "Skip");
        assert_eq!(snap.steps[0].status, "Requesting https://example.com/one.jar");
        assert_eq!(snap.steps[0].details, "1.00 KiB / 2.00 KiB");

        step.finish_err();
        assert_eq!(progress.snapshot().steps[0].state, TaskStepState::Failed);

        // resolve_retry(Abort) leaves cancelled == false, and finish() unblocks any pending wait.
        let p_worker = Arc::clone(&progress);
        let h1 = thread::spawn(move || p_worker.prompt_retry("Job", 1, 1, vec![]));
        let deadline1 = Instant::now() + Duration::from_secs(5);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline1, "timed out waiting for first retry prompt");
            thread::sleep(Duration::from_millis(2));
        }
        progress.resolve_retry(RetryDecision::Abort);
        assert_eq!(h1.join().unwrap(), RetryDecision::Abort);
        assert!(!progress.is_cancelled());

        let p_worker2 = Arc::clone(&progress);
        let h2 = thread::spawn(move || p_worker2.prompt_retry("Job", 2, 1, vec![]));
        let deadline2 = Instant::now() + Duration::from_secs(5);
        while progress.snapshot().retry_prompt.is_none() {
            assert!(Instant::now() < deadline2, "timed out waiting for second retry prompt");
            thread::sleep(Duration::from_millis(2));
        }
        progress.finish();
        assert_eq!(h2.join().unwrap(), RetryDecision::Abort);
        assert!(progress.is_finished());
        assert!(progress.snapshot().finished);

        let abort_progress = TaskProgress::noop();
        let abort_step = abort_progress.begin_step("Checking cancellation");
        assert!(!abort_step.is_cancelled());
        abort_progress.abort();
        assert!(abort_step.is_cancelled());
        abort_step.finish_err();
    }

    #[test]
    fn begin_step_with_mode_no_promote_keeps_single_step_and_resets_stale_telemetry() {
        let progress = TaskProgress::noop();
        let step1 = progress.begin_step_with_mode("Requesting https://example.com/one.jar", false);
        step1.record_transfer_progress(512, Some(1024), Duration::from_millis(50));
        let snap1 = progress.snapshot();
        assert!(!snap1.is_multi_step);
        assert_eq!(snap1.current, 512);
        assert_eq!(snap1.total, Some(1024));
        assert!(!snap1.details.is_empty());
        step1.finish_err();

        let step2 = progress.begin_step_with_mode("Requesting https://example.com/one.jar", false);
        let snap2_start = progress.snapshot();
        assert!(!snap2_start.is_multi_step);
        assert_eq!(snap2_start.status, "Requesting https://example.com/one.jar");
        assert_eq!(snap2_start.details, "");
        assert_eq!(snap2_start.current, 0);
        assert_eq!(snap2_start.total, None);

        step2.record_transfer_progress(256, Some(256), Duration::from_millis(50));
        let snap2_mid = progress.snapshot();
        assert!(!snap2_mid.is_multi_step);
        assert_eq!(snap2_mid.current, 256);
        assert_eq!(snap2_mid.total, Some(256));
        assert!(!snap2_mid.details.is_empty());
        step2.finish_ok();
    }
}
