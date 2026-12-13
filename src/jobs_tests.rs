use super::*;
use std::fs;

#[cfg(unix)]
#[tokio::test]
async fn coverage_targets_are_private_and_removed_after_exit() {
    async fn target() -> String {
        let output = tempfile::NamedTempFile::new().unwrap();
        let mut command = Command::new("printenv");
        command
            .arg("CARGO_LLVM_COV_TARGET_DIR")
            .stdout(output.reopen().unwrap());
        assert!(run_coverage(command).await.unwrap().success());
        let path = fs::read_to_string(output.path()).unwrap();
        assert!(std::path::Path::new(path.trim()).is_absolute());
        assert!(!std::path::Path::new(path.trim()).exists());
        path
    }
    let (a, b) = tokio::join!(target(), target());
    assert_ne!(a, b);
}

#[tokio::test]
async fn cancel_queued_and_running_checks_and_enforce_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    fs::create_dir(path.join("src")).unwrap();
    fs::write(
        path.join("Cargo.toml"),
        "[package]\nname='slow'\nversion='0.1.0'\nedition='2024'",
    )
    .unwrap();
    fs::write(path.join("src/lib.rs"), "").unwrap();
    fs::write(
        path.join("build.rs"),
        r#"
        fn main() {
            std::fs::write("started", std::process::id().to_string()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    "#,
    )
    .unwrap();
    let roots = Roots::new(vec![path.clone()]).unwrap();
    let registry = Registry::new().unwrap();
    let check = |seconds| {
        serde_json::from_value(json!({
            "directory":path,"background":true,"offline":true,"timeout_seconds":seconds
        }))
        .unwrap()
    };

    let permits = registry.slots.acquire_many(2).await.unwrap();
    let queued = registry
        .submit(roots.clone(), check(30), Operation::Check)
        .await
        .unwrap();
    let id = queued["execution_id"].as_str().unwrap();
    let status = |wait_seconds| StatusRequest {
        execution_id: id.into(),
        wait_seconds,
    };
    assert!(registry.status(status(Some(31))).await.is_err());
    assert_eq!(
        registry.status(status(None)).await.unwrap()["status"],
        "queued"
    );
    let (a, b) = tokio::join!(
        tokio::time::timeout(Duration::from_millis(50), registry.status(status(None))),
        tokio::time::timeout(Duration::from_millis(50), registry.status(status(None))),
    );
    assert!(a.is_err() && b.is_err());
    assert_eq!(registry.list()["jobs"][0]["status_queries"]["throttled"], 2);
    let snapshot = || async {
        assert_eq!(
            registry.status(status(None)).await.unwrap()["status"],
            "queued"
        );
        tokio::time::Instant::now()
    };
    let (a, b) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(snapshot(), snapshot())
    })
    .await
    .unwrap();
    assert!(a.max(b) - a.min(b) >= Duration::from_secs(1));
    assert_eq!(
        registry.status(status(Some(1))).await.unwrap()["status"],
        "queued"
    );
    let (observed, cancelled) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(registry.status(status(Some(30))), registry.lookup(id, true))
    })
    .await
    .unwrap();
    assert_eq!(observed.unwrap(), cancelled.unwrap());
    assert_eq!(
        registry.status(status(None)).await.unwrap()["status"],
        "cancelled"
    );
    assert!(!path.join("started").exists());
    drop(permits);

    let active = registry
        .submit(roots.clone(), check(30), Operation::Check)
        .await
        .unwrap();
    let id = active["execution_id"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !path.join("started").exists() {
            let state = registry.lookup(id, false).await.unwrap();
            assert!(!finished(&state), "{state}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        registry.lookup(id, true).await.unwrap()["status"],
        "cancelled"
    );
    #[cfg(unix)]
    {
        let pid = fs::read_to_string(path.join("started"))
            .unwrap()
            .parse()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }
    let mut timed = check(1);
    timed.background = false;
    assert_eq!(
        registry
            .submit(roots, timed, Operation::Check)
            .await
            .unwrap()["status"],
        "timed_out"
    );
    assert!(registry.lookup("unknown", false).await.is_err());
}
