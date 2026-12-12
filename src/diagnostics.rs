use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use uuid::Uuid;

const PAGE_BYTES: usize = 8192;
const LINE_BYTES: u64 = 256 * 1024;
const MAX_UNIQUE: usize = 4096;
const MAX_RETURNED: usize = 20;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Deserialize, JsonSchema)]
pub struct LogRequest {
    execution_id: String,
    stream: Stream,
    /// Select a stage when reading logs for cargo_verify.
    stage: Option<VerifyStage>,
    #[serde(default)]
    offset: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum VerifyStage {
    Fmt,
    Clippy,
    Test,
}

fn open_log(root: &Path, request: &LogRequest) -> io::Result<File> {
    let id = Uuid::parse_str(&request.execution_id)
        .map_err(|_| io::Error::other("Invalid execution ID"))?;
    let name = match request.stream {
        Stream::Stdout => "stdout",
        Stream::Stderr => "stderr",
    };
    let mut directory = root.join(id.to_string());
    if let Some(stage) = &request.stage {
        directory.push(match stage {
            VerifyStage::Fmt => "fmt",
            VerifyStage::Clippy => "clippy",
            VerifyStage::Test => "test",
        });
    }
    File::open(directory.join(name))
}
fn decode_page(bytes: &[u8], more: bool) -> (String, usize) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_owned(), bytes.len()),
        Err(error) if more && error.error_len().is_none() => {
            let prefix = error.valid_up_to();
            (
                String::from_utf8_lossy(&bytes[..prefix]).into_owned(),
                prefix,
            )
        }
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), bytes.len()),
    }
}
pub fn log_page(root: &Path, request: LogRequest) -> io::Result<Value> {
    let mut file = open_log(root, &request)?;
    let size = file.metadata()?.len();
    if request.offset > size {
        return Err(io::Error::other("Offset exceeds log size"));
    }
    file.seek(SeekFrom::Start(request.offset))?;
    let mut bytes = Vec::new();
    file.take(PAGE_BYTES as u64).read_to_end(&mut bytes)?;
    let next = request.offset + bytes.len() as u64;
    let (text, consumed) = decode_page(&bytes, next < size);
    let end = request.offset + consumed as u64;
    Ok(json!({
        "text": text, "offset": request.offset, "size_bytes": size,
        "next_offset": (end < size).then_some(end)
    }))
}

pub fn scan_lines(file: File, limit: u64, mut visit: impl FnMut(&[u8])) -> io::Result<bool> {
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut incomplete = false;
    loop {
        line.clear();
        let size = (&mut reader).take(limit + 1).read_until(b'\n', &mut line)?;
        if size == 0 {
            break;
        }
        if size as u64 > limit {
            incomplete = true;
            if !line.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
            }
            continue;
        }

        visit(&line);
    }
    Ok(incomplete)
}
fn diagnostic(line: &[u8]) -> Option<Value> {
    let Ok(event) = serde_json::from_slice::<Value>(line) else {
        return None;
    };
    if event["reason"] != "compiler-message" {
        return None;
    }
    let message = &event["message"];
    let span = message["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|span| span["is_primary"] == true));
    let value = json!({
        "level": message["level"], "code": message["code"]["code"],
        "message": message["message"], "file": span.map(|s| &s["file_name"]),
        "line": span.map(|s| &s["line_start"]), "column": span.map(|s| &s["column_start"])
    });
    Some(value)
}
#[derive(Default)]
struct Summary {
    seen: HashSet<Uuid>,
    diagnostics: Vec<Value>,
    errors: usize,
    warnings: usize,
    fields_clipped: bool,
    overflow: bool,
}
impl Summary {
    fn add(&mut self, mut value: Value) {
        let key = uuid::Uuid::new_v5(&Uuid::NAMESPACE_OID, value.to_string().as_bytes());
        if self.seen.contains(&key) {
            return;
        }
        if self.seen.len() == MAX_UNIQUE {
            self.overflow = true;
            return;
        }
        self.seen.insert(key);
        match value["level"].as_str() {
            Some("error") => self.errors += 1,
            Some("warning") => self.warnings += 1,
            _ => {}
        }
        if self.diagnostics.len() < MAX_RETURNED {
            self.fields_clipped |= clip(&mut value);
            self.diagnostics.push(value);
        }
    }
}
fn clip(display: &mut Value) -> bool {
    let mut fields_clipped = false;
    for field in ["message", "file"] {
        if let Some(text) = display[field].as_str() {
            let end = text.floor_char_boundary(512);
            if end < text.len() {
                fields_clipped = true;
                display[field] = json!(format!("{}…", &text[..end]));
            }
        }
    }

    fields_clipped
}
pub fn summarize(stdout: File, mut stderr: File, failed: bool) -> io::Result<Value> {
    let mut summary = Summary::default();
    let incomplete = scan_lines(stdout, LINE_BYTES, |line| {
        if let Some(value) = diagnostic(line) {
            summary.add(value);
        }
    })?;
    let Summary {
        seen,
        diagnostics,
        errors,
        warnings,
        fields_clipped,
        overflow,
    } = summary;
    let incomplete = incomplete || overflow;
    let clipped = diagnostics.len() < seen.len() || incomplete || fields_clipped;
    let mut result = json!({
        "summary": {"errors": errors, "warnings": warnings, "incomplete": incomplete},
        "diagnostics": diagnostics, "truncated": clipped
    });
    if failed {
        append_stderr(&mut stderr, &mut result)?;
    }
    Ok(result)
}

fn append_stderr(stderr: &mut File, result: &mut Value) -> io::Result<()> {
    let size = stderr.metadata()?.len();
    let start = size.saturating_sub(2048);
    stderr.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    stderr.read_to_end(&mut tail)?;
    result["stderr"] = json!(String::from_utf8_lossy(&tail).trim());
    result["stderr_truncated"] = json!(start > 0);
    Ok(())
}
#[cfg(test)]
#[path = "diagnostics_tests.rs"]
mod tests;
