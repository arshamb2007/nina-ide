use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".idea",
    ".vs",
    "dist",
    "build",
    ".nina_sessions",
];

pub fn is_ignored_dir(name: &str) -> bool {
    IGNORED_DIRS.contains(&name)
}

/// Normalize a path lexically without requiring it to exist on disk.
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

pub struct ToolEngine {
    workspace: PathBuf,
}

impl ToolEngine {
    pub fn new(workspace: PathBuf) -> Self {
        let abs = if workspace.is_absolute() {
            normalize_path(&workspace)
        } else {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            normalize_path(&cwd.join(workspace))
        };
        Self { workspace: abs }
    }

    pub fn resolve_safe_path(&self, rel: &str) -> Result<PathBuf, String> {
        let candidate = if Path::new(rel).is_absolute() {
            normalize_path(Path::new(rel))
        } else {
            normalize_path(&self.workspace.join(rel))
        };

        if !candidate.starts_with(&self.workspace) {
            return Err(format!(
                "Access denied: '{}' is outside workspace '{}'.",
                rel,
                self.workspace.display()
            ));
        }
        Ok(candidate)
    }

    pub fn requires_approval(tool_name: &str) -> bool {
        matches!(
            tool_name,
            "write_file" | "patch_file" | "delete_file" | "run_command"
        )
    }

    pub fn modifies_files(tool_name: &str) -> bool {
        matches!(tool_name, "write_file" | "patch_file" | "delete_file")
    }

    pub fn schemas() -> Vec<Value> {
        vec![
            json!({
                "type": "function",
                "function": {
                    "name": "list_directory",
                    "description": "List files and folders inside the workspace.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative directory path (default '.')" },
                            "max_depth": { "type": "integer", "description": "Max folder depth (default 3)" }
                        }
                    }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "Read a file with line numbers.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative file path" },
                            "start_line": { "type": "integer", "description": "1-based start line (default 1)" },
                            "end_line": { "type": "integer", "description": "1-based end line (default 250)" }
                        },
                        "required": ["path"]
                    }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "write_file",
                    "description": "Create or overwrite a file inside the workspace.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative file path" },
                            "content": { "type": "string", "description": "Full text content to write" }
                        },
                        "required": ["path", "content"]
                    }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "patch_file",
                    "description": "Replace an exact unique snippet inside an existing file.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative file path" },
                            "old_text": { "type": "string", "description": "Exact existing snippet to replace" },
                            "new_text": { "type": "string", "description": "Replacement snippet" }
                        },
                        "required": ["path", "old_text", "new_text"]
                    }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "delete_file",
                    "description": "Delete a file from the workspace.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string", "description": "Relative file path" }
                        },
                        "required": ["path"]
                    }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "search_in_files",
                    "description": "Search for a text query across workspace files.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Text to search for" },
                            "path": { "type": "string", "description": "Relative folder path (default '.')" },
                            "file_extension": { "type": "string", "description": "Optional extension filter like '.rs'" }
                        },
                        "required": ["query"]
                    }
                }
            }),
            json!({
                "type": "function",
                "function": {
                    "name": "run_command",
                    "description": "Execute a shell command inside the workspace (compilers, tests, git, scripts).",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "command": { "type": "string", "description": "Shell command to execute" },
                            "cwd": { "type": "string", "description": "Relative working directory (default '.')" }
                        },
                        "required": ["command"]
                    }
                }
            }),
        ]
    }

    pub fn execute(&self, name: &str, args_json: &str) -> String {
        let args: Value = match serde_json::from_str(if args_json.trim().is_empty() { "{}" } else { args_json }) {
            Ok(v) => v,
            Err(e) => return format!("Error: Invalid JSON arguments: {e}"),
        };

        match name {
            "list_directory" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let max_depth = args.get("max_depth").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
                self.list_directory(path, max_depth)
            }
            "read_file" => {
                let path = match args.get("path").and_then(|v| v.as_str()) {
                    Some(p) => p,
                    None => return "Error: Missing required argument 'path'.".into(),
                };
                let start = args.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
                let end = args.get("end_line").and_then(|v| v.as_u64()).unwrap_or(250) as usize;
                self.read_file(path, start, end)
            }
            "write_file" => {
                let path = match args.get("path").and_then(|v| v.as_str()) {
                    Some(p) => p,
                    None => return "Error: Missing 'path'.".into(),
                };
                let content = match args.get("content").and_then(|v| v.as_str()) {
                    Some(c) => c,
                    None => return "Error: Missing 'content'.".into(),
                };
                self.write_file(path, content)
            }
            "patch_file" => {
                let path = match args.get("path").and_then(|v| v.as_str()) {
                    Some(p) => p,
                    None => return "Error: Missing 'path'.".into(),
                };
                let old_text = match args.get("old_text").and_then(|v| v.as_str()) {
                    Some(s) => s,
                    None => return "Error: Missing 'old_text'.".into(),
                };
                let new_text = match args.get("new_text").and_then(|v| v.as_str()) {
                    Some(s) => s,
                    None => return "Error: Missing 'new_text'.".into(),
                };
                self.patch_file(path, old_text, new_text)
            }
            "delete_file" => {
                let path = match args.get("path").and_then(|v| v.as_str()) {
                    Some(p) => p,
                    None => return "Error: Missing 'path'.".into(),
                };
                self.delete_file(path)
            }
            "search_in_files" => {
                let query = match args.get("query").and_then(|v| v.as_str()) {
                    Some(q) => q,
                    None => return "Error: Missing 'query'.".into(),
                };
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
                let ext = args.get("file_extension").and_then(|v| v.as_str()).unwrap_or("");
                self.search_in_files(query, path, ext)
            }
            "run_command" => {
                let cmd = match args.get("command").and_then(|v| v.as_str()) {
                    Some(c) => c,
                    None => return "Error: Missing 'command'.".into(),
                };
                let cwd = args.get("cwd").and_then(|v| v.as_str()).unwrap_or(".");
                self.run_command(cmd, cwd)
            }
            other => format!("Error: Unknown tool '{other}'."),
        }
    }

    fn list_directory(&self, rel: &str, max_depth: usize) -> String {
        let root = match self.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        if !root.exists() {
            return format!("Error: Directory '{rel}' does not exist.");
        }

        let mut lines = Vec::new();
        let walker = WalkDir::new(&root)
            .max_depth(max_depth.max(1))
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                !(e.file_type().is_dir() && is_ignored_dir(&name))
            });

        for entry in walker.flatten() {
            let depth = entry.depth();
            let indent = "  ".repeat(depth);
            let rel_path = entry
                .path()
                .strip_prefix(&self.workspace)
                .unwrap_or(entry.path());
            let mut label = rel_path.to_string_lossy().replace('\\', "/");
            if label.is_empty() {
                label = ".".to_string();
            }
            if entry.file_type().is_dir() && label != "." {
                label.push('/');
            }
            lines.push(format!("{indent}{label}"));
            if lines.len() >= 300 {
                lines.push("... (truncated: too many entries)".to_string());
                break;
            }
        }

        if lines.is_empty() {
            "(empty directory)".to_string()
        } else {
            lines.join("\n")
        }
    }

    fn read_file(&self, rel: &str, start_line: usize, end_line: usize) -> String {
        let target = match self.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let content = match fs::read_to_string(&target) {
            Ok(c) => c,
            Err(e) => return format!("Error reading '{rel}': {e}"),
        };

        let all: Vec<&str> = content.lines().collect();
        let total = all.len();
        if total == 0 {
            return format!("File: {rel} (empty file)");
        }
        let start = start_line.max(1).min(total);
        let end = end_line.max(start).min(total);

        let mut out = vec![format!("File: {rel} (lines {start}-{end} of {total})")];
        for (i, line) in all[(start - 1)..end].iter().enumerate() {
            out.push(format!("{:4} | {}", start + i, line));
        }
        out.join("\n")
    }

    fn write_file(&self, rel: &str, content: &str) -> String {
        let target = match self.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        if let Some(parent) = target.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return format!("Error creating directories for '{rel}': {e}");
            }
        }
        match fs::write(&target, content) {
            Ok(_) => format!("Success: Wrote '{}' ({} bytes).", rel, content.len()),
            Err(e) => format!("Error writing '{rel}': {e}"),
        }
    }

    fn patch_file(&self, rel: &str, old_text: &str, new_text: &str) -> String {
        let target = match self.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let content = match fs::read_to_string(&target) {
            Ok(c) => c,
            Err(e) => return format!("Error reading '{rel}': {e}"),
        };
        let count = content.matches(old_text).count();
        if count == 0 {
            return format!("Error: Target snippet not found in '{rel}'.");
        }
        if count > 1 {
            return format!(
                "Error: Target snippet matched {count} times in '{rel}'. Provide more context."
            );
        }
        let updated = content.replacen(old_text, new_text, 1);
        match fs::write(&target, updated) {
            Ok(_) => format!("Success: Patched '{rel}'."),
            Err(e) => format!("Error saving patched '{rel}': {e}"),
        }
    }

    fn delete_file(&self, rel: &str) -> String {
        let target = match self.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        if !target.exists() {
            return format!("Error: File '{rel}' does not exist.");
        }
        match fs::remove_file(&target) {
            Ok(_) => format!("Success: Deleted '{rel}'."),
            Err(e) => format!("Error deleting '{rel}': {e}"),
        }
    }

    fn search_in_files(&self, query: &str, rel: &str, ext: &str) -> String {
        let root = match self.resolve_safe_path(rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let q_lower = query.to_lowercase();
        let mut matches = Vec::new();

        let walker = WalkDir::new(&root)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 {
                    return true;
                }
                let name = e.file_name().to_string_lossy();
                !(e.file_type().is_dir() && is_ignored_dir(&name))
            });

        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if !ext.is_empty() && !path.to_string_lossy().ends_with(ext) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(path) {
                for (idx, line) in text.lines().enumerate() {
                    if line.to_lowercase().contains(&q_lower) {
                        let rel_p = path
                            .strip_prefix(&self.workspace)
                            .unwrap_or(path)
                            .to_string_lossy()
                            .replace('\\', "/");
                        let trimmed: String = line.trim().chars().take(160).collect();
                        matches.push(format!("{}:{}: {}", rel_p, idx + 1, trimmed));
                        if matches.len() >= 80 {
                            matches.push("... (truncated: >80 matches)".to_string());
                            return matches.join("\n");
                        }
                    }
                }
            }
        }

        if matches.is_empty() {
            format!("No matches found for '{query}'.")
        } else {
            matches.join("\n")
        }
    }

    pub fn run_command(&self, command: &str, cwd_rel: &str) -> String {
        let work_dir = match self.resolve_safe_path(cwd_rel) {
            Ok(p) => p,
            Err(e) => return e,
        };
        if !work_dir.is_dir() {
            return format!("Error: Directory '{cwd_rel}' does not exist.");
        }

        let output = if cfg!(target_os = "windows") {
            Command::new("cmd")
                .args(["/C", command])
                .current_dir(&work_dir)
                .output()
        } else {
            Command::new("sh")
                .args(["-c", command])
                .current_dir(&work_dir)
                .output()
        };

        match output {
            Ok(out) => {
                let code = out.status.code().unwrap_or(-1);
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                let mut res = vec![format!("Exit Code: {code}")];
                if !stdout.trim().is_empty() {
                    let s: String = stdout.trim().chars().take(4000).collect();
                    res.push(format!("STDOUT:\n{s}"));
                }
                if !stderr.trim().is_empty() {
                    let s: String = stderr.trim().chars().take(4000).collect();
                    res.push(format!("STDERR:\n{s}"));
                }
                res.join("\n")
            }
            Err(e) => format!("Error executing command: {e}"),
        }
    }
}
