//! Windows process evidence. A parent PID in Toolhelp is the numerical PID at child creation;
//! a live process currently using that PID is not necessarily the parent.

use std::collections::HashMap;
use std::time::Duration;

use winsafe::{HPROCESS, HPROCESSLIST, PROCESSENTRY32, co, guard::CloseHandleGuard};

use super::{Chain, ChainEnd, MAX_DEPTH};

const BIRTH_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_PROCESSES: usize = 65_536;

type Process = CloseHandleGuard<HPROCESS>;

enum Open {
    Handle(Process),
    Absent,
    Denied,
}

fn open_status(pid: u32) -> Result<Open, String> {
    if pid == 0 {
        return Err("zero is not a process identity".into());
    }
    match HPROCESS::OpenProcess(
        co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
        false,
        pid,
    ) {
        Ok(process) => Ok(Open::Handle(process)),
        Err(co::ERROR::INVALID_PARAMETER) => Ok(Open::Absent),
        Err(co::ERROR::ACCESS_DENIED) => Ok(Open::Denied),
        Err(e) => Err(format!("OpenProcess({pid}): {e}")),
    }
}

fn open(pid: u32) -> Result<Option<Process>, String> {
    match open_status(pid)? {
        Open::Handle(process) => Ok(Some(process)),
        Open::Absent => Ok(None),
        Open::Denied => Err(format!("OpenProcess({pid}): {}", co::ERROR::ACCESS_DENIED)),
    }
}

fn live(process: &Process) -> Result<bool, String> {
    match process.WaitForSingleObject(Some(0)) {
        Ok(co::WAIT::TIMEOUT) => Ok(true),
        Ok(co::WAIT::OBJECT_0) => Ok(false),
        result => Err(format!("unexpected process wait result: {result:?}")),
    }
}

fn created(process: &Process) -> Result<u64, String> {
    let (time, _, _, _) = process
        .GetProcessTimes()
        .map_err(|e| format!("GetProcessTimes: {e}"))?;
    let time = u64::from(time);
    if time == 0 {
        return Err("zero process creation time".into());
    }
    Ok(time)
}

fn instance(creation: u64) -> String {
    format!("windows:{creation:016x}")
}

/// The live PID's native creation time (Windows FILETIME, in 100 ns units).
/// `None` proves it was absent or signalled at observation; any other failure leaves it unknown.
pub(crate) async fn birth(pid: u32) -> Result<Option<String>, String> {
    let inspect = move || {
        let Some(process) = open(pid)? else {
            return Ok(None);
        };
        let creation = created(&process)?;
        Ok(live(&process)?.then(|| instance(creation)))
    };
    tokio::time::timeout(BIRTH_TIMEOUT, tokio::task::spawn_blocking(inspect))
        .await
        .map_err(|_| "process identity query timed out".to_string())?
        .map_err(|e| format!("process identity task: {e}"))?
}

fn saved_creation(saved: &str) -> Option<u64> {
    let hex = saved.strip_prefix("windows:")?;
    if hex.len() != 16 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().filter(|&time| time != 0)
}

async fn image_query<T: Send + 'static>(
    inspect: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::time::timeout(BIRTH_TIMEOUT, tokio::task::spawn_blocking(inspect))
        .await
        .map_err(|_| "process table query timed out".to_string())?
        .map_err(|e| format!("process table task: {e}"))?
}

/// The image is optional. Keep the original birth even if the PID changed hands, the table
/// failed or the process exited during the snapshot. Never save an image from such a snapshot.
pub(crate) async fn bound_image(pid: u32, saved: &str) -> Option<String> {
    let expected = saved_creation(saved)?;
    image_query(move || {
        let Open::Handle(process) = open_status(pid)? else {
            return Ok(None);
        };
        if created(&process)? != expected {
            return Ok(None);
        }
        let image = process_image(pid)?;
        // The handle still being live proves it held this PID throughout the snapshot.
        Ok(if live(&process)? { image } else { None })
    })
    .await
    .ok()
    .flatten()
}

/// Only a denied open warrants an image comparison. In particular, a failed wait, time query
/// or timed-out task is not evidence of PID reuse. With no bound name use ordinary birth proof.
pub(crate) async fn process_exited(
    pid: u32,
    saved: &str,
    image: Option<String>,
) -> Result<bool, String> {
    let Some(expected) = saved_creation(saved) else {
        return Ok(false);
    };
    let Some(image) = image.filter(|name| valid_image(name)) else {
        return Ok(birth(pid).await?.as_deref() != Some(saved));
    };
    image_query(move || {
        let opened = open_status(pid)?;
        observed_exit(pid, expected, &image, opened, process_image)
    })
    .await
}

fn observed_exit(
    pid: u32,
    expected: u64,
    saved: &str,
    opened: Open,
    read_image: impl FnOnce(u32) -> Result<Option<String>, String>,
) -> Result<bool, String> {
    let current = match opened {
        Open::Absent => return Ok(true),
        Open::Handle(process) => {
            let creation = created(&process)?;
            return Ok(!live(&process)? || creation != expected);
        }
        Open::Denied => read_image(pid)?,
    };
    // A complete table can independently prove absence. A present process keeps its image
    // name for life, so only a different name proves that the recorded process has exited.
    if let Some(current) = current
        && current
            .chars()
            .flat_map(char::to_uppercase)
            .eq(saved.chars().flat_map(char::to_uppercase))
    {
        return Err(format!("OpenProcess({pid}): {}", co::ERROR::ACCESS_DENIED));
    }
    Ok(true)
}

fn valid_image(name: &str) -> bool {
    // A Windows file component fits in 255 UTF-16 units. Never compare a full/truncated
    // Toolhelp buffer, a path, or a decoding error (winsafe reports one as "PARSING ERROR: ...").
    !name.trim().is_empty()
        && !name.ends_with([' ', '.'])
        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '\u{fffd}'])
        && !name.contains(char::is_control)
        && name.encode_utf16().count() <= 255
        && !device_name(name)
}

fn device_name(name: &str) -> bool {
    // DOS device names are reserved even with a file extension.
    let stem = name.split_once('.').map_or(name, |(s, _)| s).trim_end();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|device| stem.eq_ignore_ascii_case(device))
    {
        return true;
    }
    stem.split_at_checked(3).is_some_and(|(prefix, suffix)| {
        let mut digits = suffix.chars();
        (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
            && matches!(digits.next(), Some('1'..='9' | '¹' | '²' | '³'))
            && digits.next().is_none()
    })
}

fn process_image(pid: u32) -> Result<Option<String>, String> {
    let mut snapshot = process_list()?;
    table_image(pid, entries(&mut snapshot))
}

fn table_image<'a>(
    pid: u32,
    rows: impl Iterator<Item = Result<&'a PROCESSENTRY32, String>>,
) -> Result<Option<String>, String> {
    let own = std::process::id();
    let mut own_rows = 0_u32;
    let mut found = None;
    for row in rows {
        let entry = row?;
        own_rows += u32::from(entry.th32ProcessID == own);
        if entry.th32ProcessID == pid {
            let name = entry.szExeFile();
            if found.is_some() || !valid_image(&name) {
                return Err(format!("ambiguous or invalid process image for PID {pid}"));
            }
            found = Some(name);
        }
    }
    if own_rows != 1 {
        return Err("Toolhelp process table does not identify the caller".into());
    }
    Ok(found)
}

fn parent_pids() -> Result<HashMap<u32, u32>, String> {
    let mut snapshot = process_list()?;
    let mut parents = HashMap::new();
    for entry in entries(&mut snapshot) {
        let entry = entry?;
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
    }
    Ok(parents)
}

fn process_list() -> Result<CloseHandleGuard<HPROCESSLIST>, String> {
    HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None)
        .map_err(|err| format!("CreateToolhelp32Snapshot: {err}"))
}

fn entries(snapshot: &mut HPROCESSLIST) -> impl Iterator<Item = Result<&PROCESSENTRY32, String>> {
    snapshot.iter_processes().enumerate().map(|(n, entry)| {
        if n == MAX_PROCESSES {
            return Err("Toolhelp process table exceeds its limit".into());
        }
        entry.map_err(|err| format!("read Toolhelp process entry {n}: {err}"))
    })
}

pub(super) fn snapshot(pid: u32) -> Chain {
    let mut chain = Chain::default();
    chain.issue = inspect_chain(pid, &mut chain, parent_pids).err();
    chain
}

fn inspect_chain(
    pid: u32,
    chain: &mut Chain,
    process_table: impl FnOnce() -> Result<HashMap<u32, u32>, String>,
) -> Result<(), String> {
    // Hold the handle while reading the process table, then check that the process remained
    // alive across the snapshot. An exited peer is not replaced by another process of that PID.
    let peer = open(pid)?.ok_or_else(|| format!("peer process {pid} is absent"))?;
    let parents = process_table();
    let mut child_birth = created(&peer).map_err(|err| format!("peer process {pid}: {err}"))?;
    if !live(&peer).map_err(|err| format!("peer process {pid}: {err}"))? {
        return Err(format!("peer process {pid} exited during the snapshot"));
    }
    chain.pids.push(pid);
    chain.births.insert(pid, instance(child_birth));
    let parents = parents?;
    let mut at = pid;
    // Keep every observed process object alive until observations are done.
    let mut handles = vec![(peer, child_birth)];
    while chain.pids.len() < MAX_DEPTH {
        let parent = *parents
            .get(&at)
            .ok_or_else(|| format!("process {at} is absent from the Toolhelp table"))?;
        if parent == 0 {
            chain.complete = true;
            chain.end = ChainEnd::Root;
            return Ok(());
        }
        if let Some(parent_birth) = chain
            .pids
            .iter()
            .zip(&handles)
            .find_map(|(&known, (_, birth))| (known == parent).then_some(*birth))
        {
            // Toolhelp's parent PID is historical. If it now names an already verified,
            // newer process (even the peer itself), that instance cannot be this parent.
            if parent_birth > child_birth {
                chain.end = ChainEnd::ReusedParent;
                return Ok(());
            }
            return Err(format!("process {at} repeats ancestor PID {parent}"));
        }
        let Some(process) = open(parent)? else {
            chain.end = ChainEnd::DeadParent;
            return Ok(());
        };
        let parent_birth =
            created(&process).map_err(|err| format!("parent process {parent}: {err}"))?;
        if parent_birth > child_birth {
            chain.end = ChainEnd::ReusedParent;
            return Ok(());
        }
        if !live(&process).map_err(|err| format!("parent process {parent}: {err}"))? {
            chain.end = ChainEnd::DeadParent;
            return Ok(());
        }
        // A timestamp tie cannot distinguish a reused PID. A live parent relationship must come
        // from the same snapshot as the peer, not a later process or a second snapshot.
        if parent_birth == child_birth {
            return Err(format!(
                "processes {at} and {parent} have equal creation times"
            ));
        }
        if !parents.contains_key(&parent) {
            return Err(format!(
                "live parent {parent} is absent from the Toolhelp table"
            ));
        }
        chain.pids.push(parent);
        chain.births.insert(parent, instance(parent_birth));
        handles.push((process, parent_birth));
        child_birth = parent_birth;
        at = parent;
    }
    Err(format!("ancestry walk reached its limit at process {at}"))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let reused_result = inspect_chain(pid, &mut reused, || {
            Ok(HashMap::from([(pid, own), (own, pid)]))
        });
        let mut ambiguous = Chain::default();
        let ambiguous_result =
            inspect_chain(pid, &mut ambiguous, || Ok(HashMap::from([(pid, pid)])));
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
}
