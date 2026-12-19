use crate::config::WorkspaceEntry;
use crate::error::{CoreError, CoreResult};
use crate::protocol::{
    BrowseReply, FolderEntry, PresetOffer, WorkspaceChangeRequest, WorkspaceOffer,
    MAX_COLLECT_BYTES,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

type SpecCacheKey = PathBuf;
type SpecCacheVal = (Option<SystemTime>, u64, WorkspaceSpec);

fn spec_cache() -> &'static Mutex<HashMap<SpecCacheKey, SpecCacheVal>> {
    static CACHE: OnceLock<Mutex<HashMap<SpecCacheKey, SpecCacheVal>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        let ca = ab[i];
        let cb = bb[j];
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let sa = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let sb = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let na = &ab[sa..i];
            let nb = &bb[sb..j];
            let ta = na.iter().position(|&c| c != b'0').map(|k| &na[k..]).unwrap_or(&[]);
            let tb = nb.iter().position(|&c| c != b'0').map(|k| &nb[k..]).unwrap_or(&[]);
            let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            let zord = na.len().cmp(&nb.len());
            if zord != std::cmp::Ordering::Equal {
                return zord;
            }
        } else {
            let ac = a[i..].chars().next().unwrap();
            let bc = b[j..].chars().next().unwrap();
            let al = ac.to_lowercase().next().unwrap_or(ac);
            let bl = bc.to_lowercase().next().unwrap_or(bc);
            let ord = al.cmp(&bl);
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            i += ac.len_utf8();
            j += bc.len_utf8();
        }
    }
    ab.len().cmp(&bb.len())
}

pub const SPEC_FILE: &str = "daumhost.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvRequired {
    Bool(bool),
    Platform(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvFieldSpec {
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub required: Option<EnvRequired>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
    #[serde(rename = "type", default)]
    pub field_type: Option<String>,
    #[serde(default)]
    pub default: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetSpec {
    #[serde(default)]
    pub description: Option<String>,
    pub command: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub upload: Vec<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub collect: Option<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceSpec {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parallel: Option<usize>,
    #[serde(default)]
    pub env: Vec<EnvFieldSpec>,
    #[serde(default)]
    pub presets: BTreeMap<String, PresetSpec>,
    #[serde(skip)]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedWorkspace {
    pub name: String,
    pub path: String,
    pub env: BTreeMap<String, String>,
    pub given: BTreeMap<String, String>,
    pub spec: WorkspaceSpec,
}

#[derive(Debug, Clone)]
pub struct WorkspaceChangePlan {
    pub list: Vec<WorkspaceEntry>,
    pub lines: Vec<String>,
    pub imported: Vec<String>,
    pub presets: Vec<String>,
    pub create: Option<String>,
}

pub fn is_valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_valid_env_key(s: &str) -> bool {
    let mut bytes = s.bytes();
    match bytes.next() {
        Some(b) if b.is_ascii_alphabetic() || b == b'_' => {}
        _ => return false,
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Converts a glob pattern (`*` and `?` within a folder, `**` across folders) into an anchored Regex.
pub fn glob_to_regex(glob: &str) -> CoreResult<Regex> {
    let chars: Vec<char> = glob.chars().collect();
    let mut re = String::from("^");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '*' && i + 1 < chars.len() && chars[i + 1] == '*' {
            re.push_str(".*");
            i += 2;
            continue;
        } else if c == '*' {
            re.push_str("[^/]*");
        } else if c == '?' {
            re.push_str("[^/]");
        } else {
            re.push_str(&regex::escape(&c.to_string()));
        }
        i += 1;
    }
    re.push('$');
    Regex::new(&re).map_err(|e| CoreError::InvalidInput(format!("invalid glob {glob}: {e}")))
}

/// Validates a relative POSIX-style path safe across Windows and Unix.
pub fn safe_rel(p: &str) -> bool {
    if p.is_empty() || p.len() >= 1024 {
        return false;
    }
    if p.chars()
        .any(|c| matches!(c, '\\' | ':' | '\0' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }
    p.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

pub fn fill_vars(text: &str, job_dir: &str, workspace_dir: &str) -> String {
    text.replace("{job}", job_dir)
        .replace("{workspace}", workspace_dir)
}

fn excluded(globs: &[String], rel: &str) -> bool {
    let filename = rel.rsplit('/').next().unwrap_or(rel);
    globs.iter().any(|g| {
        let target = if g.contains('/') { rel } else { filename };
        glob_to_regex(g).map(|r| r.is_match(target)).unwrap_or(false)
    })
}

pub fn validate_spec(spec: WorkspaceSpec) -> CoreResult<WorkspaceSpec> {
    if let Some(ref name) = spec.name {
        if !is_valid_name(name) {
            return Err(CoreError::InvalidInput(
                "name: letters, digits, \".\", \"_\" and \"-\" only".into(),
            ));
        }
    }
    if let Some(p) = spec.parallel {
        if !(1..=16).contains(&p) {
            return Err(CoreError::InvalidInput("parallel: 1-16".into()));
        }
    }
    for e in &spec.env {
        if !is_valid_env_key(&e.key) {
            return Err(CoreError::InvalidInput(format!(
                "env: a key that is not a variable's name: {}",
                e.key
            )));
        }
        if let Some(ref t) = e.field_type {
            if t != "text" && t != "switch" {
                return Err(CoreError::InvalidInput(format!(
                    "env {}: type is \"text\" or \"switch\"",
                    e.key
                )));
            }
        }
    }
    for (name, p) in &spec.presets {
        if !is_valid_name(name) {
            return Err(CoreError::InvalidInput(format!(
                "preset {name}: letters, digits, \".\", \"_\" and \"-\" only"
            )));
        }
        if p.command.is_empty() || p.command[0].is_empty() {
            return Err(CoreError::InvalidInput(format!(
                "preset {name}: command: a list of text, the program first"
            )));
        }
        let args_count = p.command.iter().filter(|s| s.as_str() == "{args}").count();
        if args_count > 1 || p.command[0] == "{args}" {
            return Err(CoreError::InvalidInput(format!(
                "preset {name}: command: \"{{args}}\" once at most, and not as the program"
            )));
        }
        for r in &p.args {
            Regex::new(r).map_err(|_| {
                CoreError::InvalidInput(format!("preset {name}: args: not a regular expression: {r}"))
            })?;
        }
        for g in &p.upload {
            let probe = g.replace('*', "x").replace('?', "x");
            if !safe_rel(&probe) {
                return Err(CoreError::InvalidInput(format!(
                    "preset {name}: upload: a list of relative globs"
                )));
            }
        }
        for k in p.env.keys() {
            if !is_valid_env_key(k) {
                return Err(CoreError::InvalidInput(format!(
                    "preset {name}: env: {{ NAME: text }}"
                )));
            }
        }
        if let Some(t) = p.timeout {
            if !(1..=86400).contains(&t) {
                return Err(CoreError::InvalidInput(format!(
                    "preset {name}: timeout: 1-86400 seconds"
                )));
            }
        }
    }
    Ok(spec)
}

pub fn read_spec(workspace_path: &Path) -> WorkspaceSpec {
    let file = workspace_path.join(SPEC_FILE);
    let Ok(meta) = fs::metadata(&file) else {
        return WorkspaceSpec::default();
    };
    let mtime = meta.modified().ok();
    let size = meta.len();
    if let Ok(cache) = spec_cache().lock() {
        if let Some((cm, cs, spec)) = cache.get(&file) {
            if *cm == mtime && *cs == size {
                return spec.clone();
            }
        }
    }
    let spec = match fs::read_to_string(&file)
        .map_err(|e| format!("{SPEC_FILE}: {e}"))
        .and_then(|s| serde_json::from_str::<WorkspaceSpec>(&s).map_err(|e| format!("{SPEC_FILE}: {e}")))
        .and_then(|spec| validate_spec(spec).map_err(|e| format!("{SPEC_FILE}: {e}")))
    {
        Ok(spec) => spec,
        Err(msg) => WorkspaceSpec {
            error: Some(msg),
            ..WorkspaceSpec::default()
        },
    };
    if let Ok(mut cache) = spec_cache().lock() {
        cache.insert(file, (mtime, size, spec.clone()));
    }
    spec
}

pub fn resolve_workspaces(list: &[WorkspaceEntry]) -> Vec<ResolvedWorkspace> {
    list.iter()
        .map(|w| {
            let path_obj = Path::new(&w.path);
            let exists = !w.path.is_empty() && path_obj.is_dir();
            let spec = if exists {
                read_spec(path_obj)
            } else {
                WorkspaceSpec {
                    error: Some("folder not found".into()),
                    ..WorkspaceSpec::default()
                }
            };
            let fallback_name = path_obj
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>();
            let name = if !w.name.is_empty() {
                w.name.clone()
            } else if let Some(ref spec_name) = spec.name {
                spec_name.clone()
            } else {
                fallback_name
            };
            let mut env = BTreeMap::new();
            for e in &spec.env {
                if let Some(ref d) = e.default {
                    env.insert(e.key.clone(), d.clone());
                }
            }
            for (k, v) in &w.env {
                if !v.is_empty() {
                    env.insert(k.clone(), v.clone());
                }
            }
            ResolvedWorkspace {
                name,
                path: w.path.clone(),
                env,
                given: w.env.clone(),
                spec,
            }
        })
        .collect()
}

pub fn current_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "android") {
        "android"
    } else {
        "linux"
    }
}

pub fn missing_env(w: &ResolvedWorkspace, platform: &str) -> Vec<String> {
    w.spec
        .env
        .iter()
        .filter(|e| {
            if e.field_type.as_deref() == Some("switch") {
                return false;
            }
            let req = match &e.required {
                Some(EnvRequired::Bool(true)) => true,
                Some(EnvRequired::Platform(p)) => p == platform,
                _ => false,
            };
            req && !w.env.contains_key(&e.key)
        })
        .map(|e| e.key.clone())
        .collect()
}

pub fn offer_workspaces(list: &[ResolvedWorkspace], platform: &str) -> Vec<WorkspaceOffer> {
    list.iter()
        .map(|w| WorkspaceOffer {
            name: w.name.clone(),
            path: w.path.clone(),
            error: w.spec.error.clone(),
            missing: missing_env(w, platform),
            parallel: w.spec.parallel.unwrap_or(1),
            presets: w
                .spec
                .presets
                .iter()
                .map(|(k, p)| {
                    (
                        k.clone(),
                        PresetOffer {
                            description: p.description.clone().unwrap_or_default(),
                            args: p.args.clone(),
                            upload: p.upload.clone(),
                            timeout: p.timeout,
                        },
                    )
                })
                .collect(),
        })
        .collect()
}

pub fn command_of(
    preset: &PresetSpec,
    args: &[String],
    job_dir: &str,
    workspace_dir: &str,
) -> CoreResult<Vec<String>> {
    if args.len() > 256 || args.iter().any(|a| a.len() > 4096 || a.contains('\0')) {
        return Err(CoreError::InvalidInput("args: a list of text".into()));
    }
    let allow: Vec<Regex> = preset
        .args
        .iter()
        .map(|r| Regex::new(&format!("^(?:{r})$")))
        .collect::<Result<_, _>>()
        .map_err(|e| CoreError::InvalidInput(format!("invalid arg regex: {e}")))?;
    for a in args {
        if !allow.iter().any(|re| re.is_match(a)) {
            return Err(CoreError::InvalidInput(format!(
                "argument not taken by the preset: {a}"
            )));
        }
    }
    let mut argv = Vec::new();
    for part in &preset.command {
        if part == "{args}" {
            argv.extend(args.iter().cloned());
        } else {
            argv.push(fill_vars(part, job_dir, workspace_dir));
        }
    }
    Ok(argv)
}

pub fn uploadable(preset: &PresetSpec, rel: &str) -> bool {
    safe_rel(rel)
        && preset
            .upload
            .iter()
            .any(|g| glob_to_regex(g).map(|r| r.is_match(rel)).unwrap_or(false))
}

fn walk_files(dir: &Path, out: &mut Vec<PathBuf>) -> CoreResult<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            walk_files(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

pub fn collect_outputs(
    preset: &PresetSpec,
    job_dir: &str,
    workspace_dir: &str,
    limit: usize,
) -> CoreResult<BTreeMap<String, Vec<u8>>> {
    let Some(ref collect_tpl) = preset.collect else {
        return Ok(BTreeMap::new());
    };
    let dir = PathBuf::from(fill_vars(collect_tpl, job_dir, workspace_dir));
    if !dir.exists() {
        return Ok(BTreeMap::new());
    }
    let mut files = Vec::new();
    walk_files(&dir, &mut files)?;
    let mut made = BTreeMap::new();
    let mut total = 0usize;
    for file in files {
        let rel = file
            .strip_prefix(&dir)
            .map_err(|e| CoreError::Internal(e.to_string()))?
            .to_string_lossy()
            .replace('\\', "/");
        if excluded(&preset.exclude, &rel) {
            continue;
        }
        let data = fs::read(&file)?;
        total += data.len();
        if total > limit {
            return Err(CoreError::InvalidInput(format!(
                "what the job made is over {} MB: not sent back",
                limit / 1024 / 1024
            )));
        }
        made.insert(rel, data);
    }
    Ok(made)
}

pub fn collect_outputs_default(
    preset: &PresetSpec,
    job_dir: &str,
    workspace_dir: &str,
) -> CoreResult<BTreeMap<String, Vec<u8>>> {
    collect_outputs(preset, job_dir, workspace_dir, MAX_COLLECT_BYTES)
}

pub fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    let pa = normalize_path(a);
    let pb = normalize_path(b);
    if cfg!(windows) {
        pa.to_string_lossy()
            .eq_ignore_ascii_case(&pb.to_string_lossy())
    } else {
        pa == pb
    }
}

pub fn within_path(path: &Path, root: &Path) -> bool {
    let p = normalize_path(path);
    let r = normalize_path(root);
    if cfg!(windows) {
        let ps = p.to_string_lossy().to_ascii_lowercase();
        let rs = r.to_string_lossy().to_ascii_lowercase();
        let rs_trimmed = rs.trim_end_matches(['\\', '/']);
        ps == rs
            || ps == rs_trimmed
            || ps.starts_with(&format!("{rs_trimmed}\\"))
            || ps.starts_with(&format!("{rs_trimmed}/"))
    } else {
        p == r || p.starts_with(&r)
    }
}

pub fn full_path(raw: &str) -> CoreResult<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput(
            "path: a full path on this machine".into(),
        ));
    }
    let adjusted = if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
    {
        format!("{trimmed}/")
    } else {
        trimmed.to_string()
    };
    let p = PathBuf::from(&adjusted);
    if !p.is_absolute() {
        return Err(CoreError::InvalidInput(
            "path: a full path on this machine".into(),
        ));
    }
    Ok(normalize_path(&p))
}

pub fn legacy_env(workspace_path: &Path) -> BTreeMap<String, String> {
    let cfg_path = workspace_path.join(".tools/remote/config.json");
    let Ok(raw) = fs::read_to_string(cfg_path) else {
        return BTreeMap::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return BTreeMap::new();
    };
    let Some(obj) = val.get("env").and_then(|v| v.as_object()) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        if is_valid_env_key(k) {
            if let Some(s) = v.as_str() {
                if !s.trim().is_empty() {
                    out.insert(k.clone(), s.trim().to_string());
                }
            }
        }
    }
    out
}

pub fn adopt_legacy_env(
    entry: &mut WorkspaceEntry,
    fallback: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut old = fallback.clone();
    for (k, v) in legacy_env(Path::new(&entry.path)) {
        old.insert(k, v);
    }
    let spec = read_spec(Path::new(&entry.path));
    let mut taken = Vec::new();
    for field in spec.env {
        if !entry.env.contains_key(&field.key) {
            if let Some(val) = old.get(&field.key) {
                if !val.trim().is_empty() {
                    entry.env.insert(field.key.clone(), val.trim().to_string());
                    taken.push(field.key);
                }
            }
        }
    }
    taken
}

fn check_folder(raw: &str, create: bool) -> CoreResult<(PathBuf, bool)> {
    let p = full_path(raw)?;
    if p.exists() {
        if !p.is_dir() {
            return Err(CoreError::InvalidInput(format!("not a folder: {}", p.display())));
        }
        return Ok((p, false));
    }
    if !create {
        return Err(CoreError::NotFound(format!(
            "folder not found on this machine: {} (to have it made, add --create)",
            p.display()
        )));
    }
    let mut up = p.clone();
    while !up.exists() {
        let Some(parent) = up.parent() else {
            return Err(CoreError::InvalidInput(format!(
                "no such drive on this machine: {}",
                up.display()
            )));
        };
        if parent == up {
            return Err(CoreError::InvalidInput(format!(
                "no such drive on this machine: {}",
                up.display()
            )));
        }
        up = parent.to_path_buf();
    }
    if !up.is_dir() {
        return Err(CoreError::InvalidInput(format!("not a folder: {}", up.display())));
    }
    Ok((p, true))
}

pub fn plan_workspace_change(
    list: &[WorkspaceEntry],
    input: &WorkspaceChangeRequest,
    fallback: &BTreeMap<String, String>,
) -> CoreResult<WorkspaceChangePlan> {
    if !matches!(input.action.as_str(), "add" | "set" | "remove") {
        return Err(CoreError::InvalidInput("action: add, set or remove".into()));
    }
    if !is_valid_name(&input.name) {
        return Err(CoreError::InvalidInput(
            "name: letters, digits, \".\", \"_\" and \"-\" only".into(),
        ));
    }
    for (k, v) in &input.env {
        if !is_valid_env_key(k) || v.len() > 4096 {
            return Err(CoreError::InvalidInput("env: { NAME: text }".into()));
        }
    }
    for k in &input.unset {
        if !is_valid_env_key(k) {
            return Err(CoreError::InvalidInput("unset: a list of names".into()));
        }
    }

    let mut after = list.to_vec();
    let resolved = resolve_workspaces(list);
    let at = resolved.iter().position(|w| w.name == input.name);
    let mut lines = Vec::new();
    let mut imported = Vec::new();
    let mut created_dir: Option<String> = None;
    let create_flag = input.create.unwrap_or(false);

    let entry_path: Option<String>;
    match input.action.as_str() {
        "add" => {
            if at.is_some() {
                return Err(CoreError::InvalidInput(format!(
                    "a workspace \"{}\" is already registered",
                    input.name
                )));
            }
            let raw_path = input
                .path
                .as_deref()
                .ok_or_else(|| CoreError::InvalidInput("path is required".into()))?;
            let (folder_path, will_create) = check_folder(raw_path, create_flag)?;
            let folder_str = folder_path.to_string_lossy().to_string();
            let mut env_map = BTreeMap::new();
            for (k, v) in &input.env {
                if !v.trim().is_empty() {
                    env_map.insert(k.clone(), v.trim().to_string());
                }
            }
            let mut entry = WorkspaceEntry {
                name: input.name.clone(),
                path: folder_str.clone(),
                env: env_map,
            };
            imported = adopt_legacy_env(&mut entry, fallback);
            if will_create {
                created_dir = Some(folder_str.clone());
            }
            lines.push(format!(
                "路径：{}{}",
                entry.path,
                if will_create { "（新建文件夹）" } else { "" }
            ));
            for (k, v) in &entry.env {
                let suffix = if imported.contains(k) {
                    "（从旧版 daumhost 的设置中导入）"
                } else {
                    ""
                };
                lines.push(format!("{k}：{v}{suffix}"));
            }
            entry_path = Some(entry.path.clone());
            after.push(entry);
        }
        "remove" => {
            let idx = at.ok_or_else(|| {
                CoreError::NotFound(format!("no workspace \"{}\" on this machine", input.name))
            })?;
            lines.push(format!("路径：{}", after[idx].path));
            after.remove(idx);
            entry_path = None;
        }
        "set" => {
            let idx = at.ok_or_else(|| {
                CoreError::NotFound(format!("no workspace \"{}\" on this machine", input.name))
            })?;
            let entry = &mut after[idx];
            if let Some(ref raw_path) = input.path {
                let (folder_path, will_create) = check_folder(raw_path, create_flag)?;
                let new_str = folder_path.to_string_lossy().to_string();
                if !same_path(&folder_path, Path::new(&entry.path)) {
                    if will_create {
                        created_dir = Some(new_str.clone());
                    }
                    lines.push(format!(
                        "路径：{} → {}{}",
                        entry.path,
                        new_str,
                        if will_create { "（新建文件夹）" } else { "" }
                    ));
                }
                entry.path = new_str;
            }
            for (k, v) in &input.env {
                let was = entry.env.get(k).cloned();
                let now = v.trim().to_string();
                if was.as_deref().unwrap_or("") == now {
                    continue;
                }
                lines.push(format!(
                    "{k}：{} → {}",
                    was.as_deref().unwrap_or("（未设置）"),
                    if now.is_empty() { "（清除）" } else { &now }
                ));
                if now.is_empty() {
                    entry.env.remove(k);
                } else {
                    entry.env.insert(k.clone(), now);
                }
            }
            for k in &input.unset {
                if let Some(was) = entry.env.remove(k) {
                    lines.push(format!("{k}：{was} → （清除）"));
                }
            }
            if lines.is_empty() {
                return Err(CoreError::InvalidInput(
                    "nothing to change: the workspace already has these settings".into(),
                ));
            }
            entry_path = Some(entry.path.clone());
        }
        _ => unreachable!(),
    }

    let mut seen = BTreeSet::new();
    for w in resolve_workspaces(&after) {
        if !seen.insert(w.name.clone()) {
            return Err(CoreError::InvalidInput(format!(
                "two workspaces would be named \"{}\"",
                w.name
            )));
        }
    }

    let presets = entry_path
        .map(|p| read_spec(Path::new(&p)).presets.keys().cloned().collect())
        .unwrap_or_default();

    Ok(WorkspaceChangePlan {
        list: after,
        lines,
        imported,
        presets,
        create: created_dir,
    })
}

pub fn list_drives() -> Vec<String> {
    if cfg!(target_os = "windows") {
        (b'A'..=b'Z')
            .map(|c| format!("{}:\\", c as char))
            .filter(|d| Path::new(d).exists())
            .collect()
    } else {
        vec!["/".to_string()]
    }
}

pub fn list_folder(path: Option<&str>, max: usize) -> CoreResult<BrowseReply> {
    let Some(raw) = path else {
        let entries = list_drives()
            .into_iter()
            .map(|name| FolderEntry {
                name,
                kind: "folder".into(),
                size: None,
                modified: None,
            })
            .collect();
        return Ok(BrowseReply {
            ok: true,
            path: None,
            entries,
            more: 0,
            error: None,
        });
    };
    let p = full_path(raw)?;
    let read_dir = fs::read_dir(&p).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            CoreError::NotFound(format!("folder not found on this machine: {}", p.display()))
        }
        std::io::ErrorKind::PermissionDenied => {
            CoreError::Denied(format!("not allowed to look into: {}", p.display()))
        }
        _ => CoreError::InvalidInput(format!("{}: {e}", p.display())),
    })?;

    let mut items = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = fs::metadata(entry.path()).ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = if !is_dir {
            meta.as_ref().map(|m| m.len())
        } else {
            None
        };
        let modified = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        items.push(FolderEntry {
            name,
            kind: if is_dir { "folder" } else { "file" }.into(),
            size,
            modified,
        });
    }
    items.sort_by(|a, b| {
        if a.kind != b.kind {
            if a.kind == "folder" {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        } else {
            natural_cmp(&a.name, &b.name)
        }
    });
    let more = items.len().saturating_sub(max);
    items.truncate(max);
    Ok(BrowseReply {
        ok: true,
        path: Some(p.to_string_lossy().to_string()),
        entries: items,
        more,
        error: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_glob_and_safe_rel() {
        assert!(safe_rel("a/b/c.txt"));
        assert!(!safe_rel("../secret"));
        assert!(!safe_rel("a\\b"));
        assert!(!safe_rel("C:/foo"));

        let re = glob_to_regex("input/*").unwrap();
        assert!(re.is_match("input/a.mp4"));
        assert!(!re.is_match("input/sub/a.mp4"));

        let deep = glob_to_regex("**").unwrap();
        assert!(deep.is_match("a/b/c.mjs"));
    }

    #[test]
    fn test_command_of_validation() {
        let preset = PresetSpec {
            description: None,
            command: vec!["node".into(), "{job}/main.mjs".into(), "{args}".into()],
            cwd: None,
            env: BTreeMap::new(),
            upload: vec!["**".into()],
            args: vec!["--crf".into(), "\\d{1,2}".into()],
            collect: None,
            exclude: vec![],
            timeout: Some(60),
        };
        let argv = command_of(&preset, &["--crf".into(), "23".into()], "/jobs/1", "/ws").unwrap();
        assert_eq!(argv, vec!["node", "/jobs/1/main.mjs", "--crf", "23"]);
        assert!(command_of(&preset, &["--bad".into()], "/jobs/1", "/ws").is_err());
    }
}
