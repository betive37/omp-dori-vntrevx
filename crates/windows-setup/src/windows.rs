use std::env;
use std::io::{self, BufRead, BufReader, Write as _};
use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::Sender;
use std::thread;

use crate::status::Progress;

use winsafe::{self as win, co, prelude::*};

#[path = "onboarding.rs"]
mod onboarding;
#[path = "wizard.rs"]
mod wizard;

const TITLE: &str = "Cataly Setup";
const BOOTSTRAP: &str = include_str!(concat!(env!("OUT_DIR"), "/install.ps1"));
// Set by build-windows-setup.ps1. No executable arguments can change the predetermined
// release tag, fixture directory or keys. The bootstrap owns all verification.
const ARGUMENTS: Option<&str> = option_env!("CATALY_SETUP_ARGUMENTS");
const FIXTURE: bool = option_env!("CATALY_SETUP_FIXTURE_BOOTSTRAP").is_some();
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DRIVER: &str = "try {
    $source = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.Encoding]::UTF8)
    $ErrorActionPreference = 'Stop'
    & ([ScriptBlock]::Create($source.ReadToEnd()))
    exit 0
} catch {
    $message = [Text.Encoding]::UTF8.GetBytes($_.Exception.Message + [Environment]::NewLine)
    [Console]::OpenStandardError().Write($message, 0, $message.Length)
    exit 1
}";

type Installation = Result<String, String>;

fn progress_payload(line: &[u8]) -> Option<Progress> {
    let text = str::from_utf8(line.strip_prefix(b"\x1eG ")?.strip_suffix(b"\n")?).ok()?;
    Progress::parse(text.strip_suffix('\r').unwrap_or(text))
        .filter(|stage| stage.installation(true).is_some())
}

fn capture_output(mut input: impl BufRead, progress: &Sender<Progress>) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    loop {
        let start = output.len();
        if input.read_until(b'\n', &mut output)? == 0 {
            return Ok(output);
        }
        let (_, line) = output.split_at(start);
        if line.starts_with(b"\x1e") {
            if let Some(payload) = progress_payload(line) {
                // Losing the window must not leave a running installer blocked on stdout.
                let _ = progress.send(payload);
            }
            // Even unknown or truncated private records must not enter the install log.
            output.truncate(start);
        }
    }
}

fn install(progress: Option<Sender<Progress>>, prepare_omp: bool) -> Installation {
    let arguments =
        ARGUMENTS.ok_or("This Setup does not have a release tag. Download a released copy.")?;
    let update = if !FIXTURE && onboarding::installed_version().is_some() {
        " -Update"
    } else {
        ""
    };
    let system = PathBuf::from(
        win::GetSystemDirectory()
            .map_err(|err| format!("Cannot locate Windows PowerShell: {err}"))?,
    );
    // Pin Windows PowerShell 5.1 to its inbox modules so an inherited PowerShell 7
    // PSModulePath cannot shadow Microsoft.PowerShell.Utility (e.g. Get-FileHash).
    let modules = system.join(r"WindowsPowerShell\v1.0\Modules");
    let mut command = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    let options = if progress.is_some() {
        command.env("CATALY_SETUP_PROGRESS", "1");
        if prepare_omp && !FIXTURE {
            " -SetupProgress -PrepareOmp"
        } else {
            " -SetupProgress"
        }
    } else {
        command.env_remove("CATALY_SETUP_PROGRESS");
        ""
    };
    let mut child = command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            DRIVER,
        ])
        .env("PSModulePath", modules)
        .current_dir(&system)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Cannot run Windows PowerShell: {err}"))?;

    // Start the reader only after spawning PowerShell and before giving it the script.
    // wait_with_output drains stderr concurrently (and both streams for /silent).
    let reader = if let Some(progress) = progress {
        let stdout = child.stdout.take().ok_or("Setup output is unavailable.")?;
        Some(
            thread::Builder::new()
                .spawn(move || capture_output(BufReader::new(stdout), &progress))
                .map_err(|err| {
                    let _ = child.kill();
                    let _ = child.wait();
                    format!("Cannot start the install progress reader: {err}")
                })?,
        )
    } else {
        None
    };

    // Pass the unchanged script over a private pipe, not a temporary executable
    // file or a command line whose length limits the bootstrap's size.
    let sent = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("Windows PowerShell input pipe is missing"))
        .and_then(|mut input| {
            writeln!(
                input,
                "& {{\n{}\n}} {arguments}{update}{options}",
                BOOTSTRAP.trim_start_matches('\u{feff}')
            )
        });
    let reply = child
        .wait_with_output()
        .map_err(|err| format!("Cannot get the install result: {err}"))?;
    let stdout = match reader {
        Some(reader) => reader
            .join()
            .map_err(|_| "The install progress reader stopped unexpectedly.")?
            .map_err(|err| format!("Cannot read the install output: {err}"))?,
        None => reply.stdout,
    };
    let out = String::from_utf8(stdout)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned());
    if !reply.status.success() {
        let error = String::from_utf8_lossy(&reply.stderr);
        if error.trim().is_empty() && out.trim().is_empty() {
            return Err(format!(
                "The signed installer returned {} without an explanation.",
                reply.status
            ));
        }
        return Err(format!("{}\n{}", error.trim(), out.trim())
            .trim()
            .to_owned());
    }
    sent.map_err(|err| format!("Cannot send the signed installer bootstrap: {err}"))?;
    Ok(out)
}

pub(super) fn run() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let silent = match args.next() {
        None => false,
        Some(arg) if arg.eq_ignore_ascii_case("/silent") && args.next().is_none() => true,
        Some(_) => return ExitCode::FAILURE,
    };
    let result =
        if win::GetNativeSystemInfo().wProcessorArchitecture != co::PROCESSOR_ARCHITECTURE::AMD64 {
            Err("Cataly Setup requires x64 Windows.".into())
        } else if silent {
            install(None, false)
        } else {
            match wizard::run() {
                Ok(Some(Err(_))) => return ExitCode::FAILURE,
                Ok(Some(result)) => result,
                Ok(None) => return ExitCode::from(2),
                Err(err) => Err(format!("Cannot run the setup window: {err}")),
            }
        };
    match result {
        Ok(output) => {
            if silent {
                let _ = std::io::stdout().write_all(output.as_bytes());
            } else if FIXTURE {
                let _ = win::HWND::NULL.MessageBox(
                    "The signed Cataly fixture installed successfully.",
                    TITLE,
                    co::MB::ICONINFORMATION,
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            if silent {
                let _ = writeln!(std::io::stderr(), "{error}");
            } else {
                let _ = win::HWND::NULL.MessageBox(
                    &error,
                    "Cataly Setup could not install",
                    co::MB::ICONERROR,
                );
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn fragmented_progress_is_separate_from_installer_output() -> io::Result<()> {
        let (sender, receiver) = mpsc::channel();
        let data = b"\x1eG manifest\nfirst\r\n\x1eG signature\r\n\x1eG binary\n\x1eG bridge\n\
                     \x1eG omp-check\n\x1eG omp-download 0\n\x1eG omp-download 42\r\n\
                     \x1eG omp-download 100\n\x1eG omp-verify\n\x1eG omp-ready\n\
                     \x1eG activate\nsecond\xff\n\x1eG finishing\nlast";
        let input = BufReader::with_capacity(2, data.as_slice());
        let output = capture_output(input, &sender)?;
        assert_eq!(output, b"first\r\nsecond\xff\nlast");
        assert_eq!(
            receiver.try_iter().collect::<Vec<_>>(),
            [
                Progress::Manifest,
                Progress::Signature,
                Progress::Binary,
                Progress::Bridge,
                Progress::OmpCheck,
                Progress::Download(0),
                Progress::Download(42),
                Progress::Download(100),
                Progress::Verify,
                Progress::OmpReady,
                Progress::Activate,
                Progress::Finishing,
            ]
        );
        Ok(())
    }

    #[test]
    fn malformed_private_records_reach_neither_progress_nor_logs() -> io::Result<()> {
        let (sender, receiver) = mpsc::channel();
        let data = b"G manifest\n\x1eG omp-download 101\n\x1eG omp-download -1\n\
                     \x1eG omp-download 50 extra\n\x1eG unknown\n\x1eG \xff\n\
                     \x1eS private\n\x1eG finishing";
        assert_eq!(capture_output(data.as_slice(), &sender)?, b"G manifest\n");
        assert!(receiver.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn losing_progress_still_captures_failure_details() -> io::Result<()> {
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        let data = b"\x1eG signature\nSHA256SUMS.sig does not match\n";
        assert_eq!(
            capture_output(data.as_slice(), &sender)?,
            b"SHA256SUMS.sig does not match\n"
        );
        Ok(())
    }
}
