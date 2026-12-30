//! Minimal HTTP client using curl subprocess.
//! Zero Rust HTTP dependencies — just shells out to `curl`.

use std::path::Path;
use std::process::Command;

use crate::error::{HutError, HutResult};

/// HTTP GET a URL and return the response body as bytes.
/// Uses curl subprocess for simplicity and zero-dependency footprint.
pub fn http_get(url: &str) -> HutResult<Vec<u8>> {
    let output = Command::new("curl")
        .args(["-sSfL", "--connect-timeout", "30", "--max-time", "120", url])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|e| HutError::Other(format!("curl failed: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(HutError::Other(format!("HTTP GET {url}: {stderr}")));
    }

    Ok(output.stdout)
}

/// HTTP GET a URL and replace the destination after the full response arrives.
pub fn http_download(url: &str, dest: &Path) -> HutResult<()> {
    let parent = dest
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stage = tempfile::NamedTempFile::new_in(parent)?;
    let status = Command::new("curl")
        .args([
            "-sSfL",
            "--connect-timeout",
            "30",
            "--max-time",
            "300",
            "-o",
        ])
        .arg(stage.path())
        .args(["--", url])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::inherit())
        .status()
        .map_err(|e| HutError::Other(format!("curl failed: {e}")))?;

    if !status.success() {
        return Err(HutError::Other(format!("HTTP download {url} failed")));
    }

    stage.persist(dest).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn interrupted_download_keeps_the_existing_file() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let respond = std::thread::spawn(move || {
            for content_length in [100, 4] {
                let (mut client, _) = server.accept().unwrap();
                let mut request = BufReader::new(&client);
                let mut line = String::new();
                while request.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(
                    client,
                    "HTTP/1.1 200 OK\r\nContent-Length: {content_length}\r\nConnection: close\r\n\r\nbody"
                )
                .unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("download");
        std::fs::write(&dest, "previous complete file").unwrap();
        assert!(http_download(&url, &dest).is_err());
        assert_eq!(
            std::fs::read_to_string(&dest).unwrap(),
            "previous complete file"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        http_download(&url, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "body");
        respond.join().unwrap();
    }
}
