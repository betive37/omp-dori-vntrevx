//! The control task owns one binding. A missing pathname can be rebound without ending any
//! accepted streams. Only a fresh hub may remove a stale socket.

use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::os::unix::net::{UnixListener as Detached, UnixStream};
use std::path::{Path, PathBuf};

use tokio::net::UnixListener;
use tokio::sync::Notify;

use super::{BindError, Stream};
use crate::log;
use crate::sys::fs;

#[derive(PartialEq, Eq)]
struct Identity(u64, u64);

fn identity(path: &Path) -> io::Result<Identity> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != crate::sys::own_uid() {
        return Err(io::Error::other("not the owner's socket"));
    }
    Ok(Identity(meta.dev(), meta.ino()))
}

/// A hub or worker owns the pathname only for the lifetime of its bound socket.
pub(crate) struct Binding {
    path: PathBuf,
    id: Identity,
    socket: UnixListener,
    draining: Option<Detached>,
    reported: bool,
}

impl Binding {
    pub(crate) fn bind(path: &Path) -> Result<Self, BindError> {
        match identity(path) {
            Ok(id) => match UnixStream::connect(path) {
                Ok(_) => return Err(BindError::Live),
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
                    if identity(path).is_ok_and(|current| current == id) {
                        log::info(
                            "replacing a stale socket file",
                            &[("path", &path.display())],
                        );
                        std::fs::remove_file(path).map_err(BindError::Io)?;
                    }
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(BindError::Io(e)),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(BindError::Io(e)),
        }
        let (socket, id) = Self::create(path)?;
        Ok(Self {
            path: path.to_owned(),
            id,
            socket,
            draining: None,
            reported: false,
        })
    }

    fn create(path: &Path) -> Result<(UnixListener, Identity), BindError> {
        let socket = UnixListener::bind(path).map_err(BindError::Io)?;
        let id = identity(path).map_err(BindError::Io)?;
        if let Err(e) = fs::set_owner_only(path) {
            unlink(path, &id);
            return Err(BindError::Fs(e));
        }
        Ok((socket, id))
    }

    fn reconcile(&mut self) -> Result<(), BindError> {
        match identity(&self.path) {
            Ok(id) if id == self.id => return Ok(()),
            Ok(_) => return Err(BindError::Io(io::Error::from(ErrorKind::AlreadyExists))),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(BindError::Io(e)),
        }
        if let Some(dir) = self.path.parent() {
            fs::ensure_private_dir(dir).map_err(BindError::Fs)?;
        }
        // bind, never unlink or rename over an object that appeared after the lookup.
        let (socket, id) = Self::create(&self.path)?;
        self.id = id;
        let previous = std::mem::replace(&mut self.socket, socket);
        match previous.into_std() {
            Ok(previous) => self.draining = Some(previous),
            Err(error) => log::warn("old control queue unavailable", &[("error", &error)]),
        }
        log::info("control socket restored", &[("path", &self.path.display())]);
        Ok(())
    }

    pub(crate) async fn incoming(&self) -> io::Result<Stream> {
        self.socket.accept().await.map(|(stream, _)| stream)
    }

    pub(super) async fn accept(&mut self, check: &Notify) -> io::Result<Stream> {
        loop {
            // A client may already have connected to the old inode before it was unlinked.
            // Drain its nonblocking accept queue through the same peer and slot checks.
            if let Some(previous) = &self.draining {
                match previous.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(true)?;
                        return Stream::from_std(stream);
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => self.draining = None,
                    Err(e) => return Err(e),
                }
            }
            tokio::select! {
                accepted = self.incoming() => return accepted,
                () = check.notified() => match self.reconcile() {
                    Ok(()) => self.reported = false,
                    Err(error) if !self.reported => {
                        log::warn("control socket unavailable", &[("error", &error)]);
                        self.reported = true;
                    }
                    Err(_) => {}
                }
            }
        }
    }
}

fn unlink(path: &Path, owned: &Identity) {
    if identity(path)
        .as_ref()
        .is_ok_and(|current| current == owned)
    {
        let _ = std::fs::remove_file(path);
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        unlink(&self.path, &self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test]
    async fn a_queued_stream_survives_unlink_and_the_new_path_accepts_too() {
        let dir = fs::tests::scratch("socket-queue");
        let path = dir.join("hub.sock");
        let mut binding = Binding::bind(&path).unwrap();
        let mut queued = Stream::connect(&path).await.unwrap();
        std::fs::remove_file(&path).unwrap();
        binding.reconcile().unwrap();
        let mut new = Stream::connect(&path).await.unwrap();
        queued.write_u8(1).await.unwrap();
        new.write_u8(2).await.unwrap();
        let check = Notify::new();
        for expected in [1, 2] {
            let mut incoming = binding.accept(&check).await.unwrap();
            assert_eq!(incoming.read_u8().await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn repair_rejects_replacements_and_never_follows_a_dangling_link() {
        let dir = fs::tests::scratch("socket-replace");
        let path = dir.join("hub.sock");
        let mut binding = Binding::bind(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "other").unwrap();
        assert!(binding.reconcile().is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "other");
        std::fs::remove_file(&path).unwrap();
        let target = dir.join("missing");
        symlink(&target, &path).unwrap();
        assert!(binding.reconcile().is_err());
        drop(binding);
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        assert!(!target.exists());
    }
}
