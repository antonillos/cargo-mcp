use super::*;
use std::io::Write;

#[test]
fn deduplicates_by_location_and_bounds_response() {
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    for line in (1..=21).flat_map(|line| [line, line]) {
        writeln!(
            stdout,
            "{}",
            json!({
                "reason": "compiler-message",
                "message": {"level":"warning", "message":"same", "spans":[
                    {"is_primary":true, "file_name":"src/lib.rs", "line_start":line}
                ]}
            })
        )
        .unwrap();
    }
    write!(stderr, "{}final error", "x".repeat(4096)).unwrap();
    stdout.rewind().unwrap();
    let result = summarize(stdout, stderr, true).unwrap();
    assert_eq!(result["summary"]["warnings"], 21);
    assert_eq!(result["summary"]["incomplete"], false);
    assert_eq!(result["diagnostics"].as_array().unwrap().len(), 20);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["stderr_truncated"], true);
    assert!(result["stderr"].as_str().unwrap().ends_with("final error"));
}

#[test]
fn paginates_without_splitting_utf8() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4().to_string();
    let dir = root.path().join(&id);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("stdout"),
        format!("{}élan", "x".repeat(PAGE_BYTES - 1)),
    )
    .unwrap();
    let read = |offset| {
        log_page(
            root.path(),
            LogRequest {
                execution_id: id.clone(),
                stream: Stream::Stdout,
                stage: None,
                offset,
            },
        )
        .unwrap()
    };
    let first = read(0);
    assert_eq!(first["next_offset"], PAGE_BYTES - 1);
    let last = read(first["next_offset"].as_u64().unwrap());
    assert_eq!(last["text"], "élan");
    assert_eq!(last["next_offset"], Value::Null);
}

#[test]
fn skips_oversized_lines_and_resumes_at_next_record() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"123456789\nnext\n").unwrap();
    file.rewind().unwrap();
    let mut lines = Vec::new();
    assert!(scan_lines(file, 5, |line| lines.push(line.to_vec())).unwrap());
    assert_eq!(lines, vec![b"next\n".to_vec()]);
}

#[test]
fn reads_each_verify_stage_and_rejects_bad_offsets() {
    let root = tempfile::tempdir().unwrap();
    let id = Uuid::new_v4().to_string();
    for stage in ["fmt", "clippy", "test"] {
        let path = root.path().join(&id).join(stage);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("stderr"), stage).unwrap();
        let request = |offset| {
            serde_json::from_value(
                json!({"execution_id":id,"stage":stage,"stream":"stderr","offset":offset}),
            )
            .unwrap()
        };
        assert_eq!(log_page(root.path(), request(0)).unwrap()["text"], stage);
        assert!(log_page(root.path(), request(100)).is_err());
    }
}
