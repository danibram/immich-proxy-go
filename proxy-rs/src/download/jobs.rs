use super::{DiskQuota, archive::Archive};
use crate::share::{Credentials, LinkExpiry, ShareOwner, ShareRef};
use digest::CtOutput;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError};

fn share_digest(share: &ShareRef) -> CtOutput<Sha256> {
    Sha256::new()
        .chain_update([u8::from(matches!(share, ShareRef::Slug(_)))])
        .chain_update(share.value().as_bytes())
        .finalize()
        .into()
}

#[derive(Clone)]
pub(super) enum State {
    Processing,
    Ready(Arc<Archive>),
    Failed(&'static str),
}

#[derive(Clone)]
pub(super) struct Job {
    key: CtOutput<Sha256>,
    owner: ShareOwner,
    expiry: LinkExpiry,
    pub(super) filename: String,
    pub(super) state: State,
    progress: usize,
    pub(super) asset_ids: Arc<[String]>,
    pub(super) share_id: Arc<str>,
}

impl Job {
    pub(super) fn status(&self, id: &str) -> Value {
        let mut status = json!({
            "id": id, "filename": self.filename, "progress": self.progress, "total": self.asset_ids.len(),
            "status": match self.state {
                State::Processing => "processing",
                State::Ready(_) => "ready",
                State::Failed(_) => "failed",
            }
        });
        if let State::Failed(err) = self.state {
            status["error"] = err.into();
        }
        status
    }
}

const MAX_STORED_JOBS: usize = 128;

pub struct Jobs {
    pub(super) quota: DiskQuota,
    pub(super) max_zip_size: u64,
    entries: Arc<Mutex<HashMap<String, Job>>>,
    slots: Option<Arc<Semaphore>>,
}

impl Jobs {
    pub fn new(limit: i64, quota: DiskQuota, max_zip_size: u64) -> Self {
        let cap = usize::try_from(limit).unwrap_or(0);
        Self {
            quota,
            max_zip_size,
            entries: Arc::default(),
            slots: (cap > 0).then(|| Arc::new(Semaphore::new(cap.min(Semaphore::MAX_PERMITS)))),
        }
    }

    pub(super) fn reserve(&self) -> Result<Option<OwnedSemaphorePermit>, TryAcquireError> {
        if self.entries.lock().unwrap().len() >= MAX_STORED_JOBS {
            return Err(TryAcquireError::NoPermits);
        }
        self.slots
            .as_ref()
            .map(|slots| slots.clone().try_acquire_owned())
            .transpose()
    }

    pub(super) fn create(
        &self,
        c: &Credentials,
        share_id: String,
        filename: String,
        asset_ids: Vec<String>,
        expiry: LinkExpiry,
    ) -> Option<String> {
        let mut jobs = self.entries.lock().unwrap();
        if jobs.len() >= MAX_STORED_JOBS {
            return None;
        }
        loop {
            let id = format!("{:032x}", rand::random::<u128>());
            if let Entry::Vacant(slot) = jobs.entry(id.clone()) {
                slot.insert(Job {
                    key: share_digest(c.share()),
                    owner: c.owner(),
                    expiry,
                    filename,
                    share_id: share_id.into(),
                    asset_ids: asset_ids.into(),
                    progress: 0,
                    state: State::Processing,
                });
                return Some(id);
            }
        }
    }

    pub(super) fn staged(&self, id: &str) {
        if let Some(job) = self.entries.lock().unwrap().get_mut(id) {
            job.progress += 1;
        }
    }

    pub(super) fn finish(
        &self,
        id: String,
        result: Result<Archive, &'static str>,
        retention: std::time::Duration,
    ) {
        {
            let mut jobs = self.entries.lock().unwrap();
            let Some(job) = jobs.get_mut(&id) else { return };
            match result {
                Ok(file) => job.state = State::Ready(Arc::new(file)),
                Err(message) => job.state = State::Failed(message),
            }
        }
        let jobs = Arc::downgrade(&self.entries);
        tokio::spawn(async move {
            tokio::time::sleep(retention).await;
            if let Some(jobs) = jobs.upgrade() {
                jobs.lock().unwrap().remove(&id);
            }
        });
    }

    pub(super) fn progress(&self, id: &str, c: &Credentials) -> Result<Value, (u16, &'static str)> {
        let job = self.lookup(id, c)?;
        if job.owner != c.owner() {
            return Err((404, "Job not found"));
        }
        if job.expiry.expired() {
            return Err((410, "Shared link has expired"));
        }
        Ok(job.status(id))
    }

    pub(super) fn for_delivery(
        &self,
        id: &str,
        c: &Credentials,
    ) -> Result<Job, (u16, &'static str)> {
        let job = self.lookup(id, c)?;
        if job.owner != ShareOwner::Anonymous && job.owner != c.owner() {
            return Err((404, "Job not found"));
        }
        Ok(job)
    }

    fn lookup(&self, id: &str, c: &Credentials) -> Result<Job, (u16, &'static str)> {
        if id.is_empty() {
            return Err((400, "Job ID required"));
        }
        if id.len() != 32
            || !id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err((400, "Invalid job ID format"));
        }
        self.entries
            .lock()
            .unwrap()
            .get(id)
            .filter(|j| !c.share().value().is_empty() && j.key == share_digest(c.share()))
            .cloned()
            .ok_or((404, "Job not found"))
    }
}
