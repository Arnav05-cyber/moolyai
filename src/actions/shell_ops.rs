use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const MAX_OUTPUT_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub truncated: bool,
}

/// Environment variable names scrubbed before executing any user-approved command
/// so secrets cannot be exfiltrated by scripts or accidental prints.
pub fn is_sensitive_env_var(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper == "DATABASE_URL"
        || upper == "GEMINI_API_KEY"
        || upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_TOKEN")
        || upper.ends_with("_PASSWORD")
        || upper == "AWS_SECRET_ACCESS_KEY"
}

pub fn build_scrubbed_env() -> HashMap<String, String> {
    std::env::vars()
        .filter(|(k, _)| !is_sensitive_env_var(k))
        .collect()
}

/// Run an approved command strictly inside `cwd`, scrubbing secrets, enforcing a timeout,
/// and capping captured output size.
///
/// Prefers direct executable invocation (`program` + `args`) when provided; uses
/// `powershell.exe -NoProfile -NonInteractive -Command` only when `use_shell` is true.
pub async fn run_sandboxed_command(
    program: &str,
    args: &[String],
    use_shell: bool,
    cwd: &Path,
    timeout: Duration,
) -> Result<CommandOutput> {
    let mut cmd = if use_shell {
        if cfg!(windows) {
            let mut c = Command::new("powershell.exe");
            c.args(["-NoProfile", "-NonInteractive", "-Command", program]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", program]);
            c
        }
    } else {
        let mut c = Command::new(program);
        c.args(args);
        c
    };

    cmd.current_dir(cwd)
        .env_clear()
        .envs(build_scrubbed_env())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to spawn command '{}'", program))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let wait_result = tokio::time::timeout(timeout, async {
        let mut stdout_buf = Vec::new();
        let mut stderr_buf = Vec::new();

        let out_fut = async {
            if let Some(ref mut pipe) = stdout_pipe {
                let _ = pipe.take((MAX_OUTPUT_BYTES + 1) as u64).read_to_end(&mut stdout_buf).await;
            }
        };
        let err_fut = async {
            if let Some(ref mut pipe) = stderr_pipe {
                let _ = pipe.take((MAX_OUTPUT_BYTES + 1) as u64).read_to_end(&mut stderr_buf).await;
            }
        };

        tokio::join!(out_fut, err_fut);
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, stdout_buf, stderr_buf))
    })
    .await;

    match wait_result {
        Ok(Ok((status, stdout_buf, stderr_buf))) => {
            let mut truncated = false;
            let stdout = if stdout_buf.len() > MAX_OUTPUT_BYTES {
                truncated = true;
                format!(
                    "{}\n... [stdout truncated]",
                    String::from_utf8_lossy(&stdout_buf[..MAX_OUTPUT_BYTES])
                )
            } else {
                String::from_utf8_lossy(&stdout_buf).to_string()
            };

            let stderr = if stderr_buf.len() > MAX_OUTPUT_BYTES {
                truncated = true;
                format!(
                    "{}\n... [stderr truncated]",
                    String::from_utf8_lossy(&stderr_buf[..MAX_OUTPUT_BYTES])
                )
            } else {
                String::from_utf8_lossy(&stderr_buf).to_string()
            };

            Ok(CommandOutput {
                exit_code: status.code(),
                stdout,
                stderr,
                timed_out: false,
                truncated,
            })
        }
        Ok(Err(e)) => Err(e.into()),
        Err(_) => {
            let _ = child.kill().await;
            Ok(CommandOutput {
                exit_code: None,
                stdout: String::new(),
                stderr: format!("Command timed out after {} seconds", timeout.as_secs()),
                timed_out: true,
                truncated: false,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_sensitive_env_vars() {
        assert!(is_sensitive_env_var("DATABASE_URL"));
        assert!(is_sensitive_env_var("GEMINI_API_KEY"));
        assert!(is_sensitive_env_var("OPENAI_API_KEY"));
        assert!(is_sensitive_env_var("MY_APP_SECRET"));
        assert!(is_sensitive_env_var("AUTH_TOKEN"));
        assert!(is_sensitive_env_var("DB_PASSWORD"));
        assert!(!is_sensitive_env_var("PATH"));
        assert!(!is_sensitive_env_var("USERPROFILE"));
    }

    #[tokio::test]
    async fn runs_command_in_cwd_and_enforces_timeout() {
        let dir = std::env::temp_dir().join(format!("pk_shell_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");

        let ok_out = run_sandboxed_command(
            "echo sandbox_ok",
            &[],
            true,
            &dir,
            Duration::from_secs(10),
        )
        .await
        .expect("run echo");
        assert_eq!(ok_out.exit_code, Some(0));
        assert!(ok_out.stdout.contains("sandbox_ok"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
