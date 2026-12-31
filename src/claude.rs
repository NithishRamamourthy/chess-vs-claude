//! Talking to Claude through the `claude` command-line tool (Claude Code).
//!
//! The prompt is written to the CLI's stdin and the answer is read from stdout:
//! `claude -p [--model <model>] --tools "" --strict-mcp-config`, with extra environment variables such as
//! `CLAUDE_CODE_EFFORT_LEVEL` to set how much Claude thinks before answering.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Settings for one call to the CLI.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// `--model` value; empty means the CLI's own default.
    pub model: String,
    /// Extra environment variables, e.g. `CLAUDE_CODE_EFFORT_LEVEL`.
    pub envs: Vec<(String, String)>,
    /// How long to wait for an answer before giving up.
    pub timeout: Duration,
}

/// Returned by [`ask`] when the request was cancelled by the user.
pub const CANCELLED: &str = "cancelled";

/// Start of the error text when the CLI exits with an error status.
pub const EXITED: &str = "claude exited with";

/// Chess needs no tools. The prompt can hold comments from a PGN file someone else wrote, and those
/// must never be able to make Claude read files or use the player's connected services.
const NO_TOOLS: [&str; 3] = ["--tools", "", "--strict-mcp-config"];

/// Locate the `claude` executable.
///
/// On Windows it can be `claude.exe` (native installer) or `claude.cmd` (npm install),
/// so every PATH directory is checked for both, plus the usual install folders.
pub fn find_claude() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    };

    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".claude").join("local"));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }

    for dir in dirs {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Kill the child and everything it started. With `claude.cmd` the real work happens in
/// a `node.exe` grandchild, which a plain `kill()` of `cmd.exe` would leave running.
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Send `prompt` to Claude and return its text reply.
/// Setting `cancel` stops the request (and the CLI process) within a fraction of a second.
pub fn ask(claude: &Path, prompt: &str, req: &Request, cancel: &AtomicBool) -> Result<String, String> {
    let mut cmd = Command::new(claude);
    cmd.arg("-p");
    for (k, v) in &req.envs {
        cmd.env(k, v);
    }
    let timeout = if req.timeout.is_zero() {
        Duration::from_secs(240)
    } else {
        req.timeout
    };
    let model = req.model.trim();
    if !model.is_empty() {
        cmd.arg("--model").arg(model);
    }
    cmd.args(NO_TOOLS);
    // Run in an empty scratch folder so Claude has no project files to look at.
    let workdir = std::env::temp_dir().join("chess-vs-claude");
    let _ = std::fs::create_dir_all(&workdir);
    cmd.current_dir(&workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", claude.display()))?;

    // One thread per pipe so neither can fill up and block the CLI.
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let err_thread = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stderr.read_to_end(&mut b);
        b
    });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = stdout.read_to_end(&mut b);
        let _ = tx.send(b);
    });
    if let Some(mut stdin) = child.stdin.take() {
        let p = prompt.to_owned();
        // Dropping stdin at the end of the thread closes the pipe so claude starts working.
        std::thread::spawn(move || {
            let _ = stdin.write_all(p.as_bytes());
        });
    }

    let started = Instant::now();
    let out = loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(b) => break b,
            Err(mpsc::RecvTimeoutError::Disconnected) => break Vec::new(),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    kill_tree(&mut child);
                    return Err(CANCELLED.into());
                }
                if started.elapsed() > timeout {
                    kill_tree(&mut child);
                    return Err(format!("claude did not answer within {} seconds.", timeout.as_secs()));
                }
            }
        }
    };
    let status = child.wait().map_err(|e| format!("claude process error: {e}"))?;
    let err = err_thread.join().unwrap_or_default();
    let out = String::from_utf8_lossy(&out).into_owned();
    let err = String::from_utf8_lossy(&err).into_owned();

    if !status.success() {
        let detail = if err.trim().is_empty() { out.trim() } else { err.trim() };
        return Err(format!("{EXITED} {status}: {detail}"));
    }
    if out.trim().is_empty() {
        return Err(format!("claude returned an empty answer. {}", err.trim()));
    }
    Ok(out)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn claude_is_started_without_tools() {
        let dir = std::env::temp_dir().join(format!("cvc-claude-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("claude");
        std::fs::write(&fake, "#!/bin/sh\ncat >/dev/null\nprintf '[%s]' \"$@\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let req = Request {
            model: "haiku".into(),
            ..Default::default()
        };
        let args = ask(&fake, "hi", &req, &AtomicBool::new(false));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(args.unwrap(), "[-p][--model][haiku][--tools][][--strict-mcp-config]");
    }
}
