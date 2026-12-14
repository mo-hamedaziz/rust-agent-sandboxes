//! The sandbox tools: bash, read, write, edit, glob, grep. Every result is plain text for the model.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use globset::{Glob, GlobMatcher};
use regex::RegexBuilder;
use sandbox_protocol::{
    BASH_DEFAULT_TIMEOUT_SECS, BASH_MAX_TIMEOUT_SECS, BashInput, EditInput, GlobInput, GrepInput,
    PackInput, Packed, ReadInput, Tool, ToolCall, ToolResult, UnpackInput, WriteInput, archive,
    decode_archive, encode_archive,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use walkdir::WalkDir;

use crate::workspace::Workspace;

/// Bytes kept from each of stdout and stderr.
const OUTPUT_CAP: usize = 32 * 1024;
/// Largest file `read`, `edit` and `grep` will open.
const FILE_CAP: u64 = 1024 * 1024;
const READ_DEFAULT_LINES: usize = 2000;
const GLOB_MAX_RESULTS: usize = 1000;
const GREP_MAX_MATCHES: usize = 200;
const GREP_MAX_LINE: usize = 500;
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

type ToolOutcome = Result<String, String>;

pub async fn run(ws: &Workspace, call: ToolCall) -> ToolResult {
    let outcome = match call.call {
        Tool::Bash(input) => bash(ws, input).await,
        Tool::Read(input) => read(ws, input).await,
        Tool::Write(input) => write(ws, input).await,
        Tool::Edit(input) => edit(ws, input).await,
        Tool::Glob(input) => {
            let ws = ws.clone();
            blocking(move || glob(&ws, input)).await
        }
        Tool::Grep(input) => {
            let ws = ws.clone();
            blocking(move || grep(&ws, input)).await
        }
        Tool::WorkspaceUnpack(input) => {
            let ws = ws.clone();
            blocking(move || workspace_unpack(&ws, input)).await
        }
        Tool::WorkspacePack(input) => {
            let ws = ws.clone();
            blocking(move || workspace_pack(&ws, input)).await
        }
    };
    match outcome {
        Ok(content) => ToolResult::ok(call.id, content),
        Err(content) => ToolResult::error(call.id, content),
    }
}

// ---------------------------------------------------------------------------------------------
// workspace archives (step 13): internal, sent by the dispatcher for a push or a pull

fn workspace_unpack(ws: &Workspace, input: UnpackInput) -> ToolOutcome {
    let bytes = decode_archive(&input.archive)?;
    let report = archive::unpack(&bytes, ws.root())?;
    Ok(format!("unpacked {report}"))
}

fn workspace_pack(ws: &Workspace, input: PackInput) -> ToolOutcome {
    let (bytes, report) = archive::pack(ws.root(), &input.exclude)?;
    let packed = Packed {
        archive: encode_archive(&bytes),
        summary: format!("packed {report}"),
    };
    serde_json::to_string(&packed).map_err(|e| e.to_string())
}

async fn blocking(f: impl FnOnce() -> ToolOutcome + Send + 'static) -> ToolOutcome {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(format!("tool panicked: {e}")))
}

// ---------------------------------------------------------------------------------------------
// bash

/// The proxy variables commands see (ADR-0034). Both spellings: curl reads only the lowercase
/// `http_proxy`, other tools the uppercase ones. Loopback stays direct.
fn proxy_env(proxy: Option<&str>) -> Vec<(&'static str, String)> {
    let Some(proxy) = proxy else {
        return Vec::new();
    };
    let mut env = Vec::new();
    for name in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
        env.push((name, proxy.to_string()));
    }
    for name in ["no_proxy", "NO_PROXY"] {
        env.push((name, "localhost,127.0.0.1".to_string()));
    }
    env
}

async fn bash(ws: &Workspace, input: BashInput) -> ToolOutcome {
    let timeout_secs = input.timeout_secs.unwrap_or(BASH_DEFAULT_TIMEOUT_SECS);
    if timeout_secs == 0 || timeout_secs > BASH_MAX_TIMEOUT_SECS {
        return Err(format!(
            "timeout_secs must be between 1 and {BASH_MAX_TIMEOUT_SECS}"
        ));
    }

    let limits = ws.process_limits();
    let mut cmd = tokio::process::Command::new("bash");
    if let Some(max) = limits.max_procs {
        // SAFETY: the closure only calls setrlimit, which is async-signal-safe.
        unsafe {
            cmd.pre_exec(move || crate::limits::set_nproc(max));
        }
    }
    let mut child = cmd
        .arg("-c")
        .arg(&input.command)
        .current_dir(ws.root())
        .env_clear()
        .env("PATH", PATH)
        .env("HOME", ws.root())
        .env("LANG", "C.UTF-8")
        .envs(proxy_env(ws.proxy()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so the whole tree can be killed on timeout and afterwards.
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start bash: {e}"))?;
    let pgid = child.id().map(|id| id as libc::pid_t);

    let stdout = tokio::spawn(capped(child.stdout.take().expect("piped")));
    let stderr = tokio::spawn(capped(child.stderr.take().expect("piped")));

    let status = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()).await;
    // Kill whatever is left in the group (background jobs, or everything on timeout). Leftovers
    // would otherwise keep the pipes open and outlive the call.
    if let Some(pgid) = pgid {
        // SAFETY: plain syscall; ESRCH (group already gone) is fine.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    // Processes that left the group (setsid) would keep counting against the process limit.
    if limits.sweep_after_command {
        let n = crate::limits::sweep_own_processes();
        if n > 0 {
            tracing::info!(killed = n, "swept processes left behind by the command");
        }
    }
    let (stdout, stdout_cut) = stdout.await.unwrap_or_default();
    let (stderr, stderr_cut) = stderr.await.unwrap_or_default();

    let mut out = String::new();
    let timed_out = match status {
        Ok(Ok(status)) => {
            match status.code() {
                Some(code) => out.push_str(&format!("exit code: {code}\n")),
                None => out.push_str("exit code: none (killed by a signal)\n"),
            }
            false
        }
        Ok(Err(e)) => return Err(format!("waiting for bash failed: {e}")),
        Err(_) => {
            let _ = child.wait().await;
            out.push_str(&format!(
                "timed out after {timeout_secs}s; the command and its children were killed\n"
            ));
            true
        }
    };
    section(&mut out, "stdout", &stdout, stdout_cut);
    section(&mut out, "stderr", &stderr, stderr_cut);
    if let Some(max) = limits.max_procs
        && stderr.contains("Resource temporarily unavailable")
    {
        out.push_str(&format!(
            "[the sandbox allows {max} processes at a time; the command hit that limit]\n"
        ));
    }
    if timed_out { Err(out) } else { Ok(out) }
}

/// Read a stream to the end, keeping at most [`OUTPUT_CAP`] bytes. Returns the kept text and the
/// number of bytes dropped.
async fn capped(mut stream: impl AsyncRead + Unpin) -> (String, usize) {
    let mut kept = Vec::new();
    let mut dropped = 0;
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = OUTPUT_CAP.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                dropped += n.saturating_sub(room);
            }
        }
    }
    (String::from_utf8_lossy(&kept).into_owned(), dropped)
}

fn section(out: &mut String, name: &str, text: &str, dropped: usize) {
    if text.is_empty() && dropped == 0 {
        return;
    }
    out.push_str(&format!("--- {name} ---\n{text}"));
    if !text.ends_with('\n') {
        out.push('\n');
    }
    if dropped > 0 {
        out.push_str(&format!("[{dropped} more bytes of {name} truncated]\n"));
    }
}

// ---------------------------------------------------------------------------------------------
// read, write, edit

async fn read_text(ws: &Workspace, path: &Path) -> Result<String, String> {
    let shown = ws.display(path);
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown}: not a regular file"));
    }
    if meta.len() > FILE_CAP {
        return Err(format!(
            "{shown}: {} bytes, larger than the {FILE_CAP}-byte limit; use bash (head, sed -n)",
            meta.len()
        ));
    }
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|e| format!("{shown}: {e}"))?;
    String::from_utf8(bytes).map_err(|_| format!("{shown}: not UTF-8 text"))
}

async fn read(ws: &Workspace, input: ReadInput) -> ToolOutcome {
    let path = ws.resolve(&input.path)?;
    let text = read_text(ws, &path).await?;
    let offset = input.offset.unwrap_or(1).max(1);
    let limit = input.limit.unwrap_or(READ_DEFAULT_LINES).max(1);
    let total = text.lines().count();
    if total == 0 {
        return Ok(format!("{} is empty", ws.display(&path)));
    }
    if offset > total {
        return Err(format!(
            "{}: offset {offset} is past the end ({total} lines)",
            ws.display(&path)
        ));
    }
    let last = (offset - 1 + limit).min(total);
    // The whole file: return it byte for byte (trailing newline or not), so that writing back what
    // was read changes nothing.
    if offset == 1 && last == total && !input.line_numbers {
        return Ok(text);
    }
    let mut out = String::new();
    for (n, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        if input.line_numbers {
            out.push_str(&format!("{:>6}\t", n + 1));
        }
        out.push_str(line);
        out.push('\n');
    }
    if last < total {
        out.push_str(&format!(
            "[lines {offset}-{last} of {total}; use offset to read more]\n"
        ));
    }
    Ok(out)
}

async fn write(ws: &Workspace, input: WriteInput) -> ToolOutcome {
    let path = ws.resolve(&input.path)?;
    let shown = ws.display(&path);
    if path == ws.root() {
        return Err("cannot write to the workspace directory itself".into());
    }
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("{shown}: {e}"))?;
    }
    tokio::fs::write(&path, &input.content)
        .await
        .map_err(|e| format!("{shown}: {e}"))?;
    Ok(format!("wrote {} bytes to {shown}", input.content.len()))
}

async fn edit(ws: &Workspace, input: EditInput) -> ToolOutcome {
    if input.old_string.is_empty() {
        return Err("old_string is empty".into());
    }
    if input.old_string == input.new_string {
        return Err("old_string and new_string are the same".into());
    }
    let path = ws.resolve(&input.path)?;
    let shown = ws.display(&path);
    let text = read_text(ws, &path).await?;
    let count = text.matches(&input.old_string).count();
    let updated = match (count, input.replace_all) {
        (0, _) => return Err(format!("{shown}: old_string not found")),
        (1, _) | (_, true) => text.replace(&input.old_string, &input.new_string),
        (n, false) => {
            return Err(format!(
                "{shown}: old_string found {n} times; add context to make it unique or set replace_all"
            ));
        }
    };
    tokio::fs::write(&path, updated)
        .await
        .map_err(|e| format!("{shown}: {e}"))?;
    Ok(format!("replaced {count} occurrence(s) in {shown}"))
}

// ---------------------------------------------------------------------------------------------
// glob, grep

fn matcher(pattern: &str) -> Result<GlobMatcher, String> {
    Glob::new(pattern)
        .map(|g| g.compile_matcher())
        .map_err(|e| format!("bad glob {pattern:?}: {e}"))
}

fn glob(ws: &Workspace, input: GlobInput) -> ToolOutcome {
    let base = ws.resolve(input.path.as_deref().unwrap_or("."))?;
    let m = matcher(&input.pattern)?;
    let mut found = Vec::new();
    let mut more = false;
    for entry in WalkDir::new(&base)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
    {
        let rel = entry.path().strip_prefix(&base).unwrap_or(entry.path());
        if m.is_match(rel) {
            if found.len() == GLOB_MAX_RESULTS {
                more = true;
                break;
            }
            found.push(ws.display(entry.path()));
        }
    }
    if found.is_empty() {
        return Ok(format!("no paths match {:?}", input.pattern));
    }
    let mut out = found.join("\n");
    out.push('\n');
    if more {
        out.push_str(&format!("[stopped after {GLOB_MAX_RESULTS} results]\n"));
    }
    Ok(out)
}

fn grep(ws: &Workspace, input: GrepInput) -> ToolOutcome {
    let base = ws.resolve(input.path.as_deref().unwrap_or("."))?;
    let re = RegexBuilder::new(&input.pattern)
        .case_insensitive(input.case_insensitive)
        .build()
        .map_err(|e| format!("bad regex: {e}"))?;
    let filter = input.glob.as_deref().map(matcher).transpose()?;

    let mut out = String::new();
    let mut matches = 0;
    'files: for entry in WalkDir::new(&base)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry.path().strip_prefix(&base).unwrap_or(entry.path());
        if let Some(f) = &filter
            && !f.is_match(rel)
            && !entry.path().file_name().is_some_and(|n| f.is_match(n))
        {
            continue;
        }
        if entry.metadata().map(|m| m.len() > FILE_CAP).unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        }; // binary or unreadable
        for (n, line) in text.lines().enumerate() {
            if re.is_match(line) {
                if matches == GREP_MAX_MATCHES {
                    out.push_str(&format!("[stopped after {GREP_MAX_MATCHES} matches]\n"));
                    break 'files;
                }
                let line: String = line.chars().take(GREP_MAX_LINE).collect();
                out.push_str(&format!("{}:{}:{line}\n", ws.display(entry.path()), n + 1));
                matches += 1;
            }
        }
    }
    if matches == 0 {
        return Ok(format!("no matches for {:?}", input.pattern));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn call(ws: &Workspace, name: &str, input: serde_json::Value) -> ToolResult {
        let tool = Tool::from_name_and_input(name, input).unwrap();
        run(
            ws,
            ToolCall {
                id: "t".into(),
                call: tool,
            },
        )
        .await
    }

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        (dir, ws)
    }

    #[tokio::test]
    async fn bash_runs_in_the_workspace_with_exit_code() {
        let (_d, ws) = ws();
        let r = call(
            &ws,
            "bash",
            json!({"command": "pwd; echo oops >&2; exit 3"}),
        )
        .await;
        assert!(!r.is_error, "{}", r.content);
        assert!(r.content.starts_with("exit code: 3\n"), "{}", r.content);
        assert!(r.content.contains(&ws.root().display().to_string()));
        assert!(r.content.contains("--- stderr ---\noops"));
    }

    #[tokio::test]
    async fn commands_get_the_egress_proxy_and_nothing_else_from_the_environment() {
        let (_d, ws) = ws();
        let show = json!({"command": "env | grep -i proxy | sort; echo end"});
        let r = call(&ws, "bash", show.clone()).await;
        assert!(
            r.content.ends_with("--- stdout ---\nend\n")
                || r.content.ends_with("--- stdout ---\nend"),
            "no proxy configured: no variables: {}",
            r.content
        );
        let ws = ws.with_proxy(Some("http://127.0.0.1:3128".into()));
        let r = call(&ws, "bash", show).await;
        for var in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY"] {
            assert!(
                r.content.contains(&format!("{var}=http://127.0.0.1:3128")),
                "{var}: {}",
                r.content
            );
        }
        assert!(
            r.content.contains("no_proxy=localhost,127.0.0.1"),
            "{}",
            r.content
        );
    }

    #[tokio::test]
    async fn bash_timeout_kills_the_tree() {
        let (_d, ws) = ws();
        let start = std::time::Instant::now();
        let r = call(
            &ws,
            "bash",
            json!({"command": "sleep 30 & sleep 30", "timeout_secs": 1}),
        )
        .await;
        assert!(r.is_error);
        assert!(r.content.contains("timed out after 1s"), "{}", r.content);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn bash_background_jobs_do_not_hold_the_call() {
        let (_d, ws) = ws();
        let start = std::time::Instant::now();
        let r = call(&ws, "bash", json!({"command": "sleep 30 & echo started"})).await;
        assert!(!r.is_error);
        assert!(r.content.contains("started"));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn bash_runs_under_the_process_limit() {
        let (_d, ws) = ws();
        let ws = ws.with_process_limits(crate::limits::ProcessLimits {
            max_procs: Some(300),
            sweep_after_command: false,
        });
        // `ulimit` is a builtin: no fork, so this works even if the user already has more
        // processes than the limit on the test machine.
        let r = call(&ws, "bash", json!({"command": "ulimit -u; ulimit -H -u"})).await;
        assert_eq!(
            r.content, "exit code: 0\n--- stdout ---\n300\n300\n",
            "{}",
            r.content
        );
    }

    #[tokio::test]
    async fn bash_output_is_capped() {
        let (_d, ws) = ws();
        let r = call(
            &ws,
            "bash",
            json!({"command": "head -c 100000 /dev/zero | tr '\\0' a"}),
        )
        .await;
        assert!(
            r.content.contains("more bytes of stdout truncated"),
            "{}",
            &r.content[r.content.len() - 100..]
        );
        assert!(r.content.len() < OUTPUT_CAP + 200);
    }

    #[tokio::test]
    async fn write_read_edit_round_trip() {
        let (_d, ws) = ws();
        let r = call(
            &ws,
            "write",
            json!({"path": "src/a.txt", "content": "one\ntwo\ntwo\n"}),
        )
        .await;
        assert_eq!(r.content, "wrote 12 bytes to src/a.txt");
        let r = call(
            &ws,
            "read",
            json!({"path": "/workspace/src/a.txt", "offset": 2, "limit": 1}),
        )
        .await;
        assert_eq!(
            r.content,
            "two\n[lines 2-2 of 3; use offset to read more]\n"
        );
        // Line numbers only on request.
        let r = call(
            &ws,
            "read",
            json!({"path": "src/a.txt", "offset": 2, "limit": 1, "line_numbers": true}),
        )
        .await;
        assert_eq!(
            r.content,
            "     2\ttwo\n[lines 2-2 of 3; use offset to read more]\n"
        );
        // A whole file comes back exactly as stored, so writing it back changes nothing.
        let r = call(&ws, "read", json!({"path": "src/a.txt"})).await;
        assert_eq!(r.content, "one\ntwo\ntwo\n");
        call(
            &ws,
            "write",
            json!({"path": "src/b.txt", "content": "no newline"}),
        )
        .await;
        let r = call(&ws, "read", json!({"path": "src/b.txt"})).await;
        assert_eq!(r.content, "no newline");
        let r = call(
            &ws,
            "edit",
            json!({"path": "src/a.txt", "old_string": "two", "new_string": "2"}),
        )
        .await;
        assert!(
            r.is_error && r.content.contains("found 2 times"),
            "{}",
            r.content
        );
        let r = call(
            &ws,
            "edit",
            json!({"path": "src/a.txt", "old_string": "one", "new_string": "1"}),
        )
        .await;
        assert!(!r.is_error, "{}", r.content);
        let r = call(&ws, "edit", json!({"path": "src/a.txt", "old_string": "two", "new_string": "2", "replace_all": true})).await;
        assert_eq!(r.content, "replaced 2 occurrence(s) in src/a.txt");
        assert_eq!(
            std::fs::read_to_string(ws.root().join("src/a.txt")).unwrap(),
            "1\n2\n2\n"
        );
    }

    #[tokio::test]
    async fn file_tools_stay_in_the_workspace() {
        let (_d, ws) = ws();
        for (tool, input) in [
            ("read", json!({"path": "/etc/passwd"})),
            ("write", json!({"path": "../escape.txt", "content": "x"})),
            ("glob", json!({"pattern": "*", "path": "/"})),
            ("grep", json!({"pattern": "root", "path": "/etc"})),
        ] {
            let r = call(&ws, tool, input).await;
            assert!(
                r.is_error && r.content.contains("outside the workspace"),
                "{tool}: {}",
                r.content
            );
        }
    }

    #[tokio::test]
    async fn glob_and_grep() {
        let (_d, ws) = ws();
        std::fs::create_dir_all(ws.root().join("src/nested")).unwrap();
        std::fs::write(
            ws.root().join("src/main.rs"),
            "fn main() {\n    println!(\"Hello\");\n}\n",
        )
        .unwrap();
        std::fs::write(ws.root().join("src/nested/lib.rs"), "// hello again\n").unwrap();
        std::fs::write(ws.root().join("notes.md"), "hello\n").unwrap();

        let r = call(&ws, "glob", json!({"pattern": "**/*.rs"})).await;
        assert_eq!(r.content, "src/main.rs\nsrc/nested/lib.rs\n");
        let r = call(
            &ws,
            "grep",
            json!({"pattern": "hello", "glob": "*.rs", "case_insensitive": true}),
        )
        .await;
        assert_eq!(
            r.content,
            "src/main.rs:2:    println!(\"Hello\");\nsrc/nested/lib.rs:1:// hello again\n"
        );
        let r = call(&ws, "grep", json!({"pattern": "nothing-here"})).await;
        assert!(!r.is_error && r.content.starts_with("no matches"));
    }
}
