use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_FILE_BYTES: u64 = 512 * 1024;
pub const REPORT_MAX_ENTRIES: usize = 250;
pub const REPORT_MAX_BYTES: usize = 48 * 1024;
const MAX_CODE_BYTES: usize = 64;
const MAX_DETAIL_BYTES: usize = 240;
const MAX_HYDRATE_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CRASH_BREADCRUMB_BYTES: usize = 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticEventKind {
    ConnState,
    SocketClose,
    PingBucket,
    IceError,
    ResumeResult,
    VoiceGrace,
    AppLifecycle,
    Hub,
    Auth,
    Voice,
    Stream,
    Audio,
    Chat,
    RemoteControl,
    Updater,
    Frontend,
}

impl DiagnosticEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConnState => "conn_state",
            Self::SocketClose => "socket_close",
            Self::PingBucket => "ping_bucket",
            Self::IceError => "ice_error",
            Self::ResumeResult => "resume_result",
            Self::VoiceGrace => "voice_grace",
            Self::AppLifecycle => "app_lifecycle",
            Self::Hub => "hub",
            Self::Auth => "auth",
            Self::Voice => "voice",
            Self::Stream => "stream",
            Self::Audio => "audio",
            Self::Chat => "chat",
            Self::RemoteControl => "remote_control",
            Self::Updater => "updater",
            Self::Frontend => "frontend",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticEntry {
    pub ts_ms: u64,
    pub kind: DiagnosticEventKind,
    pub code: String,
    pub detail: String,
}

impl DiagnosticEntry {
    fn approx_bytes(&self) -> usize {
        32 + self.code.len() + self.detail.len()
    }
}

fn is_crash_entry(entry: &DiagnosticEntry) -> bool {
    match entry.kind {
        DiagnosticEventKind::AppLifecycle => matches!(
            entry.code.as_str(),
            "panic"
                | "fatal_exit"
                | "native_crash"
                | "unclean_previous_exit"
                | "webview_process_failed"
        ),
        DiagnosticEventKind::Frontend => {
            matches!(entry.code.as_str(), "react_crash" | "shell_startup_failed")
        }
        _ => false,
    }
}

fn push_bounded(
    entries: &mut VecDeque<DiagnosticEntry>,
    bytes_used: &mut usize,
    max_bytes: usize,
    entry: DiagnosticEntry,
) {
    let size = entry.approx_bytes();
    while !entries.is_empty() && *bytes_used + size > max_bytes {
        if let Some(oldest) = entries.pop_front() {
            *bytes_used = bytes_used.saturating_sub(oldest.approx_bytes());
        }
    }
    *bytes_used = bytes_used.saturating_add(size);
    entries.push_back(entry);
}

fn load_persisted_entries(dir: &Path, max_bytes: usize) -> (VecDeque<DiagnosticEntry>, usize) {
    let mut entries = VecDeque::new();
    let mut bytes_used = 0usize;
    for name in ["diagnostics.jsonl.2", "diagnostics.jsonl.1", "diagnostics.jsonl"] {
        let path = dir.join(name);
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if meta.len() > MAX_HYDRATE_FILE_BYTES {
            continue;
        }
        let reader = BufReader::new(file);
        for line in reader.lines() {
            let Ok(line) = line else {
                break;
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(mut parsed) = serde_json::from_str::<DiagnosticEntry>(trimmed) else {
                continue;
            };
            parsed.code = sanitize(&parsed.code, MAX_CODE_BYTES);
            parsed.detail = sanitize(&parsed.detail, MAX_DETAIL_BYTES);
            push_bounded(&mut entries, &mut bytes_used, max_bytes, parsed);
        }
    }
    (entries, bytes_used)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportPayload<'a> {
    version: u8,
    bytes_used: usize,
    entry_count: usize,
    entries: &'a VecDeque<DiagnosticEntry>,
}

struct RingState {
    entries: VecDeque<DiagnosticEntry>,
    bytes_used: usize,
}

struct RotatingJsonlSink {
    dir: PathBuf,
    path: PathBuf,
    backup1: PathBuf,
    backup2: PathBuf,
    file: Option<File>,
    size: u64,
    max_file_bytes: u64,
}

impl RotatingJsonlSink {
    fn open(dir: PathBuf, max_file_bytes: u64) -> std::io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let path = dir.join("diagnostics.jsonl");
        let backup1 = dir.join("diagnostics.jsonl.1");
        let backup2 = dir.join("diagnostics.jsonl.2");
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata().map_or(0, |meta| meta.len());
        Ok(Self {
            dir,
            path,
            backup1,
            backup2,
            file: Some(file),
            size,
            max_file_bytes: max_file_bytes.max(128),
        })
    }

    fn write_entry(&mut self, entry: &DiagnosticEntry) -> std::io::Result<()> {
        let Ok(mut line) = serde_json::to_string(entry) else {
            return Ok(());
        };
        line.push('\n');
        let line_len = line.len() as u64;
        if self.size > 0 && self.size.saturating_add(line_len) > self.max_file_bytes {
            drop(self.file.take());
            let _ = fs::remove_file(&self.backup2);
            let _ = fs::rename(&self.backup1, &self.backup2);
            let _ = fs::rename(&self.path, &self.backup1);
            let new_file = OpenOptions::new().create(true).append(true).open(&self.path)?;
            self.size = 0;
            self.file = Some(new_file);
        }
        if let Some(ref mut file) = self.file {
            file.write_all(line.as_bytes())?;
            file.flush()?;
            self.size = self.size.saturating_add(line_len);
        }
        Ok(())
    }
}

pub struct FlightRecorder {
    state: Mutex<RingState>,
    sink: Mutex<Option<RotatingJsonlSink>>,
    max_bytes: usize,
}

impl Default for FlightRecorder {
    fn default() -> Self {
        Self::with_capacity_bytes(MAX_BYTES)
    }
}

impl FlightRecorder {
    pub fn with_capacity_bytes(max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(RingState {
                entries: VecDeque::new(),
                bytes_used: 0,
            }),
            sink: Mutex::new(None),
            max_bytes: max_bytes.max(256),
        }
    }

    pub fn attach_file_sink(&self, dir: PathBuf) -> std::io::Result<PathBuf> {
        self.attach_file_sink_with_limit(dir, MAX_FILE_BYTES)
    }

    fn attach_file_sink_with_limit(
        &self,
        dir: PathBuf,
        max_file_bytes: u64,
    ) -> std::io::Result<PathBuf> {
        let (mut hydrated, mut hydrated_bytes) = load_persisted_entries(&dir, self.max_bytes);
        let sink = RotatingJsonlSink::open(dir, max_file_bytes)?;
        let path = sink.path.clone();
        if let Ok(mut state) = self.state.lock() {
            if !hydrated.is_empty() {
                let existing = std::mem::take(&mut state.entries);
                for entry in existing {
                    push_bounded(&mut hydrated, &mut hydrated_bytes, self.max_bytes, entry);
                }
                state.entries = hydrated;
                state.bytes_used = hydrated_bytes;
            }
        }
        if let Ok(mut guard) = self.sink.lock() {
            *guard = Some(sink);
        }
        Ok(path)
    }

    pub fn reconcile_previous_session(&self, crash_file: Option<&Path>) -> Option<String> {
        let mut native_crash_detail = None;
        if let Some(path) = crash_file {
            if let Ok(raw) = fs::read(path) {
                let _ = fs::remove_file(path);
                let bounded = &raw[..raw.len().min(MAX_CRASH_BREADCRUMB_BYTES)];
                let text = String::from_utf8_lossy(bounded);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    native_crash_detail = Some(trimmed.to_owned());
                }
            }
        }
        if let Some(detail) = native_crash_detail {
            self.record(DiagnosticEventKind::AppLifecycle, "native_crash", &detail);
            return Some(detail);
        }
        let unclean_detail = {
            let Ok(state) = self.state.lock() else {
                return None;
            };
            let last_start = state.entries.iter().rposition(|entry| {
                entry.kind == DiagnosticEventKind::AppLifecycle && entry.code == "process_start"
            });
            last_start.and_then(|start_idx| {
                let has_terminal_marker = state
                    .entries
                    .iter()
                    .skip(start_idx + 1)
                    .any(|entry| {
                        entry.kind == DiagnosticEventKind::AppLifecycle
                            && matches!(
                                entry.code.as_str(),
                                "process_exit"
                                    | "panic"
                                    | "fatal_exit"
                                    | "native_crash"
                                    | "webview_process_failed"
                            )
                    });
                if has_terminal_marker {
                    return None;
                }
                state.entries.back().map(|last| {
                    format!(
                        "last_ts={} last_kind={} last_code={}",
                        last.ts_ms,
                        last.kind.as_str(),
                        last.code
                    )
                })
            })
        };
        if let Some(detail) = unclean_detail {
            self.record(
                DiagnosticEventKind::AppLifecycle,
                "unclean_previous_exit",
                &detail,
            );
            return Some(detail);
        }
        None
    }

    pub fn log_dir(&self) -> Option<PathBuf> {
        self.sink
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|sink| sink.dir.clone()))
    }

    pub fn record(&self, kind: DiagnosticEventKind, code: &str, detail: &str) {
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis() as u64);
        let entry = DiagnosticEntry {
            ts_ms,
            kind,
            code: sanitize(code, MAX_CODE_BYTES),
            detail: sanitize(detail, MAX_DETAIL_BYTES),
        };
        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            let max_bytes = self.max_bytes;
            let state_ref = &mut *state;
            push_bounded(
                &mut state_ref.entries,
                &mut state_ref.bytes_used,
                max_bytes,
                entry.clone(),
            );
        }
        if let Ok(mut sink_guard) = self.sink.lock() {
            if let Some(ref mut sink) = *sink_guard {
                let _ = sink.write_entry(&entry);
            }
        }
    }

    pub fn export_json(&self) -> String {
        let Ok(state) = self.state.lock() else {
            return "{\"version\":1,\"bytesUsed\":0,\"entryCount\":0,\"entries\":[]}".to_owned();
        };
        let payload = ExportPayload {
            version: 1,
            bytes_used: state.bytes_used,
            entry_count: state.entries.len(),
            entries: &state.entries,
        };
        serde_json::to_string_pretty(&payload)
            .unwrap_or_else(|_| "{\"version\":1,\"bytesUsed\":0,\"entryCount\":0,\"entries\":[]}".to_owned())
    }

    pub fn export_recent_jsonl(&self, max_entries: usize, max_bytes: usize) -> String {
        let Ok(state) = self.state.lock() else {
            return String::new();
        };
        let mut lines = Vec::new();
        let mut total = 0usize;
        for entry in state.entries.iter().rev().take(max_entries) {
            let Ok(line) = serde_json::to_string(entry) else {
                continue;
            };
            let needed = line.len() + usize::from(!lines.is_empty());
            if total + needed > max_bytes {
                break;
            }
            total += needed;
            lines.push(line);
        }
        lines.reverse();
        lines.join("\n")
    }

    pub fn export_report_jsonl(&self, max_entries: usize, max_bytes: usize) -> String {
        let Ok(state) = self.state.lock() else {
            return String::new();
        };
        if state.entries.is_empty() || max_entries == 0 || max_bytes == 0 {
            return String::new();
        }
        let mut tail_lines = Vec::new();
        let mut tail_total = 0usize;
        let mut earliest_tail_idx = state.entries.len();
        for (idx, entry) in state.entries.iter().enumerate().rev() {
            if tail_lines.len() >= max_entries {
                break;
            }
            let Ok(line) = serde_json::to_string(entry) else {
                continue;
            };
            let needed = line.len() + usize::from(!tail_lines.is_empty());
            if tail_total + needed > max_bytes {
                break;
            }
            tail_total += needed;
            earliest_tail_idx = idx;
            tail_lines.push(line);
        }
        let older_crash_idx = state
            .entries
            .iter()
            .take(earliest_tail_idx)
            .rposition(is_crash_entry);
        let Some(crash_idx) = older_crash_idx else {
            tail_lines.reverse();
            return tail_lines.join("\n");
        };
        let crash_budget_bytes = (max_bytes / 3).min(12 * 1024);
        let crash_budget_entries = (max_entries / 4).min(60).max(1);
        let mut crash_lines = Vec::new();
        let mut crash_total = 0usize;
        for idx in (0..=crash_idx).rev() {
            if crash_lines.len() >= crash_budget_entries {
                break;
            }
            let Ok(line) = serde_json::to_string(&state.entries[idx]) else {
                continue;
            };
            let needed = line.len() + usize::from(!crash_lines.is_empty());
            if crash_total + needed > crash_budget_bytes {
                if crash_lines.is_empty() && line.len() <= max_bytes {
                    crash_total = line.len();
                    crash_lines.push(line);
                }
                break;
            }
            crash_total += needed;
            crash_lines.push(line);
        }
        crash_lines.reverse();
        let remaining_entries = max_entries.saturating_sub(crash_lines.len());
        let separator_byte = usize::from(!crash_lines.is_empty());
        let remaining_bytes = max_bytes.saturating_sub(crash_total.saturating_add(separator_byte));
        let mut recent_lines = Vec::new();
        let mut recent_total = 0usize;
        for idx in (crash_idx + 1..state.entries.len()).rev() {
            if recent_lines.len() >= remaining_entries {
                break;
            }
            let Ok(line) = serde_json::to_string(&state.entries[idx]) else {
                continue;
            };
            let needed = line.len() + usize::from(!recent_lines.is_empty());
            if recent_total + needed > remaining_bytes {
                break;
            }
            recent_total += needed;
            recent_lines.push(line);
        }
        recent_lines.reverse();
        crash_lines.extend(recent_lines);
        crash_lines.join("\n")
    }

    pub fn export_to_file(&self, dir: &Path) -> Result<PathBuf, std::io::Error> {
        fs::create_dir_all(dir)?;
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        let path = dir.join(format!("zabor-diagnostics-{secs}.json"));
        let json = self.export_json();
        fs::write(&path, json.as_bytes())?;
        Ok(path)
    }

    pub fn bytes_used(&self) -> usize {
        self.state.lock().map_or(0, |state| state.bytes_used)
    }

    pub fn entry_count(&self) -> usize {
        self.state.lock().map_or(0, |state| state.entries.len())
    }
}

pub fn build_bug_report_targets(endpoint: &str) -> Result<Vec<String>, &'static str> {
    let url = crate::hub::validate_endpoint(endpoint).map_err(|_| "bug-report-endpoint-invalid")?;
    let origin = url.origin().ascii_serialization();
    if origin == "null" || origin.is_empty() {
        return Err("bug-report-endpoint-invalid");
    }
    let trimmed_path = url.path().trim_end_matches('/');
    let mut targets = Vec::with_capacity(2);
    if !trimmed_path.is_empty() {
        targets.push(format!("{origin}{trimmed_path}/bug-report"));
    }
    let fallback = format!("{origin}/api/bug-report");
    if !targets.iter().any(|existing| existing == &fallback) {
        targets.push(fallback);
    }
    Ok(targets)
}

pub async fn submit_bug_report(
    endpoint: &str,
    version: &str,
    note: Option<&str>,
) -> Result<Option<u64>, &'static str> {
    let targets = build_bug_report_targets(endpoint)?;
    let logs = global().export_report_jsonl(REPORT_MAX_ENTRIES, REPORT_MAX_BYTES);
    if logs.is_empty() {
        return Err("bug-report-empty-logs");
    }
    let cleaned_note = note
        .map(|value| sanitize(value.trim(), 500))
        .filter(|value| !value.is_empty());
    let cleaned_version = sanitize(version.trim(), MAX_CODE_BYTES);
    let body = serde_json::json!({
        "version": if cleaned_version.is_empty() { "unknown".to_owned() } else { cleaned_version },
        "platform": std::env::consts::OS,
        "note": cleaned_note,
        "logs": logs,
    });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| "bug-report-network-failed")?;
    let mut last_status = 0u16;
    let mut last_err = "bug-report-failed";
    for (route_index, target) in targets.iter().enumerate() {
        let response = match client.post(target).json(&body).send().await {
            Ok(response) => response,
            Err(_) => {
                global().record(
                    DiagnosticEventKind::AppLifecycle,
                    "bug_report_error",
                    &format!("route={route_index} err=network"),
                );
                return Err("bug-report-network-failed");
            }
        };
        let status = response.status().as_u16();
        last_status = status;
        match status {
            200..=299 => {
                let parsed = response.json::<serde_json::Value>().await.ok();
                let issue_number = parsed
                    .as_ref()
                    .and_then(|value| value.get("issueNumber"))
                    .and_then(serde_json::Value::as_u64);
                return Ok(issue_number);
            }
            404 | 405 if route_index + 1 < targets.len() => {
                continue;
            }
            429 => {
                last_err = "bug-report-rate-limited";
                break;
            }
            503 => {
                last_err = "bug-report-disabled";
                break;
            }
            502 => {
                last_err = "bug-report-upstream-failed";
                break;
            }
            413 => {
                last_err = "bug-report-too-large";
                break;
            }
            _ => {
                last_err = "bug-report-failed";
                break;
            }
        }
    }
    global().record(
        DiagnosticEventKind::AppLifecycle,
        "bug_report_error",
        &format!("status={last_status} err={last_err}"),
    );
    Err(last_err)
}

pub fn global() -> &'static Arc<FlightRecorder> {
    static INSTANCE: OnceLock<Arc<FlightRecorder>> = OnceLock::new();
    INSTANCE.get_or_init(|| Arc::new(FlightRecorder::default()))
}

fn sanitize(input: &str, max_bytes: usize) -> String {
    let redacted = crate::logger::sanitize(input);
    let mut out = String::with_capacity(redacted.len().min(max_bytes));
    for ch in redacted.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_oldest_entries_within_byte_limit() {
        let recorder = FlightRecorder::with_capacity_bytes(512);
        for index in 0..40 {
            recorder.record(
                DiagnosticEventKind::ConnState,
                "blip_grace",
                &format!("step-{index}-payload"),
            );
        }
        assert!(recorder.bytes_used() <= 512);
        assert!(recorder.entry_count() > 0);
        let parsed: serde_json::Value = serde_json::from_str(&recorder.export_json()).unwrap();
        assert_eq!(parsed["version"], 1);
        assert!(parsed["entries"].as_array().unwrap().len() == recorder.entry_count());
    }

    #[test]
    fn export_to_file_writes_valid_json() {
        let recorder = FlightRecorder::with_capacity_bytes(4096);
        recorder.record(DiagnosticEventKind::PingBucket, "ok_lt50", "control");
        let temp_dir = std::env::temp_dir().join(format!(
            "zabor-diag-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = recorder.export_to_file(&temp_dir).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["entryCount"], 1);
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn file_sink_writes_jsonl_and_rotates_three_files() {
        let temp = tempfile::tempdir().unwrap();
        let recorder = FlightRecorder::with_capacity_bytes(4096);
        let attached = recorder
            .attach_file_sink_with_limit(temp.path().to_path_buf(), 200)
            .unwrap();
        assert_eq!(attached, temp.path().join("diagnostics.jsonl"));
        assert_eq!(recorder.log_dir().as_deref(), Some(temp.path()));
        for index in 0..20 {
            recorder.record(
                DiagnosticEventKind::Stream,
                "test_event",
                &format!("entry-{index}-payload-text"),
            );
        }
        for name in ["diagnostics.jsonl", "diagnostics.jsonl.1", "diagnostics.jsonl.2"] {
            let file_path = temp.path().join(name);
            assert!(file_path.exists(), "missing {name}");
            let content = fs::read_to_string(file_path).unwrap();
            assert!(!content.is_empty());
            for line in content.lines() {
                let parsed: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(parsed["kind"], "stream");
            }
        }
        assert!(!temp.path().join("diagnostics.jsonl.3").exists());
    }

    #[test]
    fn sanitize_redacts_secrets_and_control_chars() {
        let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jV_fakeToken";
        let raw = format!("tok={jwt}\r\n{{\"password\":\"MyPass!\",\"d\":\"MyDParam\"}}");
        let cleaned = sanitize(&raw, MAX_DETAIL_BYTES);
        assert!(!cleaned.contains("eyJhbGci"));
        assert!(!cleaned.contains("MyPass!"));
        assert!(!cleaned.contains("MyDParam"));
        assert!(!cleaned.contains('\r'));
        assert!(!cleaned.contains('\n'));
        assert!(cleaned.contains("[REDACTED_JWT]"));
    }

    #[test]
    fn export_recent_jsonl_respects_count_and_byte_limits() {
        let recorder = FlightRecorder::with_capacity_bytes(8192);
        for index in 0..10 {
            recorder.record(
                DiagnosticEventKind::Hub,
                "evt",
                &format!("payload-{index:02}"),
            );
        }
        let limited_count = recorder.export_recent_jsonl(3, 8192);
        let lines: Vec<&str> = limited_count.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("payload-07"));
        assert!(lines[2].contains("payload-09"));
        let limited_bytes = recorder.export_recent_jsonl(10, 180);
        assert!(limited_bytes.len() <= 180);
        assert!(limited_bytes.lines().count() >= 1);
        assert!(limited_bytes.lines().count() < 10);
    }

    #[test]
    fn hydrates_persisted_jsonl_across_restarts_and_exports_previous_session() {
        let temp = tempfile::tempdir().unwrap();
        {
            let first = FlightRecorder::with_capacity_bytes(16_384);
            first.attach_file_sink_with_limit(temp.path().to_path_buf(), 512).unwrap();
            first.record(DiagnosticEventKind::AppLifecycle, "process_start", "session=1");
            first.record(DiagnosticEventKind::Audio, "device_open", "ok");
            first.record(DiagnosticEventKind::AppLifecycle, "panic", "at=audio.rs:42 msg=boom");
        }
        let second = FlightRecorder::with_capacity_bytes(16_384);
        second.attach_file_sink_with_limit(temp.path().to_path_buf(), 512).unwrap();
        second.reconcile_previous_session(None);
        second.record(DiagnosticEventKind::AppLifecycle, "process_start", "session=2");
        let exported = second.export_json();
        assert!(exported.contains("session=1"));
        assert!(exported.contains("at=audio.rs:42 msg=boom"));
        assert!(exported.contains("session=2"));
        assert!(!exported.contains("unclean_previous_exit"));
        let report = second.export_report_jsonl(50, 16_384);
        assert!(report.contains("at=audio.rs:42 msg=boom"));
        assert!(report.contains("session=2"));
    }

    #[test]
    fn reconcile_ingests_native_crash_breadcrumb_and_removes_file() {
        let temp = tempfile::tempdir().unwrap();
        let crash_path = temp.path().join("last-crash.txt");
        fs::write(&crash_path, "code=0xC0000005 name=ACCESS_VIOLATION mod=zabor-hybrid.exe+0x1234\n").unwrap();
        let recorder = FlightRecorder::with_capacity_bytes(16_384);
        recorder.attach_file_sink_with_limit(temp.path().to_path_buf(), 4096).unwrap();
        let found = recorder.reconcile_previous_session(Some(&crash_path));
        assert!(found.is_some());
        assert!(!crash_path.exists());
        let exported = recorder.export_json();
        assert!(exported.contains("native_crash"));
        assert!(exported.contains("ACCESS_VIOLATION"));
    }

    #[test]
    fn reconcile_marks_unclean_previous_exit_when_process_exit_is_missing() {
        let temp = tempfile::tempdir().unwrap();
        {
            let first = FlightRecorder::with_capacity_bytes(16_384);
            first.attach_file_sink_with_limit(temp.path().to_path_buf(), 4096).unwrap();
            first.record(DiagnosticEventKind::AppLifecycle, "process_start", "session=1");
            first.record(DiagnosticEventKind::Stream, "encoder_init", "nvenc");
        }
        let second = FlightRecorder::with_capacity_bytes(16_384);
        second.attach_file_sink_with_limit(temp.path().to_path_buf(), 4096).unwrap();
        let found = second.reconcile_previous_session(None);
        assert!(found.is_some());
        let exported = second.export_json();
        assert!(exported.contains("unclean_previous_exit"));
        assert!(exported.contains("last_kind=stream last_code=encoder_init"));
    }

    #[test]
    fn reconcile_ignores_clean_previous_exit() {
        let temp = tempfile::tempdir().unwrap();
        {
            let first = FlightRecorder::with_capacity_bytes(16_384);
            first.attach_file_sink_with_limit(temp.path().to_path_buf(), 4096).unwrap();
            first.record(DiagnosticEventKind::AppLifecycle, "process_start", "session=1");
            first.record(DiagnosticEventKind::AppLifecycle, "process_exit", "code=0");
        }
        let second = FlightRecorder::with_capacity_bytes(16_384);
        second.attach_file_sink_with_limit(temp.path().to_path_buf(), 4096).unwrap();
        assert!(second.reconcile_previous_session(None).is_none());
        assert!(!second.export_json().contains("unclean_previous_exit"));
    }

    #[test]
    fn export_report_jsonl_retains_older_crash_context_when_tail_is_busy() {
        let recorder = FlightRecorder::with_capacity_bytes(64 * 1024);
        recorder.record(DiagnosticEventKind::Audio, "before_crash", "step-a");
        recorder.record(DiagnosticEventKind::AppLifecycle, "native_crash", "ACCESS_VIOLATION");
        for index in 0..80 {
            recorder.record(DiagnosticEventKind::Hub, "ping", &format!("after-{index:03}"));
        }
        let report = recorder.export_report_jsonl(20, 4096);
        let lines: Vec<&str> = report.lines().collect();
        assert!(lines.len() <= 20);
        assert!(report.len() <= 4096);
        assert!(report.contains("before_crash"));
        assert!(report.contains("ACCESS_VIOLATION"));
        assert!(report.contains("after-079"));
    }

    #[test]
    fn bug_report_targets_prefer_endpoint_subpath_with_api_fallback() {
        let targets = build_bug_report_targets("https://vnkboltik.ru:8080/zabor_v3").unwrap();
        assert_eq!(
            targets,
            vec![
                "https://vnkboltik.ru:8080/zabor_v3/bug-report".to_owned(),
                "https://vnkboltik.ru:8080/api/bug-report".to_owned(),
            ]
        );
        let root_targets = build_bug_report_targets("https://vnkboltik.ru:8080/").unwrap();
        assert_eq!(
            root_targets,
            vec!["https://vnkboltik.ru:8080/api/bug-report".to_owned()]
        );
    }
}
