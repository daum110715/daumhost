use crate::config::{ShellPolicyConfig, ShellRule};
use crate::error::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellPendingItem {
    pub id: String,
    pub at: i64,
    pub command: String,
    pub cwd: String,
    pub timeout: u64,
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagePendingItem {
    pub id: String,
    pub at: i64,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presets: Vec<String>,
}

struct QueueEntry<T, A> {
    id: String,
    item: T,
    tx: oneshot::Sender<Option<A>>,
}

/// Generic FIFO approval queue matching `createApprovals` in the original codebase.
pub struct ApprovalQueue<T: Clone, A> {
    max: usize,
    timeout: Duration,
    entries: Mutex<VecDeque<QueueEntry<T, A>>>,
}

impl<T: Clone + Send + 'static, A: Send + 'static> ApprovalQueue<T, A> {
    pub fn new(max: usize, timeout: Duration) -> Self {
        Self {
            max,
            timeout,
            entries: Mutex::new(VecDeque::new()),
        }
    }

    pub fn head(&self) -> Option<T> {
        self.entries.lock().ok()?.front().map(|e| e.item.clone())
    }

    pub fn behind(&self) -> usize {
        self.entries
            .lock()
            .map(|q| q.len().saturating_sub(1))
            .unwrap_or(0)
    }

    pub fn find(&self, id: &str) -> Option<T> {
        self.entries
            .lock()
            .ok()?
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.item.clone())
    }

    pub fn decide(&self, id: &str, action: A) -> CoreResult<T> {
        let mut q = self.entries.lock().unwrap();
        let pos = q
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| CoreError::InvalidInput("approval expired or invalid".into()))?;
        let entry = q.remove(pos).unwrap();
        let item = entry.item;
        let _ = entry.tx.send(Some(action));
        Ok(item)
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.entries.lock() {
            while let Some(entry) = q.pop_front() {
                let _ = entry.tx.send(None);
            }
        }
    }

    pub async fn ask(
        self: &Arc<Self>,
        id: String,
        item: T,
        mut cancel: watch::Receiver<bool>,
    ) -> CoreResult<Option<A>> {
        let rx = {
            let mut q = self.entries.lock().unwrap();
            if q.len() >= self.max {
                return Err(CoreError::Denied(format!(
                    "{} requests already await the owner's approval",
                    self.max
                )));
            }
            let (tx, rx) = oneshot::channel();
            q.push_back(QueueEntry {
                id: id.clone(),
                item,
                tx,
            });
            rx
        };

        let remove_if_present = |queue: &Arc<Self>, target_id: &str| {
            if let Ok(mut q) = queue.entries.lock() {
                if let Some(pos) = q.iter().position(|e| e.id == target_id) {
                    q.remove(pos);
                }
            }
        };

        tokio::select! {
            res = rx => Ok(res.ok().flatten()),
            _ = tokio::time::sleep(self.timeout) => {
                remove_if_present(self, &id);
                Ok(None)
            }
            _ = async {
                while !*cancel.borrow() {
                    if cancel.changed().await.is_err() {
                        break;
                    }
                }
            } => {
                remove_if_present(self, &id);
                Ok(None)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedShellRequest {
    pub command: String,
    pub cwd: PathBuf,
    pub timeout: u64,
    pub workspace: Option<String>,
}

pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub fn validate_shell_request(
    command: &str,
    cwd_rel: Option<&str>,
    timeout: Option<u64>,
    workspace_root: Option<&Path>,
    unrestricted: bool,
) -> CoreResult<ValidatedShellRequest> {
    if command.trim().is_empty() || command.len() > 32768 || command.contains('\0') {
        return Err(CoreError::InvalidInput(
            "shell command must be nonempty text (max 32768 characters)".into(),
        ));
    }
    let root_path = workspace_root.ok_or_else(|| {
        CoreError::InvalidInput(
            "no workspace registered on this machine: add one in the local daumhost settings"
                .into(),
        )
    })?;
    let root = strip_verbatim_prefix(&std::fs::canonicalize(root_path).map_err(|e| {
        CoreError::InvalidInput(format!("workspace path invalid ({}): {e}", root_path.display()))
    })?);
    let target = match cwd_rel {
        Some(sub) if !sub.is_empty() => root.join(sub),
        _ => root.clone(),
    };
    let cwd = strip_verbatim_prefix(
        &std::fs::canonicalize(&target)
            .map_err(|e| CoreError::InvalidInput(format!("cwd invalid: {e}")))?,
    );
    let inside = if cfg!(windows) {
        let cs = cwd.to_string_lossy().to_ascii_lowercase();
        let rs = root.to_string_lossy().to_ascii_lowercase();
        cs == rs || cs.starts_with(&format!("{rs}\\")) || cs.starts_with(&format!("{rs}/"))
    } else {
        cwd.starts_with(&root)
    };
    if !unrestricted && !inside {
        return Err(CoreError::Denied(
            "auto mode: cwd must be inside the workspace".into(),
        ));
    }
    if !cwd.is_dir() {
        return Err(CoreError::InvalidInput("cwd must be a directory".into()));
    }
    let timeout_secs = timeout.unwrap_or(600);
    if !(1..=7200).contains(&timeout_secs) {
        return Err(CoreError::InvalidInput("timeout must be 1-7200 seconds".into()));
    }
    Ok(ValidatedShellRequest {
        command: command.to_string(),
        cwd,
        timeout: timeout_secs,
        workspace: None,
    })
}

pub fn matches_shell_rule(rule: &ShellRule, command: &str, cwd: &Path) -> bool {
    if rule.command != command {
        return false;
    }
    let clean = strip_verbatim_prefix(cwd);
    if cfg!(windows) {
        rule.cwd.eq_ignore_ascii_case(&clean.to_string_lossy())
            || rule.cwd.eq_ignore_ascii_case(&cwd.to_string_lossy())
    } else {
        rule.cwd == clean.to_string_lossy()
    }
}

pub fn shell_mode(policy: &ShellPolicyConfig, admin: bool) -> &'static str {
    if !policy.enabled {
        "disabled"
    } else if admin && policy.yolo {
        "yolo"
    } else {
        "auto"
    }
}

pub fn new_shell_pending(req: &ValidatedShellRequest) -> ShellPendingItem {
    ShellPendingItem {
        id: Uuid::new_v4().to_string(),
        at: now_ms(),
        command: req.command.clone(),
        cwd: req.cwd.to_string_lossy().to_string(),
        timeout: req.timeout,
        workspace: req.workspace.clone(),
    }
}

pub fn new_manage_pending(
    action: String,
    name: Option<String>,
    path: Option<String>,
    lines: Vec<String>,
    presets: Vec<String>,
) -> ManagePendingItem {
    ManagePendingItem {
        id: Uuid::new_v4().to_string(),
        at: now_ms(),
        action,
        name,
        path,
        lines,
        presets,
    }
}

/// Tracks temporarily approved folders for `daumhost ls` (10-minute TTL).
#[derive(Debug, Default)]
pub struct OpenedFolders {
    entries: Mutex<Vec<(Option<PathBuf>, Instant)>>,
}

impl OpenedFolders {
    pub const TTL: Duration = Duration::from_secs(10 * 60);

    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow(&self, path: Option<PathBuf>) {
        if let Ok(mut list) = self.entries.lock() {
            let now = Instant::now();
            list.retain(|(_, until)| *until > now);
            list.push((path, now + Self::TTL));
        }
    }

    pub fn is_open(&self, path: Option<&Path>) -> bool {
        let Ok(mut list) = self.entries.lock() else {
            return false;
        };
        let now = Instant::now();
        list.retain(|(_, until)| *until > now);
        list.iter().any(|(opened, _)| match (opened, path) {
            (None, None) => true,
            (Some(root), Some(p)) => p == root || p.starts_with(root),
            _ => false,
        })
    }

    pub fn clear(&self) {
        if let Ok(mut list) = self.entries.lock() {
            list.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_approval_queue_decide_and_cancel() {
        let q: Arc<ApprovalQueue<String, String>> =
            Arc::new(ApprovalQueue::new(8, Duration::from_secs(5)));
        let (_tx, rx) = watch::channel(false);
        let q2 = q.clone();
        let handle = tokio::spawn(async move { q2.ask("req-1".into(), "cmd".into(), rx).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(q.head().as_deref(), Some("cmd"));
        q.decide("req-1", "once".into()).unwrap();
        let res = handle.await.unwrap().unwrap();
        assert_eq!(res.as_deref(), Some("once"));
    }
}
