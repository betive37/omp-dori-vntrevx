use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::time::Duration;

use rustix::process::{Pid, getpgid, getpgrp};
use serde_json::json;

use super::support::{BIN, LeadBridge, TestHub};

fn isolated_hub() -> (TestHub, LeadBridge) {
    let mut hub = TestHub::new("");
    let omp = hub.install_fake("omp");
    hub.fixture("omp", "rpc", Some(""));
    hub.write_config(&format!(
        "[omp]\npath = \"{}\"\n[lead]\nmodel = \"fake/primary\"\ncwd = \"{}\"\n",
        omp.display(),
        hub.root.display()
    ));
    let bridge = start_isolated(&mut hub);
    (hub, bridge)
}

fn start_isolated(hub: &mut TestHub) -> LeadBridge {
    // Even on an unfixed hub the group's TERM must never reach the test runner.
    hub.child = Some(hub.hub_command(BIN).process_group(0).spawn().unwrap());
    hub.wait_ready();
    let pid = Pid::from_raw(i32::try_from(hub.pid()).unwrap()).unwrap();
    assert_eq!(getpgid(Some(pid)).unwrap(), pid);
    assert_ne!(pid, getpgrp());
    let (bridge, hello) = LeadBridge::connect(hub);
    assert_eq!(hello["role"], "lead");
    // A resumed session has the same ID but must wait for its new reconnect key.
    let session = hub.json(&["chat", "status", "--json"]);
    let id = session["session"]["session_id"].as_str().unwrap();
    hub.fixture("omp", &format!("bridge-{id}"), None);
    bridge
}

// Only the Python process holds the socket. EOF observes its death even before init reaps it.
fn tree_command(hub: &TestHub, action: &str) -> (UnixListener, serde_json::Value) {
    let socket = hub.root.join("tree.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let script = "import os, socket, signal, sys
if sys.argv[2] == 'detach': os.setsid()
if sys.argv[2] != 'leader': signal.signal(signal.SIGTERM, signal.SIG_IGN)
parent = os.getppid()
s = socket.socket(socket.AF_UNIX)
s.settimeout(30)
s.connect(sys.argv[1])
while data := s.recv(1):
 if sys.argv[2] == 'wait': assert os.getppid() == parent == os.getpgrp()
 s.sendall(data)";
    if action == "leader" {
        return (listener, json!(["python3", "-c", script, socket, action]));
    }
    let shell =
        "python3 -c \"$1\" \"$2\" \"$3\" >/dev/null 2>&1 & if [ \"$3\" != exit ]; then wait; fi";
    (
        listener,
        json!(["sh", "-c", shell, "tree", script, socket, action]),
    )
}

fn connected(hub: &TestHub, listener: &UnixListener) -> UnixStream {
    let stream = hub
        .until(Duration::from_secs(10), || listener.accept().ok())
        .0;
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
}

fn tree(hub: &TestHub, bridge: &mut LeadBridge, action: &str) -> UnixStream {
    let (listener, argv) = tree_command(hub, action);
    let (text, error) = bridge.tool(&json!({
        "op":"job.start", "name":"tree", "restarts":0, "argv":argv
    }));
    assert!(!error, "{text}");
    connected(hub, &listener)
}

#[test]
fn kill_zero_spares_the_hub_another_job_and_the_session() {
    let (mut hub, mut bridge) = isolated_hub();
    let mut sibling = tree(&hub, &mut bridge, "wait");
    let session = || hub.json(&["chat", "status", "--json"])["session"]["pid"].clone();
    let before = session();
    let (text, error) = bridge.tool(&json!({
        "op":"job.start", "name":"sender", "restarts":0, "argv":["sh", "-c", "kill 0"]
    }));
    assert!(!error, "{text}");
    hub.until(Duration::from_secs(10), || {
        let (jobs, error) = bridge.tool(&json!({"op":"jobs"}));
        assert!(!error, "{jobs}");
        jobs.contains("last exit signal 15").then_some(())
    });
    assert_eq!(session(), before);
    let pid = Pid::from_raw(i32::try_from(before.as_u64().unwrap()).unwrap()).unwrap();
    assert_eq!(getpgid(Some(pid)).unwrap(), pid);
    echo(&mut sibling);
    drop(sibling);
    assert!(hub.stop().success());
}

fn echo(sibling: &mut UnixStream) {
    sibling.write_all(b"x").unwrap();
    let mut echo = [0];
    sibling.read_exact(&mut echo).unwrap();
    assert_eq!(echo, *b"x");
}

#[test]
fn a_crash_never_duplicates_a_stream_even_when_only_a_descendant_survives() {
    for action in ["leader", "exit"] {
        let (mut hub, mut bridge) = isolated_hub();
        let (listener, argv) = tree_command(&hub, action);
        let (text, error) = bridge.tool(&json!({
            "op":"job.start", "name":"tree", "restarts":1, "delay":3600, "argv":argv
        }));
        assert!(!error, "{text}");
        if action == "exit" {
            // The leader has been reaped and the old group now has just its grandchild.
            hub.until(Duration::from_secs(10), || {
                let (jobs, error) = bridge.tool(&json!({"op":"jobs"}));
                assert!(!error, "{jobs}");
                jobs.contains("tree: waiting, 1 restart(s), last exit status 0")
                    .then_some(())
            });
        }
        drop(bridge);
        hub.crash();
        let mut prior = connected(&hub, &listener);
        echo(&mut prior);

        let mut bridge = start_isolated(&mut hub);
        let (jobs, error) = bridge.tool_as("after-crash", &json!({"op":"jobs"}));
        assert!(!error && jobs.contains("tree: held,"), "{jobs}");
        assert!(jobs.contains("still exists"), "{jobs}");
        let (text, error) = bridge.tool_as("forget-held", &json!({"op":"job.stop", "name":"tree"}));
        assert!(!error && text.contains("registration removed"), "{text}");
        echo(&mut prior);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(prior);
        assert!(hub.stop().success());
    }
}

#[test]
fn a_surviving_descendant_also_blocks_the_scheduled_stream_retry() {
    let (mut hub, mut bridge) = isolated_hub();
    let (listener, argv) = tree_command(&hub, "exit");
    let (text, error) = bridge.tool(&json!({
        "op":"job.start", "name":"tree", "restarts":1, "delay":1, "argv":argv
    }));
    assert!(!error, "{text}");
    let mut original = connected(&hub, &listener);
    hub.until(Duration::from_secs(10), || {
        let (jobs, error) = bridge.tool(&json!({"op":"jobs"}));
        assert!(!error, "{jobs}");
        jobs.contains("tree: held, 1 restart(s), last exit status 0")
            .then_some(())
    });
    echo(&mut original);
    drop(original);
    assert!(hub.stop().success());
}

#[test]
fn a_clean_hub_restart_resumes_an_empty_stream_group_once() {
    let (mut hub, mut bridge) = isolated_hub();
    let (listener, argv) = tree_command(&hub, "leader");
    let (text, error) = bridge.tool(&json!({
        "op":"job.start", "name":"tree", "restarts":0, "argv":argv
    }));
    assert!(!error, "{text}");
    let mut first = connected(&hub, &listener);
    drop(bridge);
    assert!(hub.stop().success());
    assert_eq!(first.read(&mut [0]).unwrap(), 0);

    let mut bridge = start_isolated(&mut hub);
    let mut resumed = connected(&hub, &listener);
    echo(&mut resumed);
    hub.until(Duration::from_secs(10), || {
        let (jobs, error) = bridge.tool(&json!({"op":"jobs"}));
        assert!(!error, "{jobs}");
        jobs.contains("tree: running, 0 restart(s)").then_some(())
    });
    let (text, error) = bridge.tool(&json!({"op":"job.stop", "name":"tree"}));
    assert!(!error, "{text}");
    assert_eq!(resumed.read(&mut [0]).unwrap(), 0);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(hub.stop().success());
}

#[test]
fn stopping_a_job_kills_a_term_ignoring_grandchild_after_its_shell_exits() {
    let (mut hub, mut bridge) = isolated_hub();
    let mut child = tree(&hub, &mut bridge, "wait");
    let started = std::time::Instant::now();
    let (text, error) = bridge.tool(&json!({"op":"job.stop", "name":"tree"}));
    assert!(!error, "{text}");
    assert_eq!(child.read(&mut [0]).expect("grandchild still running"), 0);
    assert!((Duration::from_secs(1)..Duration::from_secs(5)).contains(&started.elapsed()));
    assert!(hub.stop().success());
}

#[test]
fn scheduled_timeout_kills_a_term_ignoring_grandchild() {
    let mut hub = TestHub::new("");
    let (listener, argv) = tree_command(&hub, "wait");
    let at = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(2);
    hub.write_config(&format!(
        "[jobs.tree]\nkind = \"once\"\nat = \"{}\"\nargv = {argv}\ncwd = \"/\"\ntimeout = \"5s\"\n",
        at.strftime("%Y-%m-%dT%H:%M:%SZ")
    ));
    hub.start();
    let mut child = connected(&hub, &listener);
    assert_eq!(
        child.read(&mut [0]).expect("grandchild survived timeout"),
        0
    );
    hub.until(Duration::from_secs(5), || {
        (hub.job("tree")["last_run"]["outcome"] == "error: time limit").then_some(())
    });
    assert!(hub.stop().success());
}

#[test]
fn shutdown_drains_dropped_jobs_but_spares_detached_and_natural_exits() {
    for action in ["exit", "wait", "detach"] {
        let (mut hub, mut bridge) = isolated_hub();
        let mut child = tree(&hub, &mut bridge, action);
        if action == "exit" {
            hub.until(Duration::from_secs(10), || {
                let (jobs, error) = bridge.tool(&json!({"op":"jobs"}));
                assert!(!error, "{jobs}");
                jobs.contains("last exit status 0").then_some(())
            });
        }
        assert!(hub.stop().success());
        if action == "wait" {
            assert_eq!(child.read(&mut [0]).expect("job survived shutdown"), 0);
        } else {
            echo(&mut child);
        }
    }
}
