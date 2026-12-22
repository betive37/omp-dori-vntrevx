use super::*;

#[tokio::test]
async fn own_child_has_native_identity_and_verified_parent() {
    // Parent and child need distinguishable creation times even on a coarse system clock.
    tokio::time::sleep(Duration::from_millis(32)).await;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sys::ancestry::windows::tests::ancestry_child"])
        .env("CATALY_TEST_ANCESTRY_CHILD", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let found = super::super::chain(pid).await;
    let first_birth = birth(pid).await.unwrap().unwrap();
    let second_birth = birth(pid).await.unwrap().unwrap();
    let own = std::process::id();
    let mut reused = Chain::default();
    let reused_result = inspect_chain(pid, &mut reused, open_status, || {
        Ok(HashMap::from([(pid, own), (own, pid)]))
    });
    let mut ambiguous = Chain::default();
    let ambiguous_result = inspect_chain(pid, &mut ambiguous, open_status, || {
        Ok(HashMap::from([(pid, pid)]))
    });
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(found.pids.starts_with(&[pid, std::process::id()]));
    assert_eq!(found.birth(pid), Some(first_birth.as_str()));
    assert_eq!(
        found.birth(std::process::id()),
        birth(std::process::id()).await.unwrap().as_deref()
    );
    assert!(first_birth.starts_with("windows:"));
    assert_eq!(first_birth, second_birth);
    assert_ne!(birth(pid).await.unwrap(), Some(first_birth));
    // Model an older ancestor's stale PID being assigned to the newer peer. Do not
    // append that process again; a self-parent with no age distinction still fails closed.
    reused_result.unwrap();
    assert_eq!(reused.pids, [pid, own]);
    assert_eq!(reused.end, ChainEnd::ReusedParent);
    assert!(!reused.complete);
    assert!(ambiguous_result.is_err());
    assert_eq!(ambiguous.pids, [pid]);
    assert_eq!(ambiguous.end, ChainEnd::Unverified);
}

#[test]
fn ancestry_child() {
    use std::io::Read as _;

    if std::env::var_os("CATALY_TEST_ANCESTRY_CHILD").is_some() {
        // The parent test keeps this private pipe open until it has read the evidence.
        let _ = std::io::stdin().read(&mut [0]);
    }
}

#[tokio::test]
async fn invalid_pid_does_not_establish_complete_ancestry() {
    let chain = super::super::chain(0).await;
    assert_eq!(chain.end, ChainEnd::Unverified);
    assert!(chain.pids.is_empty() && !chain.complete);
    assert_eq!(
        chain.issue.as_deref(),
        Some("zero is not a process identity")
    );
    assert!(birth(0).await.is_err());
}

#[test]
fn denied_pid_absent_from_toolhelp_is_gone_while_live_protected_pid_fails_closed() {
    let own = std::process::id();
    let pid = if own == 4 { 8 } else { 4 };
    let denied = |_| Ok(Open::Denied);
    assert_eq!(
        birth_with(pid, denied, || Ok(HashMap::from([(own, 0)]))),
        Ok(None)
    );
    assert!(birth_with(pid, denied, || Ok(HashMap::from([(own, 0), (pid, 0)]))).is_err());
}

#[test]
fn failed_or_incomplete_table_cannot_prove_exit_after_denial() {
    let denied = |_| Ok(Open::Denied);
    let failed = birth_with(4, denied, || Err("entry read failed".into()));
    assert_eq!(failed, Err("entry read failed".into()));
    assert!(birth_with(4, denied, || Ok(HashMap::new())).is_err());
    assert!(birth_with(4, denied, || Ok(HashMap::from([(0, 0)]))).is_err());
}

#[tokio::test]
async fn a_different_birth_cannot_supply_the_recorded_image() {
    let pid = std::process::id();
    let saved = birth(pid).await.unwrap().unwrap();
    let creation = saved_creation(&saved).unwrap();
    assert_eq!(bound_image(pid, &instance(creation + 1)).await, None);
    // Even a different recorded name must not override a matching live birth.
    assert_eq!(
        process_exited(pid, &saved, Some("different.exe".into())).await,
        Ok(false)
    );
}

#[test]
fn only_complete_unambiguous_images_prove_reuse_after_access_denial() {
    fn row(pid: u32, image: &str) -> PROCESSENTRY32 {
        let mut entry = PROCESSENTRY32::default();
        entry.th32ProcessID = pid;
        entry.set_szExeFile(image);
        entry
    }

    let own = std::process::id();
    let pid = own ^ 0x1000;
    let caller = row(own, "hub.exe");
    let service = row(pid, "service.exe");
    let same = row(pid, "OMP.EXE");
    let exit = |rows: Vec<Result<&PROCESSENTRY32, String>>| {
        observed_exit(pid, 1, "omp.exe", Open::Denied, |pid| {
            table_image(pid, rows.into_iter())
        })
    };
    assert_eq!(exit(vec![Ok(&caller), Ok(&service)]), Ok(true));
    assert_eq!(exit(vec![Ok(&caller)]), Ok(true));
    assert!(exit(vec![Ok(&caller), Ok(&same)]).is_err());
    assert!(exit(vec![Ok(&service)]).is_err());
    assert!(exit(vec![Ok(&caller), Ok(&service), Ok(&same)]).is_err());
    assert!(exit(vec![Ok(&caller), Ok(&service), Err("read failed".into())]).is_err());
    let invalid_names = [
        "",
        " ",
        ".",
        "C:\\service.exe",
        "bad\u{fffd}.exe",
        "bad:exe",
        "NUL.exe",
        "com1",
    ];
    for invalid in invalid_names {
        assert!(exit(vec![Ok(&caller), Ok(&row(pid, invalid))]).is_err());
    }
}

#[test]
fn denied_ancestor_stays_unverified_even_when_missing_from_toolhelp() {
    let pid = std::process::id();
    let parent = if pid == 4 { 8 } else { 4 };
    for parents in [
        HashMap::from([(pid, parent), (parent, 0)]),
        HashMap::from([(pid, parent)]),
        HashMap::from([(pid, parent), (parent, pid)]),
    ] {
        let mut chain = Chain::default();
        let result = inspect_chain(
            pid,
            &mut chain,
            |target| {
                if target == parent {
                    Ok(Open::Denied)
                } else {
                    open_status(target)
                }
            },
            || Ok(parents),
        );
        assert!(result.is_err());
        assert_eq!(chain.pids, [pid]);
        assert_eq!(chain.end, ChainEnd::Unverified);
        assert!(!chain.complete);
    }
}
