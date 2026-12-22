//! A Cataly installed by npm or Bun: the `cataly` package's launcher runs the binary of the
//! per-target package `cataly-<target>`, which holds the binary and its extension side by side.
//! A global install through the same package manager replaces that folder in place, so its path
//! stays valid across versions: the user service runs the binary there, and OMP's extension link
//! points at the extension there. `cataly update` hands the upgrade to the package manager that
//! installed it, found from the folder's place.
//!
//! ```text
//! npm  <prefix>/lib/node_modules/cataly/node_modules/cataly-<target>/{cataly, cataly.ts}
//!      <prefix>/lib/node_modules/cataly-<target>/...                 (hoisted)
//!      <prefix>/node_modules/...                                   (Windows)
//! Bun  <BUN_INSTALL>/install/global/node_modules/cataly-<target>/...
//! ```

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::command::{Exit, KILL_GRACE, Output, Spec, run};
use super::install::BINARY;
#[cfg(unix)]
use super::install::EXTENSION;
use super::release::TARGET;

#[cfg(windows)]
mod windows;

/// The npm name of the package carrying the binary and the extension.
pub(crate) const NAME: &str = "cataly";
/// A package manager's install: download and unpack, bounded.
const INSTALL_TIMEOUT: Duration = Duration::from_mins(5);
const INSTALL_OUTPUT: u64 = 256 * 1024;
/// What a package manager needs from the owner's shell besides the variables every child gets:
/// its own settings, proxies and certificates.
pub(crate) const MANAGER_ENV: [&str; 12] = [
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "NPM_CONFIG_USERCONFIG",
    "NPM_CONFIG_REGISTRY",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
];

/// The [`MANAGER_ENV`] settings whose value is a URL, which can carry a login.
const URL_ENV: [&str; 5] = [
    "NPM_CONFIG_REGISTRY",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "https_proxy",
    "http_proxy",
];

/// The query parameters that carry a credential, by their exact names: OAuth's bearer token (RFC
/// 6750), npm's own login settings, GitLab's tokens, the signed URLs of AWS, Google Cloud and Azure,
/// and the plain names registries take a token or key under.
const LOGIN_PARAMS: [&str; 19] = [
    "access_token",
    "_auth",
    "_authToken",
    "_password",
    "npm_authToken",
    "private_token",
    "job_token",
    "Signature",
    "X-Amz-Credential",
    "X-Amz-Security-Token",
    "X-Amz-Signature",
    "X-Goog-Credential",
    "X-Goog-Signature",
    "sig",
    "auth",
    "token",
    "key",
    "api_key",
    "password",
];

/// Whether the setting `name` gives the package manager a login: user information before its URL's
/// host, or a query parameter that carries one ([`LOGIN_PARAMS`]). An `@` in the path or in another
/// parameter is no login. A proxy may leave out the scheme.
fn holds_login(name: &str, value: &str) -> bool {
    if !URL_ENV.contains(&name) {
        return false;
    }
    let value = value.trim_start();
    let scheme = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    };
    let rest = value
        .split_once(':')
        .filter(|(before, after)| scheme(before) && after.starts_with(['/', '\\']))
        .map_or(value, |(_, after)| after)
        .trim_start_matches(['/', '\\']);
    let (authority, after) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    // No host holds an `@`, encoded or not.
    if authority.contains('@') || authority.contains("%40") {
        return true;
    }
    // What follows a host's `:` is a port. Anything else there is the start of a password whose own
    // `/`, `?` or `#` was left unencoded, with the `@` that ends it further on.
    let port = authority
        .rsplit(']')
        .next()
        .and_then(|host| host.split_once(':'));
    let is_port = |port: &str| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    if after.contains('@') && port.is_some_and(|(_, port)| !is_port(port)) {
        return true;
    }
    after
        .split(['?', '&', ';', '#'])
        .skip(1)
        .filter_map(|parameter| parameter.split_once('='))
        .any(|(name, _)| names_login(name))
}

/// Whether a URL's query parameter `name`, percent-decoded, is one of [`LOGIN_PARAMS`].
fn names_login(name: &str) -> bool {
    let mut parts = name.split('%');
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let byte = part.get(..2).and_then(|x| u8::from_str_radix(x, 16).ok());
        plain.push(byte.map_or('%', char::from));
        plain.push_str(byte.and_then(|_| part.get(2..)).unwrap_or(part));
    }
    LOGIN_PARAMS.contains(&plain.as_str())
}

/// Validates one forwarded environment value without quoting it on failure.
pub(crate) fn check_env_value(name: &str, value: &OsStr, utf8: bool) -> Result<(), String> {
    if value.as_encoded_bytes().contains(&0) {
        return Err(format!("environment variable {name} contains a NUL byte"));
    }
    if utf8 && value.to_str().is_none() {
        return Err(format!("environment variable {name} is not valid UTF-8"));
    }
    Ok(())
}

/// Reads the present [`MANAGER_ENV`] settings from `var`, refusing one that cannot be passed
/// lossless to the package manager without naming its value.
pub(crate) fn manager_env(
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<Vec<(&'static str, String)>, String> {
    let mut values = Vec::new();
    for name in MANAGER_ENV {
        let Some(value) = var(name) else {
            continue;
        };
        check_env_value(name, &value, true)?;
        let text = value
            .into_string()
            .map_err(|_| format!("environment variable {name} is not valid UTF-8"))?;
        values.push((name, text));
    }
    Ok(values)
}

/// Masks every non-empty value from `values` in `output`. Of output kept only in part, `cut_start`
/// also masks the rest of a value it starts within, `cut_end` the beginning of one it ends within.
/// Mask before picking a line, since a value may hold line breaks.
pub(crate) fn mask_output<'a>(
    output: &[u8],
    values: impl IntoIterator<Item = &'a str>,
    cut_start: bool,
    cut_end: bool,
) -> String {
    let mut spans = Vec::new();
    for value in values.into_iter().map(str::as_bytes) {
        if value.is_empty() {
            continue;
        }
        let found = output.windows(value.len()).enumerate();
        spans.extend(
            found
                .filter(|(_, seen)| *seen == value)
                .map(|(at, _)| (at, at + value.len())),
        );
        let rest = |n: &usize| output.starts_with(value.split_at(value.len() - n).1);
        let beginning = |n: &usize| output.ends_with(value.split_at(*n).0);
        if cut_start && let Some(n) = (1..value.len()).rev().find(rest) {
            spans.push((0, n));
        }
        if cut_end && let Some(n) = (1..value.len()).rev().find(beginning) {
            spans.push((output.len() - n, output.len()));
        }
    }
    spans.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
    let plain =
        |from: usize, to: usize| String::from_utf8_lossy(output.get(from..to).unwrap_or_default());
    let mut out = String::with_capacity(output.len());
    let mut copied = 0;
    for (start, end) in spans {
        if start >= copied {
            out.push_str(&plain(copied, start));
            out.push_str(crate::sys::secrets::MASK);
        }
        copied = copied.max(end);
    }
    out.push_str(&plain(copied, output.len()));
    out
}

/// The package manager that installed Cataly, and where it installs globally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Manager {
    /// npm, with its global prefix.
    Npm { prefix: PathBuf },
    /// Bun, with its install folder (`BUN_INSTALL`).
    Bun { home: PathBuf },
}

impl Manager {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Npm { .. } => "npm",
            Self::Bun { .. } => "bun",
        }
    }

    /// The command the owner would type to install `version` globally.
    pub(crate) fn install_hint(&self, version: &str) -> String {
        match self {
            Self::Npm { .. } => format!("npm install --global {NAME}@{version}"),
            Self::Bun { .. } => format!("bun add --global {NAME}@{version}"),
        }
    }

    /// The command that removes the global install.
    pub(crate) fn remove_hint(&self) -> String {
        match self {
            Self::Npm { .. } => format!("npm uninstall --global {NAME}"),
            Self::Bun { .. } => format!("bun remove --global {NAME}"),
        }
    }

    /// The argument list and extra environment that install `version` into this same place:
    /// the executable found on PATH, else the one beside the install.
    fn install_command(&self, version: &str) -> (Vec<String>, Vec<(&'static str, String)>) {
        let spec = format!("{NAME}@{version}");
        let executable = |name: &str, beside: PathBuf| {
            crate::omp::resolve(name)
                .unwrap_or(beside)
                .display()
                .to_string()
        };
        match self {
            Self::Npm { prefix } => {
                #[cfg(unix)]
                let mut argv = vec![executable("npm", prefix.join("bin/npm"))];
                #[cfg(windows)]
                let mut argv = windows::npm_command(prefix);
                argv.extend([
                    "install".into(),
                    "--global".into(),
                    "--prefix".into(),
                    prefix.display().to_string(),
                    spec,
                ]);
                (argv, Vec::new())
            }
            Self::Bun { home } => (
                vec![
                    executable(
                        "bun",
                        home.join(if cfg!(windows) {
                            "bin/bun.exe"
                        } else {
                            "bin/bun"
                        }),
                    ),
                    "add".into(),
                    "--global".into(),
                    spec,
                ],
                vec![("BUN_INSTALL", home.display().to_string())],
            ),
        }
    }

    /// Why installing `version` failed when the manager had a login ([`holds_login`]): nothing of
    /// what it said, which can hold any part of that login in any form.
    fn failed_unquoted(&self, version: &str, exit: Exit) -> String {
        let how = match exit {
            Exit::Code(code) => format!("exit status {code}"),
            Exit::Signal(signal) => format!("signal {signal}"),
            Exit::Unknown => "no exit status".to_owned(),
        };
        let look = match self {
            Self::Npm { .. } => "those settings and npm's debug log (`_logs` in its cache folder)",
            Self::Bun { .. } => "those settings",
        };
        format!(
            "`{}` failed with {how}; its output is not shown because a registry or proxy setting \
             holds a login; to see why, check {look} on this computer and keep what you find \
             private",
            self.install_hint(version)
        )
    }

    /// Installs `version` globally through this package manager.
    pub(crate) async fn install(&self, version: &str) -> Result<(), String> {
        let (argv, own) = self.install_command(version);
        let manager_values = manager_env(|k| std::env::var_os(k))?;
        let env: Vec<(&str, &str)> = manager_values
            .iter()
            .chain(&own)
            .map(|(k, v)| (*k, v.as_str()))
            .collect();
        let name = self.name();
        let done = run(&Spec {
            argv: &argv,
            cwd: None,
            env: &env,
            timeout: INSTALL_TIMEOUT,
            kill_grace: KILL_GRACE,
            output_cap: INSTALL_OUTPUT,
            output: Output::Capture,
        })
        .await
        .map_err(|e| format!("{name} did not run: {e}"))?;
        if done.timed_out {
            return Err(format!("{name} did not finish within 5 minutes"));
        }
        if done.success() {
            return Ok(());
        }
        if env.iter().any(|(name, value)| holds_login(name, value)) {
            return Err(self.failed_unquoted(version, done.exit));
        }
        let said = mask_output(
            &done.stderr,
            manager_values.iter().map(|(_, v)| v.as_str()),
            false,
            done.truncated,
        );
        let last = said
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no message");
        Err(format!("`{}` failed: {last}", self.install_hint(version)))
    }
}

/// Cataly as a package install: the per-target package folder and, when its place says so, the
/// package manager that put it there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Package {
    /// `.../node_modules/cataly-<target>`.
    pub(crate) dir: PathBuf,
    pub(crate) manager: Option<Manager>,
}

impl Package {
    /// The running binary's package, when it runs from one.
    pub(crate) fn of_running() -> Option<Self> {
        let exe = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .ok()?;
        Self::at(&exe)
    }

    /// The package `exe` belongs to, when it is `.../node_modules/cataly-<target>/cataly`.
    pub(crate) fn at(exe: &Path) -> Option<Self> {
        let dir = exe.parent()?;
        let folder = format!("{NAME}-{TARGET}");
        if exe.file_name()? != BINARY || dir.file_name()? != folder.as_str() {
            return None;
        }
        let modules = dir.parent().filter(|m| named(m, "node_modules"))?;
        Some(Self {
            dir: dir.to_path_buf(),
            manager: manager(modules),
        })
    }

    pub(crate) fn binary(&self) -> PathBuf {
        self.dir.join(BINARY)
    }

    #[cfg(unix)]
    pub(crate) fn extension(&self) -> PathBuf {
        self.dir.join(EXTENSION)
    }

    /// Points OMP's extension link at this package's extension: made when absent, replaced when
    /// it is a link that does not hold this binary's bridge (a removed or older install), left
    /// alone when it already does. Anything that is not a link is not Cataly's and is refused.
    pub(crate) fn link_extension(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            windows_extension(self, Some(crate::omp::extension::file().as_bytes()), false)
        }
        #[cfg(unix)]
        {
            link_extension_at(&crate::omp::extension::link()?, &self.extension())
        }
    }

    /// Removes OMP's extension link when it points at this package.
    pub(crate) fn unlink_extension(&self) -> Result<(), String> {
        #[cfg(windows)]
        {
            if let Some(manager) = &self.manager {
                manager.clean_images();
            }
            windows_extension(self, None, false)
        }
        #[cfg(unix)]
        {
            let link = crate::omp::extension::link()?;
            if std::fs::read_link(&link).ok().as_deref() == Some(self.extension().as_path()) {
                std::fs::remove_file(&link).map_err(|e| format!("{}: {e}", link.display()))?;
            }
            Ok(())
        }
    }
}

fn named(path: &Path, name: &str) -> bool {
    path.file_name() == Some(OsStr::new(name))
}

/// The package manager whose global layout holds `modules` (the `node_modules` folder above the
/// per-target package).
fn manager(modules: &Path) -> Option<Manager> {
    let up = modules.parent()?;
    #[cfg(unix)]
    if named(up, "global") {
        let install = up.parent().filter(|i| named(i, "install"))?;
        return Some(Manager::Bun {
            home: install.parent()?.to_path_buf(),
        });
    }
    #[cfg(windows)]
    {
        let prefix = if named(up, NAME) {
            up.parent().filter(|o| named(o, "node_modules"))?.parent()?
        } else {
            up
        };
        windows::manager(prefix)
    }
    // npm: hoisted into `<prefix>/lib/node_modules`, or nested under the `cataly` package there.
    #[cfg(unix)]
    {
        let lib = if named(up, "lib") {
            up
        } else if named(up, NAME) {
            let outer = up.parent().filter(|o| named(o, "node_modules"))?;
            outer.parent().filter(|l| named(l, "lib"))?
        } else {
            return None;
        };
        Some(Manager::Npm {
            prefix: lib.parent()?.to_path_buf(),
        })
    }
}

#[cfg(unix)]
fn link_extension_at(link: &Path, target: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(link) {
        Ok(meta) if !meta.file_type().is_symlink() => {
            return Err(format!(
                "{} exists and is not Cataly's link; move it away first",
                link.display()
            ));
        }
        Ok(_) if std::fs::read(link).ok() == std::fs::read(target).ok() => return Ok(()),
        _ => {}
    }
    let dir = link.parent().ok_or("the extension link has no folder")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let part = dir.join(format!(".{}.part", super::install::EXTENSION));
    let _ = std::fs::remove_file(&part);
    std::os::unix::fs::symlink(target, &part).map_err(|e| format!("{}: {e}", part.display()))?;
    std::fs::rename(&part, link).map_err(|e| format!("{}: {e}", link.display()))
}

#[cfg(windows)]
fn windows_extension(package: &Package, bytes: Option<&[u8]>, refresh: bool) -> Result<(), String> {
    use crate::sys::fs::{create_atomic, read_private, write_atomic};
    use crate::sys::release::EXTENSION_MAX;

    let layout = super::install::Layout::from_env(None)?;
    let paths = crate::sys::paths::Paths::from_env().map_err(|e| e.to_string())?;
    let config_dir = paths
        .config_file
        .parent()
        .ok_or("the config has no folder")?;
    let receipt = config_dir.join("package-extension.json");
    let link = std::path::absolute(&layout.extension).map_err(|e| e.to_string())?;
    let saved: Option<(PathBuf, PathBuf, String)> = read_private(&receipt, 64 * 1024)
        .map_err(|e| e.to_string())?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()
        .map_err(|e| format!("{}: {e}", receipt.display()))?;
    let known = saved
        .as_ref()
        .filter(|(dir, path, _)| *dir == package.dir && *path == link)
        .map(|(_, _, hash)| hash.as_str());
    // An update only refreshes a bridge this package already manages. First use is
    // still the hub's or worker's decision, never an implicit takeover from another install.
    if refresh && known.is_none() {
        return Ok(());
    }

    let digest =
        |bytes: &[u8]| super::hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref());
    let existing = read_private(&link, EXTENSION_MAX)
        .map_err(|e| e.to_string())?
        .as_deref()
        .map(digest);
    let Some(bytes) = bytes else {
        if existing.is_some() && existing.as_deref() == known {
            std::fs::remove_file(&link).map_err(|e| format!("{}: {e}", link.display()))?;
        }
        if known.is_some() {
            std::fs::remove_file(&receipt).map_err(|e| format!("{}: {e}", receipt.display()))?;
        }
        return Ok(());
    };
    let hash = digest(bytes);
    if existing
        .as_ref()
        .is_some_and(|h| known.is_none() || (Some(h.as_str()) != known && h != &hash))
    {
        return Err(format!(
            "{} exists and is not Cataly's package extension; move it away first",
            link.display()
        ));
    }
    crate::sys::fs::ensure_private_dir(config_dir).map_err(|e| e.to_string())?;
    crate::omp::extension::prepare_windows_parent(&link)?;
    let next = serde_json::to_vec(&(&package.dir, &link, &hash)).map_err(|e| e.to_string())?;
    if existing.is_none() {
        write_atomic(&receipt, &next).map_err(|e| e.to_string())?;
        create_atomic(&link, bytes).map_err(|e| e.to_string())?;
    } else {
        if existing.as_deref() != Some(hash.as_str()) {
            write_atomic(&link, bytes).map_err(|e| e.to_string())?;
        }
        write_atomic(&receipt, &next).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::sys::fs::tests::scratch;

    fn exe(base: &str) -> PathBuf {
        Path::new(base)
            .join(format!("{NAME}-{TARGET}"))
            .join(BINARY)
    }

    #[test]
    fn finds_the_package_and_its_manager_from_the_path() {
        let npm = Package::at(&exe("/usr/local/lib/node_modules/cataly/node_modules")).unwrap();
        assert_eq!(
            npm.manager,
            Some(Manager::Npm {
                prefix: "/usr/local".into()
            })
        );
        assert_eq!(
            npm.binary(),
            exe("/usr/local/lib/node_modules/cataly/node_modules")
        );
        let hoisted = Package::at(&exe("/opt/n/lib/node_modules")).unwrap();
        assert_eq!(
            hoisted.manager,
            Some(Manager::Npm {
                prefix: "/opt/n".into()
            })
        );
        let bun = Package::at(&exe("/home/u/.bun/install/global/node_modules")).unwrap();
        assert_eq!(
            bun.manager,
            Some(Manager::Bun {
                home: "/home/u/.bun".into()
            })
        );
        assert_eq!(bun.extension(), bun.dir.join(EXTENSION));
        let local = Package::at(&exe("/work/app/node_modules")).unwrap();
        assert_eq!(local.manager, None, "a project's own node_modules");

        for other in [
            PathBuf::from("/home/u/.local/share/cataly/versions/0.2.0/cataly"),
            PathBuf::from("/x/node_modules/cataly-other/cataly"),
            Path::new("/x/lib")
                .join(format!("{NAME}-{TARGET}"))
                .join(BINARY),
            Path::new("/x/node_modules")
                .join(format!("{NAME}-{TARGET}"))
                .join("other"),
        ] {
            assert_eq!(Package::at(&other), None, "{}", other.display());
        }
    }

    #[test]
    fn install_commands_target_the_same_place() {
        let npm = Manager::Npm {
            prefix: "/p".into(),
        };
        let (argv, env) = npm.install_command("0.3.0");
        assert_eq!(
            argv.get(1..).unwrap(),
            ["install", "--global", "--prefix", "/p", "cataly@0.3.0"]
        );
        assert_eq!(env, Vec::<(&str, String)>::new());
        let bun = Manager::Bun { home: "/b".into() };
        let (argv, env) = bun.install_command("0.3.0");
        assert_eq!(argv.get(1..).unwrap(), ["add", "--global", "cataly@0.3.0"]);
        assert_eq!(env, [("BUN_INSTALL", "/b".to_string())]);
        assert_eq!(bun.remove_hint(), "bun remove --global cataly");
    }

    #[test]
    fn the_extension_link_follows_the_package() {
        let dir = scratch("package-link");
        let link = dir.join("agent/extensions/cataly.ts");
        let (old, new) = (dir.join("old.ts"), dir.join("new.ts"));
        std::fs::write(&old, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        link_extension_at(&link, &old).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), old);
        link_extension_at(&link, &new).unwrap();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            new,
            "a stale link is replaced"
        );
        std::fs::write(&old, "new").unwrap();
        link_extension_at(&link, &old).unwrap();
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            new,
            "a link holding the same bridge stays"
        );
        std::fs::remove_file(&link).unwrap();
        std::fs::write(&link, "mine").unwrap();
        assert!(link_extension_at(&link, &new).is_err());
        assert_eq!(std::fs::read(&link).unwrap(), b"mine");
    }
}

#[cfg(test)]
mod env_tests {
    use super::*;

    fn invalid_utf8() -> OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            OsString::from_vec(vec![b's', b'e', b'c', 0xff, b'1'])
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt as _;
            OsString::from_wide(&[u16::from(b's'), 0xd800, u16::from(b'1')])
        }
    }

    #[test]
    fn manager_env_keeps_only_the_allowlist_and_rejects_unforwardable_values() {
        let cases = [
            ("NPM_CONFIG_REGISTRY", "https://reg.invalid/"),
            ("HTTPS_PROXY", "http://u:pw@127.0.0.1:8080"),
            ("NO_PROXY", ""),
            ("XDG_CONFIG_HOME", "/cfg"),
            ("OPENAI_API_KEY", "sk-ignored"),
            ("PATH", "/bin"),
        ];
        let mut reversed = cases;
        reversed.reverse();
        for table in [&cases[..], &reversed[..]] {
            let got = manager_env(|key| {
                table
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| OsString::from(value))
            })
            .unwrap();
            assert_eq!(
                got,
                [
                    ("XDG_CONFIG_HOME", "/cfg".to_string()),
                    ("NPM_CONFIG_REGISTRY", "https://reg.invalid/".to_string()),
                    ("HTTPS_PROXY", "http://u:pw@127.0.0.1:8080".to_string()),
                    ("NO_PROXY", String::new()),
                ]
            );
        }

        let mut rev_names = MANAGER_ENV;
        rev_names.reverse();
        for names in [&MANAGER_ENV[..], &rev_names[..]] {
            for &bad in names {
                for (raw, forbidden) in [
                    (invalid_utf8(), "sec"),
                    (OsString::from("tok-before\0tok-after"), "tok-"),
                ] {
                    let err = manager_env(|key| {
                        if key == bad {
                            Some(raw.clone())
                        } else {
                            Some(OsString::from("ok"))
                        }
                    })
                    .unwrap_err();
                    assert!(err.contains(bad), "{err}");
                    assert!(!err.contains(forbidden), "{err}");
                }
            }
        }
    }

    /// A login is told from where it stands in a setting's URL, never from words elsewhere in it.
    #[test]
    fn only_a_url_setting_with_a_login_silences_the_manager() {
        let urls = [
            "NPM_CONFIG_REGISTRY",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "https_proxy",
            "http_proxy",
        ];
        let values = [
            ("https://user:pw@h.invalid/r/", true),
            ("https://user:p%40w@h.invalid/r/", true),
            ("https://user:pw%40h.invalid/r/", true),
            ("https://tok@h.invalid/", true),
            ("https://:pw@h.invalid/", true),
            ("https:/user:pw@h.invalid/", true),
            ("http://user:pw@[::1]:8080", true),
            ("http://DOMAIN\\user:pw@h.invalid:8080", true),
            ("\"http://user:pw@h.invalid:8080\"", true),
            ("user:pw@h.invalid:8080", true),
            ("//user:pw@h.invalid:8080", true),
            ("user:pw@h.invalid/?next=http://x.invalid", true),
            ("http://user:p/w@h.invalid:8080", true),
            ("http://user:p?w@h.invalid:8080", true),
            ("http://user:p#w@h.invalid:8080", true),
            ("https://h.invalid/r/?auth=tok", true),
            ("https://h.invalid/r/?key=tok", true),
            ("https://h.invalid/r/?a=b&npm_auth%54oken=tok", true),
            ("https://h.invalid/r/?X-Amz-Signature=tok", true),
            ("https://h.invalid/r/?a=b&job%5ftoken=tok", true),
            ("https://h.invalid/r/?Expires=1&%53ignature=tok", true),
            ("https://h.invalid/r/#access_token=tok", true),
            ("https://h.invalid/@scope/", false),
            ("https://h.invalid:443/@scope/", false),
            ("https://[::1]/@scope/", false),
            ("http://[::1]:8080/@scope/", false),
            ("h.invalid/@scope/", false),
            ("https://h.invalid/r/?channel=a@b", false),
            ("https://h.invalid/r/?keyword=token&sort_key=auth", false),
            ("https://h.invalid/r/?100%=x&design=secret", false),
            ("https://h.invalid/r/?publictoken=a@b", false),
            ("https://h.invalid/r/?public%74oken=x", false),
            ("https://h.invalid/r/?author=a@b", false),
            ("https://h.invalid/r/?not-a-password=x", false),
            ("https://h.invalid/r/?accesstoken=x&to-ken=x", false),
            ("https://h.invalid/r/?oauth=x&monkey=x", false),
            ("https://h.invalid/token/secret/", false),
            ("http://password.invalid:8080", false),
            ("h.invalid:8080", false),
            ("", false),
        ];
        for name in MANAGER_ENV.iter().chain(MANAGER_ENV.iter().rev()) {
            for (value, login) in values.iter().chain(values.iter().rev()) {
                let expected = *login && urls.contains(name);
                assert_eq!(holds_login(name, value), expected, "{name}={value}");
            }
        }
    }

    /// Each login parameter counts by its whole name, however it is encoded; a longer name does not.
    #[test]
    fn a_query_parameter_is_a_login_only_by_its_exact_name() {
        for name in LOGIN_PARAMS.iter().chain(LOGIN_PARAMS.iter().rev()) {
            let encoded: Vec<_> = name.bytes().map(|b| format!("%{b:02x}")).collect();
            for (written, login) in [
                ((*name).to_owned(), true),
                (encoded.concat(), true),
                (format!("x{name}"), false),
                (format!("{name}x"), false),
            ] {
                let value = format!("https://h.invalid/r/?a=b&{written}=x");
                let seen = holds_login("NPM_CONFIG_REGISTRY", &value);
                assert_eq!(seen, login, "{value}");
            }
        }
    }

    #[test]
    fn an_unquoted_failure_names_the_command_and_how_it_ended() {
        let npm = Manager::Npm {
            prefix: "/p".into(),
        };
        let bun = Manager::Bun { home: "/b".into() };
        for (exit, how) in [
            (Exit::Code(1), "exit status 1"),
            (Exit::Signal(9), "signal 9"),
            (Exit::Unknown, "no exit status"),
        ] {
            for (manager, command, look) in [
                (
                    &npm,
                    "npm install --global cataly@0.3.0",
                    "those settings and npm's debug log (`_logs` in its cache folder)",
                ),
                (&bun, "bun add --global cataly@0.3.0", "those settings"),
            ] {
                assert_eq!(
                    manager.failed_unquoted("0.3.0", exit),
                    format!(
                        "`{command}` failed with {how}; its output is not shown because a registry \
                         or proxy setting holds a login; to see why, check {look} on this \
                         computer and keep what you find private"
                    )
                );
            }
        }
    }

    #[derive(Clone, Copy)]
    struct MaskCase {
        input: &'static str,
        secrets: &'static [&'static str],
        expected: &'static str,
    }

    #[test]
    fn mask_output_hides_overlapping_and_reversed_manager_values() {
        let cases = [
            MaskCase {
                input: "registry down",
                secrets: &[""],
                expected: "registry down",
            },
            MaskCase {
                input: "connect http://proxy:secret@host:8080 failed",
                secrets: &["http://proxy", "http://proxy:secret@host:8080"],
                expected: "connect [masked] failed",
            },
            MaskCase {
                input: "err xabcdefy end",
                secrets: &["abcd", "cdef"],
                expected: "err x[masked]y end",
            },
            MaskCase {
                input: "reg https://tok@r.invalid and ca /sec/ca.pem",
                secrets: &["/sec/ca.pem", "https://tok@r.invalid", ""],
                expected: "reg [masked] and ca [masked]",
            },
        ];
        let mut reversed_cases = cases;
        reversed_cases.reverse();
        for list in [&cases[..], &reversed_cases[..]] {
            for case in list {
                let mut rev_secrets = case.secrets.to_vec();
                rev_secrets.reverse();
                for order in [case.secrets, rev_secrets.as_slice()] {
                    let masked =
                        mask_output(case.input.as_bytes(), order.iter().copied(), false, false);
                    assert_eq!(masked, case.expected);
                    for secret in order.iter().copied().filter(|s| !s.is_empty()) {
                        assert!(!masked.contains(secret), "{masked}");
                    }
                }
            }
        }
    }

    /// Output cut at every byte within a value, also inside a character or after a line break,
    /// shows nothing of it; the text around it stays.
    #[test]
    fn mask_output_hides_a_value_cut_at_either_end() {
        for secret in ["http://u:pw@h:8080/가", "/ca/one\ntoken-two", "aXaXa"] {
            let whole = format!("<<{secret}>>");
            let (start, end) = (2, 2 + secret.len());
            let bytes = whole.as_bytes();
            for order in [["zz", secret], [secret, "zz"]] {
                for at in 0..=bytes.len() {
                    let (head, tail) = bytes.split_at(at);
                    let head = mask_output(head, order, false, true);
                    let tail = mask_output(tail, order, true, false);
                    let (want_head, want_tail) = if at <= start {
                        (&whole[..at], format!("{}[masked]>>", &whole[at..start]))
                    } else if at < end {
                        ("<<[masked]", "[masked]>>".to_owned())
                    } else {
                        ("", whole[at..].to_owned())
                    };
                    assert_eq!(tail, want_tail, "{secret:?} at {at}");
                    if at < end {
                        assert_eq!(head, want_head, "{secret:?} at {at}");
                    } else {
                        assert_eq!(head, format!("<<[masked]{}", &whole[end..at]));
                    }
                }
            }
        }
    }
}
