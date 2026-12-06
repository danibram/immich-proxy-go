use crate::share::Credentials;
use digest::CtOutput;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex};
use tempfile::TempPath;

#[derive(Clone)]
pub(super) enum State {
    Processing,
    Ready(Arc<TempPath>),
    Failed(&'static str),
}

#[derive(Clone)]
pub(super) struct Job {
    key: CtOutput<Sha256>,
    slug: bool,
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

#[derive(Default)]
pub struct Jobs(Arc<Mutex<HashMap<String, Job>>>);

impl Jobs {
    pub(super) fn create(
        &self,
        c: &Credentials,
        share_id: String,
        filename: String,
        asset_ids: Vec<String>,
        cap: usize,
    ) -> Option<String> {
        let mut jobs = self.0.lock().unwrap();
        if cap > 0
            && jobs
                .values()
                .filter(|j| matches!(j.state, State::Processing))
                .count()
                >= cap
        {
            return None;
        }
        loop {
            let id = format!("{:032x}", rand::random::<u128>());
            if let Entry::Vacant(slot) = jobs.entry(id.clone()) {
                slot.insert(Job {
                    key: Sha256::digest(c.key.as_bytes()).into(),
                    slug: c.slug,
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
        if let Some(job) = self.0.lock().unwrap().get_mut(id) {
            job.progress += 1;
        }
    }

    pub(super) fn finish(
        &self,
        id: String,
        result: Result<TempPath, &'static str>,
        retention: std::time::Duration,
    ) {
        {
            let mut jobs = self.0.lock().unwrap();
            let Some(job) = jobs.get_mut(&id) else { return };
            match result {
                Ok(file) => job.state = State::Ready(Arc::new(file)),
                Err(message) => job.state = State::Failed(message),
            }
        }
        let jobs = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::time::sleep(retention).await;
            if let Some(jobs) = jobs.upgrade() {
                jobs.lock().unwrap().remove(&id);
            }
        });
    }

    pub(super) fn lookup(&self, id: &str, c: &Credentials) -> Result<Job, (u16, &'static str)> {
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
        self.0
            .lock()
            .unwrap()
            .get(id)
            .filter(|j| {
                !c.key.is_empty()
                    && c.slug == j.slug
                    && j.key == Sha256::digest(c.key.as_bytes()).into()
            })
            .cloned()
            .ok_or((404, "Job not found"))
    }
}
