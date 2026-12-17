//! OMP preparation before activation. Only the later setup wizard can change `[omp] path`.

use std::path::{Path, PathBuf};

use super::{
    Failure, OMP_DIGEST, OMP_SIZE, block_on, frame, local_program, omp_location_free, omp_problem,
    owner_only,
};
use crate::cli::windows_download;
use crate::sys::paths::Paths;
use crate::{config, omp};

pub(super) fn locations() -> Result<(PathBuf, PathBuf), Failure> {
    Ok((
        local_program(r"omp\omp.exe")?,
        local_program(r"CatalyTools\omp-19.6.0\omp.exe")?,
    ))
}

pub(super) async fn download(exe: &Path) -> Result<(), String> {
    windows_download::install(
        "https://github.com/can1357/oh-my-pi/releases/download/v19.6.0/omp-windows-x64.exe",
        OMP_DIGEST,
        OMP_SIZE,
        exe,
    )
    .await
}

// Include the repair directories created by interactive setup. A different spelling of the
// managed path in PATH or the config must not bypass the pin before `--version`.
fn under_tools(path: &Path, tools: &Path) -> bool {
    let mut parts = path.components();
    tools.components().all(|dir| {
        parts
            .next()
            .is_some_and(|part| part.as_os_str().eq_ignore_ascii_case(dir.as_os_str()))
    })
}

pub(super) fn trusted(path: &Path, managed: &Path) -> bool {
    let Some(tools) = managed.ancestors().nth(2) else {
        return false;
    };
    if !path.is_absolute() || path.to_str().is_none() {
        return false;
    }
    if !under_tools(path, tools) {
        let Ok(target) = path.canonicalize() else {
            return false;
        };
        match tools.canonicalize() {
            Ok(root) if under_tools(path, &root) || under_tools(&target, &root) => {}
            Ok(_) => return true,
            Err(err) => return err.kind() == std::io::ErrorKind::NotFound,
        }
    }
    windows_download::matches_pin(path, OMP_DIGEST, OMP_SIZE)
}

pub(super) fn prepare() -> Result<(), Failure> {
    let paths = Paths::from_env().map_err(|err| Failure::Refused(err.to_string()))?;
    owner_only(&paths)?;
    frame('G', "omp-check")?;
    let setting = config::load(&paths.config_file)
        .map_err(|_| {
            Failure::Refused(
                "Cannot read Cataly’s settings safely. Check the configuration before preparing OMP."
                    .into(),
            )
        })?
        .omp
        .path;
    let (local, managed) = locations()?;
    let resolved = omp::resolve(&setting).filter(|path| path.is_absolute());
    let candidate = resolved
        .as_deref()
        .or_else(|| local.is_file().then_some(local.as_path()));
    block_on(ensure(candidate, &local, &managed))?;
    frame('G', "omp-ready")
}

async fn ensure(candidate: Option<&Path>, local: &Path, managed: &Path) -> Result<(), Failure> {
    if let Some(path) = candidate
        && trusted(path, managed)
        && omp_problem(omp::probe::version(path).await.ok()).is_none()
    {
        return Ok(());
    }
    if candidate != Some(managed)
        && windows_download::matches_pin(managed, OMP_DIGEST, OMP_SIZE)
        && omp_problem(omp::probe::version(managed).await.ok()).is_none()
    {
        return Ok(());
    }

    // An unsupported configured/PATH executable shadows the local slot in prepare_omp. Only
    // the known managed slot will be offered then. A unique repair path would be orphaned.
    let destination = if candidate.is_none() && omp_location_free(local) {
        local
    } else if omp_location_free(managed) {
        managed
    } else {
        return Err(Failure::Refused(
            "No compatible OMP was found and Setup cannot install one without replacing existing files. Repair OMP in Cataly Setup instead."
                .into(),
        ));
    };
    download(destination).await.map_err(Failure::Refused)?;
    if let Some(reason) = omp_problem(omp::probe::version(destination).await.ok()) {
        return Err(Failure::Refused(format!(
            "OMP was installed but failed its version check. {reason} Cataly’s settings were not changed."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_tree_includes_case_variants_and_repairs_but_not_similarly_named_folders() {
        let tools = Path::new(r"C:\Local\CatalyTools");
        assert!(under_tools(
            Path::new(r"c:/LOCAL/catalytools/omp-repair/OMP.EXE"),
            tools
        ));
        assert!(!under_tools(
            Path::new(r"C:\Local\CatalyToolsBackup\omp\omp.exe"),
            tools
        ));
        assert!(!under_tools(Path::new(r"C:\Local\omp\omp.exe"), tools));
    }
}
