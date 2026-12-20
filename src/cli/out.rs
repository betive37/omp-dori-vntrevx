//! The CLI's only writers to stdout and stderr. A closed pipe is not an error worth reporting.

use std::io::{ErrorKind, IoSlice, Write};

/// Writes text to stdout as it is.
pub(crate) fn text(s: &str) {
    let _ = std::io::stdout().lock().write_all(s.as_bytes());
}

/// Writes a question without a line end and flushes it, so it shows before the answer is typed.
pub(crate) fn prompt(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// Writes one line to stdout.
pub(crate) fn line(s: &str) {
    #[cfg(windows)]
    if wizard_active() {
        // A Discord display name or other setup output must never form a control record.
        let _ = write_line(&mut std::io::stdout().lock(), &s.replace('\x1e', ""));
        return;
    }
    let _ = write_line(&mut std::io::stdout().lock(), s);
}

#[cfg(windows)]
static WIZARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn wizard_active() -> bool {
    #[cfg(windows)]
    {
        WIZARD.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
pub(super) fn enable_wizard() {
    WIZARD.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Private one-line GUI record: RS, type, space, then UTF-8 text. External names cannot frame one.
#[cfg(windows)]
pub(super) fn wizard_frame(kind: char, text: &str) -> std::io::Result<()> {
    let text = text.replace(['\r', '\n', '\x1e'], " ");
    write_line(&mut std::io::stdout().lock(), &format!("\x1e{kind} {text}"))
}

#[cfg(windows)]
pub(super) fn wizard_link(url: &str) {
    if wizard_active() {
        let _ = wizard_frame('L', url);
    }
}

/// Writes and flushes one line, reporting failures to the caller.
pub(super) fn write_line(out: &mut impl Write, s: &str) -> std::io::Result<()> {
    // Include the delimiter in the same system call even for lines too large
    // for stdout's line buffer. A short write may stop before the newline.
    let mut parts = &mut [IoSlice::new(s.as_bytes()), IoSlice::new(b"\n")][..];
    while !parts.is_empty() {
        match out.write_vectored(parts) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => IoSlice::advance_slices(&mut parts, n),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    out.flush()
}

/// Writes one JSON value as a line to stdout.
pub(crate) fn json(value: &serde_json::Value) {
    let _ = write_json(&mut std::io::stdout().lock(), value);
}

/// Writes and flushes one JSON line, reporting failures to the caller.
pub(super) fn write_json(out: &mut impl Write, value: &serde_json::Value) -> std::io::Result<()> {
    write_line(out, &serde_json::to_string(value).unwrap_or_default())
}

/// Writes one line to stderr.
pub(crate) fn error_line(s: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(s.as_bytes());
    let _ = err.write_all(b"\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_and_short_writes_preserve_the_entire_line() {
        #[derive(Default)]
        struct Short {
            interrupted: bool,
            flushed: Vec<u8>,
            pending: Vec<u8>,
        }
        impl Write for Short {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if !std::mem::replace(&mut self.interrupted, true) {
                    return Err(ErrorKind::Interrupted.into());
                }
                let n = bytes.len().min(2);
                self.pending.extend_from_slice(bytes.split_at(n).0);
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.flushed.append(&mut self.pending);
                Ok(())
            }
        }
        let mut out = Short::default();
        write_line(&mut out, "가나").unwrap();
        write_line(&mut out, "").unwrap();
        assert_eq!(out.flushed, "가나\n\n".as_bytes());
    }
}
