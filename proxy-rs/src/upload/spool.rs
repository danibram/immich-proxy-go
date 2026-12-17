use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{body::Body, http::StatusCode};
use futures_util::StreamExt;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::watch,
};
use uuid::Uuid;

use super::{
    Fault,
    metadata::{Metadata, Range, valid_id},
};

use crate::{
    quota::{DiskQuota, Reservation},
    share::{LinkExpiry, ShareOwner, ShareRef},
    transfer::TransferKey,
};

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub share: ShareRef,
    pub id: String,
    pub owner: ShareOwner,
}

pub(super) struct Start {
    pub meta: Metadata,
    pub link_id: String,
    pub expiry: LinkExpiry,
}

pub(super) struct Session {
    pub meta: Metadata,
    pub chunk_size: u64,
    pub share: TransferKey,
    pub(super) expiry: LinkExpiry,
    dir: PathBuf,
    reservations: Mutex<Vec<Reservation>>,
}

impl Session {
    pub fn chunk(&self, index: u64) -> PathBuf {
        self.dir.join(format!("{index}.chunk"))
    }

    pub fn count(&self) -> u64 {
        self.meta.size.div_ceil(self.chunk_size)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.dir) {
            eprintln!("Failed to clean up upload session: {e}");
        }
    }
}

struct Live {
    session: Arc<Session>,
    received: HashSet<u64>,
    writing: HashSet<u64>,
    last_write: Instant,
    cancel: watch::Sender<()>,
    forwarding: bool,
}

pub(super) struct Spool {
    root: PathBuf,
    pub chunk_size: u64,
    pub max_size: u64,
    sessions: usize,
    per_share: usize,
    ttl: Duration,
    quota: DiskQuota,
    live: Mutex<HashMap<Key, Live>>,
}

fn private_dir(path: &Path, recursive: bool) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(recursive).create(path)
}

fn owned_directory(name: &str) -> bool {
    if let Some(uuid) = name.strip_prefix("upload-")
        && Uuid::parse_str(uuid).is_ok()
    {
        return true;
    }
    let Some((hash, rest)) = name.split_once('-') else {
        return false;
    };
    let Some((id, nonce)) = rest.rsplit_once('-') else {
        return false;
    };
    let hex = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
    hex(hash) && valid_id(id) && hex(nonce)
}

fn chunk_file(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let Some((index, suffix)) = name.split_once('.') else {
        return false;
    };
    digits(index)
        && (matches!(suffix, "chunk" | "part") || suffix.strip_prefix("chunk.").is_some_and(digits))
}

fn prepare(root: &Path) -> io::Result<()> {
    private_dir(root, true)?;
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir() {
        return Err(io::Error::other("Upload spool must be a directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::other(
                "Upload spool must belong to the proxy user and deny group and public writes",
            ));
        }
    }
    let mut stale = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !owned_directory(&entry.file_name().to_string_lossy()) {
            return Err(io::Error::other("Upload spool contains unrelated files"));
        }
        for file in fs::read_dir(entry.path())? {
            let file = file?;
            if !file.file_type()?.is_file() || !chunk_file(&file.file_name().to_string_lossy()) {
                return Err(io::Error::other("Upload session contains unrelated files"));
            }
        }
        stale.push(entry.path());
    }
    for path in stale {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

impl Spool {
    pub fn open(
        root: PathBuf,
        chunk_size: u64,
        max_size: u64,
        sessions: usize,
        per_share: usize,
        ttl: Duration,
        quota: DiskQuota,
    ) -> io::Result<Arc<Self>> {
        if chunk_size == 0 || max_size < chunk_size || sessions == 0 || ttl.is_zero() {
            return Err(io::Error::other("Invalid upload spool limits"));
        }
        prepare(&root)?;
        let per_share = crate::transfer::TransferPolicy::upload_slots(sessions, per_share);
        Ok(Arc::new(Self {
            root,
            chunk_size,
            max_size,
            sessions,
            per_share,
            ttl,
            quota: quota.limited(max_size.saturating_mul(sessions as u64)),
            live: Mutex::default(),
        }))
    }

    pub fn sweep(&self) {
        let stale: Vec<_> = self
            .live
            .lock()
            .unwrap()
            .extract_if(|_, entry| {
                !entry.forwarding
                    && (entry.last_write.elapsed() >= self.ttl || entry.session.expiry.expired())
            })
            .collect();
        drop(stale);
    }

    pub fn abort(&self, key: &Key) {
        let removed = self.live.lock().unwrap().remove(key);
        drop(removed);
    }

    fn create(&self, start: Start, share: TransferKey) -> Result<Live, Fault> {
        let dir = self.root.join(format!("upload-{}", Uuid::new_v4()));
        private_dir(&dir, false).map_err(|_| Fault::internal("Failed to create upload session"))?;
        let session = Arc::new(Session {
            meta: start.meta,
            share,
            expiry: start.expiry,
            dir,
            chunk_size: self.chunk_size,
            reservations: Mutex::default(),
        });
        Ok(Live {
            session,
            received: HashSet::new(),
            writing: HashSet::new(),
            last_write: Instant::now(),
            cancel: watch::channel(()).0,
            forwarding: false,
        })
    }

    pub fn begin(&self, key: Key, range: Range, start: Option<Start>) -> Result<Write<'_>, Fault> {
        let mut live = self.live.lock().unwrap();
        if live.get(&key).is_some_and(|entry| {
            !entry.forwarding
                && (entry.last_write.elapsed() >= self.ttl || entry.session.expiry.expired())
        }) {
            live.remove(&key);
        }
        if !live.contains_key(&key) {
            let start = start.ok_or_else(Fault::missing)?;
            let share = TransferKey::new(&start.link_id, &key.share);
            if live.len() >= self.sessions
                || live
                    .values()
                    .filter(|entry| entry.session.share == share)
                    .count()
                    >= self.per_share
            {
                return Err(Fault::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many uploads in progress, try again shortly",
                ));
            }
            live.insert(key.clone(), self.create(start, share)?);
        }
        let entry = live.get_mut(&key).unwrap();
        if entry.forwarding {
            return Err(Fault::new(
                StatusCode::CONFLICT,
                "Upload is being forwarded",
            ));
        }
        if entry.session.expiry.expired() {
            live.remove(&key);
            return Err(Fault::missing());
        }
        if range.total != entry.session.meta.size {
            return Err(if range.index == 0 {
                Fault::new(
                    StatusCode::CONFLICT,
                    "Upload id already in use with a different size",
                )
            } else {
                Fault::bad("Content-Range total does not match the session")
            });
        }
        if entry.writing.contains(&range.index) {
            return Err(Fault::new(
                StatusCode::CONFLICT,
                "This chunk is already being uploaded",
            ));
        }
        let reserved = self.quota.reserve(&self.root, range.length).ok();
        if reserved.is_none() && !entry.received.contains(&range.index) {
            if entry.received.is_empty() && entry.writing.is_empty() {
                live.remove(&key);
            }
            return Err(Fault::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Upload spool is full, try again shortly",
            ));
        }
        entry.writing.insert(range.index);
        Ok(Write {
            spool: self,
            key,
            temp: entry.session.dir.join(format!("{}.part", range.index)),
            range,
            session: entry.session.clone(),
            reserved,
            cancel: entry.cancel.subscribe(),
            committed: false,
        })
    }
}

pub(super) struct Write<'a> {
    spool: &'a Spool,
    key: Key,
    range: Range,
    session: Arc<Session>,
    temp: PathBuf,
    reserved: Option<Reservation>,
    cancel: watch::Receiver<()>,
    committed: bool,
}

enum Destination {
    Temp(tokio::fs::File),
    Existing(BufReader<tokio::fs::File>),
}

fn disk_error(_: io::Error) -> Fault {
    Fault::internal("Failed to store chunk")
}

impl Destination {
    async fn append(&mut self, mut bytes: &[u8]) -> Result<(), Fault> {
        match self {
            Self::Temp(file) => file.write_all(bytes).await.map_err(disk_error),
            Self::Existing(file) => {
                while !bytes.is_empty() {
                    let stored = file.fill_buf().await.map_err(disk_error)?;
                    let n = stored.len().min(bytes.len());
                    if n == 0 || bytes[..n] != stored[..n] {
                        return Err(Fault::new(
                            StatusCode::TOO_MANY_REQUESTS,
                            "Upload spool is full, try again shortly",
                        ));
                    }
                    file.consume(n);
                    bytes = &bytes[n..];
                }
                Ok(())
            }
        }
    }
}

pub(super) struct Forward<'a> {
    pub session: Arc<Session>,
    spool: &'a Spool,
    key: Key,
    cancel: watch::Receiver<()>,
    retry: bool,
}

impl Forward<'_> {
    pub async fn cancelled(&mut self) {
        let _ = self.cancel.changed().await;
    }

    pub fn finish(mut self, status: StatusCode) {
        self.retry = status.is_server_error()
            || matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT
            );
    }
}

impl Drop for Forward<'_> {
    fn drop(&mut self) {
        let mut live = self.spool.live.lock().unwrap();
        let Some(entry) = live
            .get_mut(&self.key)
            .filter(|entry| Arc::ptr_eq(&entry.session, &self.session))
        else {
            return;
        };
        if self.retry && self.session.count() > 1 && !self.session.expiry.expired() {
            entry.forwarding = false;
            entry.last_write = Instant::now();
        } else {
            live.remove(&self.key);
        }
    }
}

impl<'a> Write<'a> {
    pub async fn receive(mut self, body: Body) -> Result<Option<Forward<'a>>, Fault> {
        let mut dest = if self.reserved.is_none() {
            let existing = tokio::fs::File::open(self.session.chunk(self.range.index))
                .await
                .map_err(disk_error)?;
            Destination::Existing(BufReader::new(existing))
        } else {
            let temp = fs::File::create_new(&self.temp).map_err(disk_error)?;
            Destination::Temp(tokio::fs::File::from_std(temp))
        };
        let mut body = body.into_data_stream();
        let mut size = 0;
        let wrong_size = || {
            Fault::bad(format!(
                "Chunk {} must be exactly {} bytes",
                self.range.index, self.range.length
            ))
        };
        loop {
            let next = tokio::select! {
                biased;
                _ = self.cancel.changed() => return Err(Fault::missing()),
                next = tokio::time::timeout(Duration::from_secs(60), body.next()) => next,
            };
            let Some(frame) = next.map_err(|_| Fault::bad("Chunk body was truncated"))? else {
                break;
            };
            let bytes = frame.map_err(|_| Fault::bad("Chunk body was truncated"))?;
            size += bytes.len() as u64;
            if size > self.range.length {
                return Err(wrong_size());
            }
            dest.append(&bytes).await?;
            if let Some(reservation) = &mut self.reserved {
                reservation.written(bytes.len() as u64);
            }
        }
        if size != self.range.length {
            return Err(wrong_size());
        }
        if let Destination::Temp(mut file) = dest {
            file.flush().await.map_err(disk_error)?;
        }

        let mut live = self.spool.live.lock().unwrap();
        let entry = live
            .get_mut(&self.key)
            .filter(|e| Arc::ptr_eq(&e.session, &self.session) && !e.session.expiry.expired())
            .ok_or_else(Fault::missing)?;
        if self.cancel.has_changed().unwrap_or(true) {
            return Err(Fault::missing());
        }
        if let Some(reservation) = self.reserved.take() {
            fs::rename(&self.temp, self.session.chunk(self.range.index)).map_err(disk_error)?;
            if entry.received.insert(self.range.index) {
                self.session.reservations.lock().unwrap().push(reservation);
            }
        }
        self.committed = true;
        entry.writing.remove(&self.range.index);
        entry.last_write = Instant::now();
        if entry.received.len() as u64 == self.session.count() {
            entry.forwarding = true;
            entry.cancel.send_replace(());
            return Ok(Some(Forward {
                spool: self.spool,
                session: self.session.clone(),
                key: self.key.clone(),
                cancel: entry.cancel.subscribe(),
                retry: true,
            }));
        }
        Ok(None)
    }
}

impl Drop for Write<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let _ = fs::remove_file(&self.temp);
        let mut live = self.spool.live.lock().unwrap();
        if let Some(entry) = live
            .get_mut(&self.key)
            .filter(|e| Arc::ptr_eq(&e.session, &self.session))
        {
            entry.writing.remove(&self.range.index);
            if entry.writing.is_empty() && entry.received.is_empty() {
                live.remove(&self.key);
            }
        }
    }
}
