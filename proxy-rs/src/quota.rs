use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Usage {
    used: u64,
    pending: u64,
}

#[derive(Clone)]
pub struct DiskQuota {
    shared: Arc<Mutex<Usage>>,
    total: u64,
    min_free: u64,
    local: Arc<Mutex<u64>>,
    limit: u64,
}

impl DiskQuota {
    pub fn new(total: u64, min_free: u64) -> Self {
        Self {
            shared: Arc::default(),
            total,
            min_free,
            local: Arc::default(),
            limit: total,
        }
    }

    pub(crate) fn limited(&self, limit: u64) -> Self {
        Self {
            local: Arc::default(),
            limit,
            ..self.clone()
        }
    }

    pub(crate) fn reserve(&self, path: &Path, bytes: u64) -> io::Result<Reservation> {
        let mut reservation = Reservation {
            quota: self.clone(),
            bytes: 0,
            pending: 0,
        };
        reservation.grow_to(path, bytes)?;
        Ok(reservation)
    }

    #[cfg(test)]
    pub(crate) fn used(&self) -> u64 {
        self.shared.lock().unwrap().used
    }
}

pub(crate) struct Reservation {
    quota: DiskQuota,
    bytes: u64,
    pending: u64,
}

impl Reservation {
    pub(super) fn len(&self) -> u64 {
        self.bytes
    }

    pub(super) fn grow_to(&mut self, path: &Path, size: u64) -> io::Result<()> {
        if size <= self.bytes {
            return Ok(());
        }
        let extra = size - self.bytes;
        let mut usage = self.quota.shared.lock().unwrap();
        let mut local = self.quota.local.lock().unwrap();
        if extra > self.quota.total - usage.used || extra > self.quota.limit - *local {
            return Err(io::Error::other("Temporary storage quota exceeded"));
        }
        if self.quota.min_free > 0 {
            let free = fs2::available_space(path)?;
            if extra
                > free
                    .saturating_sub(self.quota.min_free)
                    .saturating_sub(usage.pending)
            {
                return Err(io::Error::other("Insufficient free disk space"));
            }
        }
        usage.used += extra;
        usage.pending += extra;
        *local += extra;
        self.pending += extra;
        self.bytes = size;
        Ok(())
    }

    pub(crate) fn written(&mut self, bytes: u64) {
        self.quota.shared.lock().unwrap().pending -= bytes;
        self.pending -= bytes;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut usage = self.quota.shared.lock().unwrap();
        usage.used -= self.bytes;
        usage.pending -= self.pending;
        *self.quota.local.lock().unwrap() -= self.bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_share_a_total_but_keep_their_own_limits() {
        let dir = tempfile::tempdir().unwrap();
        let quota = DiskQuota::new(10, 0);
        let upload = quota.limited(8);
        let zip = quota.limited(5);
        let mut chunk = upload.reserve(dir.path(), 7).unwrap();
        chunk.written(5);
        assert_eq!(quota.shared.lock().unwrap().pending, 2);
        chunk.written(2);
        assert_eq!(quota.shared.lock().unwrap().pending, 0);
        assert!(upload.reserve(dir.path(), 2).is_err());
        assert!(zip.reserve(dir.path(), 4).is_err());
        let mut file = zip.reserve(dir.path(), 3).unwrap();
        drop(chunk);
        assert!(file.grow_to(dir.path(), 6).is_err());
        file.grow_to(dir.path(), 5).unwrap();
        assert_eq!(quota.used(), 5);
        drop(file);
        assert_eq!(quota.used(), 0);
        assert!(DiskQuota::new(10, u64::MAX).reserve(dir.path(), 1).is_err());
    }
}
