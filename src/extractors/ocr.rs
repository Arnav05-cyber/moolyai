use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use uuid::Uuid;

const DEFAULT_OCR_TIMEOUT_SECS: u64 = 30;

/// Path or executable name used to invoke Tesseract. Defaults to `tesseract`
/// on PATH; set `TESSERACT_BIN` to use a custom installation path.
pub fn tesseract_bin() -> PathBuf {
    env::var_os("TESSERACT_BIN")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("tesseract"))
}

pub fn ocr_timeout() -> Duration {
    let secs = env::var("OCR_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_OCR_TIMEOUT_SECS)
        .clamp(1, 600);
    Duration::from_secs(secs)
}

pub fn ocr_language() -> Option<String> {
    env::var("OCR_LANGUAGE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Returns true when the configured Tesseract binary can be executed. Used to
/// avoid rasterizing sparse PDF pages when OCR is unavailable.
pub fn is_available() -> bool {
    is_available_with_bin(&tesseract_bin())
}

fn is_available_with_bin(bin: &Path) -> bool {
    match Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) => status.success(),
        Err(e) => {
            debug!(bin = %bin.display(), error = %e, "Tesseract OCR is unavailable");
            false
        }
    }
}

/// OCR an encoded image (PNG, JPEG, TIFF, etc.) with the configured Tesseract
/// binary. Returns trimmed text, or `None` when Tesseract is missing, fails,
/// times out, or produces no text.
pub fn ocr_image_bytes(bytes: &[u8], extension: &str) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    run_tesseract_with_bin(
        &tesseract_bin(),
        bytes,
        extension,
        ocr_timeout(),
        ocr_language().as_deref(),
    )
}

fn sanitize_extension(extension: &str) -> String {
    let extension: String = extension
        .trim_start_matches('.')
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if extension.is_empty() {
        "img".to_string()
    } else {
        extension
    }
}

fn run_tesseract_with_bin(
    bin: &Path,
    bytes: &[u8],
    extension: &str,
    timeout: Duration,
    language: Option<&str>,
) -> Option<String> {
    let temp_dir = env::temp_dir();
    let input_path = temp_dir.join(format!(
        "folio_ocr_{}.{}",
        Uuid::new_v4(),
        sanitize_extension(extension)
    ));
    if fs::write(&input_path, bytes).is_err() {
        return None;
    }

    let result = run_tesseract_command(bin, &input_path, timeout, language);
    let _ = fs::remove_file(&input_path);
    result
}

fn run_tesseract_command(
    bin: &Path,
    input: &Path,
    timeout: Duration,
    language: Option<&str>,
) -> Option<String> {
    let temp_dir = env::temp_dir();
    let stdout_path = temp_dir.join(format!("folio_ocr_out_{}.txt", Uuid::new_v4()));
    let stderr_path = temp_dir.join(format!("folio_ocr_err_{}.txt", Uuid::new_v4()));

    let stdout_file = match File::create(&stdout_path) {
        Ok(file) => file,
        Err(_) => return None,
    };
    let stderr_file = match File::create(&stderr_path) {
        Ok(file) => file,
        Err(_) => {
            let _ = fs::remove_file(&stdout_path);
            return None;
        }
    };

    let mut command = Command::new(bin);
    command
        .arg(input)
        .arg("stdout")
        .arg("--psm")
        .arg("3");
    if let Some(language) = language {
        command.arg("-l").arg(language);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            debug!(bin = %bin.display(), error = %e, "Tesseract OCR is unavailable");
            let _ = fs::remove_file(&stdout_path);
            let _ = fs::remove_file(&stderr_path);
            return None;
        }
    };

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    warn!(
                        bin = %bin.display(),
                        timeout_secs = timeout.as_secs(),
                        "Tesseract OCR timed out"
                    );
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                warn!(bin = %bin.display(), error = %e, "Failed waiting for Tesseract OCR");
                break None;
            }
        }
    };

    let stderr_text = fs::read_to_string(&stderr_path).unwrap_or_default();
    let result = match status {
        Some(status) if status.success() => {
            let text = fs::read_to_string(&stdout_path).unwrap_or_default();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(status) => {
            let snippet = stderr_text.trim();
            if snippet.is_empty() {
                warn!(bin = %bin.display(), status = ?status.code(), "Tesseract OCR failed");
            } else {
                warn!(
                    bin = %bin.display(),
                    status = ?status.code(),
                    stderr = %snippet.chars().take(300).collect::<String>(),
                    "Tesseract OCR failed"
                );
            }
            None
        }
        None => None,
    };

    let _ = fs::remove_file(&stdout_path);
    let _ = fs::remove_file(&stderr_path);
    result
}

pub(crate) fn env_bool(name: &str, default: bool) -> bool {
    match env::var(name) {
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => true,
            "0" | "false" | "no" | "off" => false,
            _ => default,
        },
        Err(_) => default,
    }
}

pub(crate) fn env_parsed<T: std::str::FromStr>(name: &str, default: T) -> T {
    env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<T>().ok())
        .unwrap_or(default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn missing_tesseract_binary_returns_none() {
        assert!(!is_available_with_bin(Path::new(
            "folio_missing_tesseract_binary_xyz"
        )));
        let result = run_tesseract_with_bin(
            Path::new("folio_missing_tesseract_binary_xyz"),
            b"not an image",
            "png",
            Duration::from_secs(1),
            None,
        );
        assert_eq!(result, None);
    }

    #[test]
    fn sanitizes_extension_and_defaults_blank_extensions() {
        assert_eq!(sanitize_extension("../P N G!"), "PNG");
        assert_eq!(sanitize_extension(".png"), "png");
        assert_eq!(sanitize_extension("..."), "img");
    }

    #[test]
    fn fake_tesseract_command_is_invoked_and_output_is_trimmed() {
        let dir = env::temp_dir().join(format!("folio_ocr_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp test dir");

        #[cfg(windows)]
        let script_path = dir.join("fake_tesseract.cmd");
        #[cfg(not(windows))]
        let script_path = dir.join("fake_tesseract.sh");

        #[cfg(windows)]
        {
            let mut script = File::create(&script_path).expect("create fake tesseract");
            // Echo the final argument batch and a fixed OCR line so we verify the
            // command is executed and stdout is captured without a window.
            writeln!(&mut script, "@echo off").unwrap();
            writeln!(&mut script, "echo    Fake OCR text   ").unwrap();
        }
        #[cfg(not(windows))]
        {
            let mut script = File::create(&script_path).expect("create fake tesseract");
            writeln!(&mut script, "#!/bin/sh").unwrap();
            writeln!(&mut script, "echo '   Fake OCR text   '").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
                    .expect("make fake tesseract executable");
            }
        }

        let available = is_available_with_bin(&script_path);
        let result = run_tesseract_with_bin(
            &script_path,
            b"fake image bytes",
            "png",
            Duration::from_secs(5),
            Some("eng"),
        );
        let _ = fs::remove_dir_all(&dir);

        assert!(available);
        assert_eq!(result.as_deref(), Some("Fake OCR text"));
    }

    #[test]
    fn failing_tesseract_command_returns_none() {
        let dir = env::temp_dir().join(format!("folio_ocr_test_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp test dir");

        #[cfg(windows)]
        let script_path = dir.join("failing_tesseract.cmd");
        #[cfg(not(windows))]
        let script_path = dir.join("failing_tesseract.sh");

        #[cfg(windows)]
        {
            let mut script = File::create(&script_path).expect("create failing tesseract");
            writeln!(&mut script, "@echo off").unwrap();
            writeln!(&mut script, "echo no language data 1>&2").unwrap();
            writeln!(&mut script, "exit /b 2").unwrap();
        }
        #[cfg(not(windows))]
        {
            let mut script = File::create(&script_path).expect("create failing tesseract");
            writeln!(&mut script, "#!/bin/sh").unwrap();
            writeln!(&mut script, "echo no language data 1>&2").unwrap();
            writeln!(&mut script, "exit 2").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
                    .expect("make failing tesseract executable");
            }
        }

        let result = run_tesseract_with_bin(
            &script_path,
            b"fake image bytes",
            "png",
            Duration::from_secs(5),
            None,
        );
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(result, None);
    }
}
