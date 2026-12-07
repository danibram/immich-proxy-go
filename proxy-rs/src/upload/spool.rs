use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use axum::{body::Body, http::StatusCode};
use chrono::{DateTime, FixedOffset, Utc};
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

use crate::share::{ShareOwner, ShareRef};

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub share: ShareRef,
    pub id: String,
    pub owner: ShareOwner,
}

pub(super) struct Start {
    pub meta: Metadata,
    pub link_id: String,
    pub expires_at: Option<DateTime<FixedOffset>>,
}

pub(super) struct Session {
    pub meta: Metadata,
    pub chunk_size: u64,
    pub link_id: String,
    expires_at: Option<DateTime<FixedOffset>>,
    dir: PathBuf,
    bytes: AtomicU64,
    used: Arc<AtomicU64>,
}

impl Session {
    pub(super) fn expired(&self) -> bool {
        self.expires_at
            .is_some_and(|deadline| Utc::now() >= deadline)
    }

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
        self.used.fetch_sub(self.bytes.load(Relaxed), Relaxed);
    }
}

struct Live {
    session: Arc<Session>,
    received: HashSet<u64>,
    writing: HashSet<u64>,
    last_write: Instant,
    cancel: watch::Sender<()>,
}

pub(super) struct Spool {
    root: PathBuf,
    pub chunk_size: u64,
    pub max_size: u64,
    sessions: usize,
    per_share: usize,
    ttl: Duration,
    used: Arc<AtomicU64>,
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
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::other("Upload spool must be a directory"));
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
    ) -> io::Result<Arc<Self>> {
        if chunk_size == 0 || max_size < chunk_size || sessions == 0 || ttl.is_zero() {
            return Err(io::Error::other("Invalid upload spool limits"));
        }
        prepare(&root)?;
        let per_share = if per_share == 0 {
            sessions / 2 + 1
        } else {
            per_share
        };
        Ok(Arc::new(Self {
            root,
            chunk_size,
            max_size,
            sessions,
            per_share,
            ttl,
            used: Arc::default(),
            live: Mutex::default(),
        }))
    }

    pub fn sweep(&self) {
        let stale: Vec<_> = self
            .live
            .lock()
            .unwrap()
            .extract_if(|_, entry| {
                entry.last_write.elapsed() >= self.ttl || entry.session.expired()
            })
            .collect();
        drop(stale);
    }

    pub fn abort(&self, key: &Key) {
        let removed = self.live.lock().unwrap().remove(key);
        drop(removed);
    }

    fn create(&self, start: Start) -> Result<Live, Fault> {
        let dir = self.root.join(format!("upload-{}", Uuid::new_v4()));
        private_dir(&dir, false).map_err(|_| Fault::internal("Failed to create upload session"))?;
        let session = Arc::new(Session {
            meta: start.meta,
            link_id: start.link_id,
            expires_at: start.expires_at,
            dir,
            chunk_size: self.chunk_size,
            bytes: AtomicU64::default(),
            used: self.used.clone(),
        });
        Ok(Live {
            session,
            received: HashSet::new(),
            writing: HashSet::new(),
            last_write: Instant::now(),
            cancel: watch::channel(()).0,
        })
    }

    pub fn begin(&self, key: Key, range: Range, start: Option<Start>) -> Result<Write<'_>, Fault> {
        let mut live = self.live.lock().unwrap();
        if live
            .get(&key)
            .is_some_and(|entry| entry.last_write.elapsed() >= self.ttl || entry.session.expired())
        {
            live.remove(&key);
        }
        if !live.contains_key(&key) {
            let start = start.ok_or_else(Fault::missing)?;
            if live.len() >= self.sessions
                || live.keys().filter(|k| k.share == key.share).count() >= self.per_share
            {
                return Err(Fault::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many uploads in progress, try again shortly",
                ));
            }
            live.insert(key.clone(), self.create(start)?);
        }
        let entry = live.get_mut(&key).unwrap();
        if entry.session.expired() {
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
        let limit = self.max_size.saturating_mul(self.sessions as u64);
        let has_space = self
            .used
            .fetch_update(Relaxed, Relaxed, |n| {
                n.checked_add(range.length).filter(|v| *v <= limit)
            })
            .is_ok();
        if !has_space && !entry.received.contains(&range.index) {
            if entry.received.is_empty() && entry.writing.is_empty() {
                live.remove(&key);
            }
            return Err(Fault::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Upload spool is full, try again shortly",
            ));
        }
        let reserved = if has_space { range.length } else { 0 };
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
    reserved: u64,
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

impl Write<'_> {
    pub async fn receive(mut self, body: Body) -> Result<Option<Arc<Session>>, Fault> {
        let mut dest = if self.reserved == 0 {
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
            .filter(|e| Arc::ptr_eq(&e.session, &self.session) && !e.session.expired())
            .ok_or_else(Fault::missing)?;
        if self.reserved > 0 {
            fs::rename(&self.temp, self.session.chunk(self.range.index)).map_err(disk_error)?;
        }
        self.committed = true;
        if entry.received.insert(self.range.index) {
            self.session.bytes.fetch_add(self.reserved, Relaxed);
        } else {
            self.spool.used.fetch_sub(self.reserved, Relaxed);
        }
        entry.writing.remove(&self.range.index);
        entry.last_write = Instant::now();
        if entry.received.len() as u64 == self.session.count() {
            live.remove(&self.key);
            return Ok(Some(self.session.clone()));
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
        self.spool.used.fetch_sub(self.reserved, Relaxed);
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
