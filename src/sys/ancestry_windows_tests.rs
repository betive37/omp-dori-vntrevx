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
    assert_eq!(
        birth_with(
            776_824,
            |_| Ok(Open::Denied),
            || Ok(HashMap::from([(4, 0)]))
        ),
        Ok(None)
    );
    let live_denied = birth_with(4, |_| Ok(Open::Denied), || Ok(HashMap::from([(4, 0)])));
    assert!(live_denied.is_err());
}

#[tokio::test]
async fn protected_service_ancestors_complete_as_protected_while_accessible_gap_fails_closed() {
    tokio::time::sleep(Duration::from_millis(32)).await;
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sys::ancestry::windows::tests::ancestry_child"])
        .env("CATALY_TEST_ANCESTRY_CHILD", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let own = std::process::id();

    // Service chain: child -> svchost(3604, Denied) -> services(2416, Denied) -> dead smss(1648).
    let mut service = Chain::default();
    inspect_chain(
        pid,
        &mut service,
        |target| match target {
            3604 | 2416 => Ok(Open::Denied),
            1648 => Ok(Open::Absent),
            other => open_status(other),
        },
        || Ok(HashMap::from([(pid, 3604), (3604, 2416), (2416, 1648)])),
    )
    .unwrap();
    assert_eq!(service.pids, [pid]);
    assert_eq!(service.denied_pids, [3604, 2416]);
    assert_eq!(service.end, ChainEnd::ProtectedAncestor);
    assert!(!service.complete);

    // Zombie exited parent: child -> 776824 (Denied, absent from Toolhelp) -> DeadParent.
    let mut zombie_parent = Chain::default();
    inspect_chain(
        pid,
        &mut zombie_parent,
        |target| {
            if target == 776_824 {
                Ok(Open::Denied)
            } else {
                open_status(target)
            }
        },
        || Ok(HashMap::from([(pid, 776_824)])),
    )
    .unwrap();
    assert_eq!(zombie_parent.end, ChainEnd::DeadParent);
    assert_eq!(zombie_parent.denied_pids, [] as [u32; 0]);

    // Fail-closed escape guard: child -> stripped(9000, Denied) -> live accessible own process.
    let mut hidden_session = Chain::default();
    let escaped = inspect_chain(
        pid,
        &mut hidden_session,
        |target| {
            if target == 9000 {
                Ok(Open::Denied)
            } else {
                open_status(target)
            }
        },
        || Ok(HashMap::from([(pid, 9000), (9000, own), (own, 0)])),
    );
    assert!(escaped.is_err());
    assert_eq!(hidden_session.end, ChainEnd::Unverified);

    child.kill().unwrap();
    child.wait().unwrap();
}
