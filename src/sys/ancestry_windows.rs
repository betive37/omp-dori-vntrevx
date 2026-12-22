//! Windows process evidence. A parent PID in Toolhelp is the numerical PID at child creation;
//! a live process currently using that PID is not necessarily the parent.

use std::collections::HashMap;
use std::time::Duration;

use winsafe::{HPROCESS, HPROCESSLIST, co, guard::CloseHandleGuard};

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

fn birth_with(
    pid: u32,
    open_fn: impl Fn(u32) -> Result<Open, String>,
    process_table: impl FnOnce() -> Result<HashMap<u32, u32>, String>,
) -> Result<Option<String>, String> {
    let process = match open_fn(pid)? {
        Open::Handle(process) => process,
        Open::Absent => return Ok(None),
        Open::Denied => {
            // A terminated Windows process whose object handle is still held by a driver or
            // service refuses OpenProcess with ACCESS_DENIED after leaving the process table.
            let parents = process_table()?;
            if !parents.contains_key(&pid) {
                return Ok(None);
            }
            return Err(format!("OpenProcess({pid}): {}", co::ERROR::ACCESS_DENIED));
        }
    };
    let creation = created(&process)?;
    Ok(live(&process)?.then(|| instance(creation)))
}

/// The live PID's native creation time (Windows FILETIME, in 100 ns units).
/// `None` proves it was absent or signalled at observation; any other failure leaves it unknown.
pub(crate) async fn birth(pid: u32) -> Result<Option<String>, String> {
    tokio::time::timeout(
        BIRTH_TIMEOUT,
        tokio::task::spawn_blocking(move || birth_with(pid, open_status, parent_pids)),
    )
    .await
    .map_err(|_| "process identity query timed out".to_string())?
    .map_err(|e| format!("process identity task: {e}"))?
}

fn parent_pids() -> Result<HashMap<u32, u32>, String> {
    let mut snapshot = HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None)
        .map_err(|err| format!("CreateToolhelp32Snapshot: {err}"))?;
    let mut parents = HashMap::new();
    for (n, entry) in snapshot.iter_processes().enumerate() {
        if n == MAX_PROCESSES {
            return Err("Toolhelp process table exceeds its limit".into());
        }
        let entry = entry.map_err(|err| format!("read Toolhelp process entry {n}: {err}"))?;
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
    }
    Ok(parents)
}

pub(super) fn snapshot(pid: u32) -> Chain {
    let mut chain = Chain::default();
    chain.issue = inspect_chain(pid, &mut chain, open_status, parent_pids).err();
    chain
}

fn inspect_chain(
    pid: u32,
    chain: &mut Chain,
    open_fn: impl Fn(u32) -> Result<Open, String>,
    process_table: impl FnOnce() -> Result<HashMap<u32, u32>, String>,
) -> Result<(), String> {
    // Hold the handle while reading the process table, then check that the process remained
    // alive across the snapshot. An exited peer is not replaced by another process of that PID.
    let peer = match open_fn(pid)? {
        Open::Handle(process) => process,
        Open::Absent => return Err(format!("peer process {pid} is absent")),
        Open::Denied => return Err(format!("OpenProcess({pid}): {}", co::ERROR::ACCESS_DENIED)),
    };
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
        let process = match open_fn(parent)? {
            Open::Handle(process) => process,
            Open::Absent => {
                chain.end = ChainEnd::DeadParent;
                return Ok(());
            }
            Open::Denied => {
                if !parents.contains_key(&parent) {
                    chain.end = ChainEnd::DeadParent;
                    return Ok(());
                }
                return verify_protected_suffix(parent, chain, &parents, &open_fn);
            }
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

fn verify_protected_suffix(
    start: u32,
    chain: &mut Chain,
    parents: &HashMap<u32, u32>,
    open_fn: &impl Fn(u32) -> Result<Open, String>,
) -> Result<(), String> {
    let mut cur = start;
    while chain.pids.len().saturating_add(chain.denied_pids.len()) < MAX_DEPTH {
        if chain.pids.contains(&cur) || chain.denied_pids.contains(&cur) {
            return Err(format!("process ancestry repeats inaccessible PID {cur}"));
        }
        chain.denied_pids.push(cur);
        let Some(&up) = parents.get(&cur).filter(|&&up| up != 0) else {
            chain.end = ChainEnd::ProtectedAncestor;
            return Ok(());
        };
        if chain.pids.contains(&up) || chain.denied_pids.contains(&up) {
            return Err(format!("process ancestry repeats PID {up}"));
        }
        match open_fn(up)? {
            Open::Denied if parents.contains_key(&up) => cur = up,
            Open::Denied | Open::Absent => {
                chain.end = ChainEnd::ProtectedAncestor;
                return Ok(());
            }
            Open::Handle(process) => {
                if live(&process).map_err(|err| format!("ancestor process {up}: {err}"))? {
                    return Err(format!(
                        "accessible ancestor {up} lies above inaccessible process {cur}"
                    ));
                }
                chain.end = ChainEnd::ProtectedAncestor;
                return Ok(());
            }
        }
    }
    Err(format!("ancestry walk reached its limit at process {cur}"))
}

#[cfg(test)]
#[path = "ancestry_windows_tests.rs"]
mod tests;
