use super::ApiError;
use http_body_util::BodyExt;
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

tokio::task_local! { static BACKGROUND: (); }

pub(crate) async fn background<T>(work: impl Future<Output = T>) -> T {
    BACKGROUND.scope((), work).await
}

pub(super) struct Admission {
    total: Arc<Semaphore>,
    transfers: Arc<Semaphore>,
    next_transfer: tokio::sync::Mutex<()>,
    rate: Mutex<Rate>,
}

struct Rate {
    per_second: f64,
    remaining: f64,
    transfers: f64,
    last: Instant,
}

impl Rate {
    fn take(&mut self, transfer: bool, now: Instant) -> Result<(), ApiError> {
        let added = now.duration_since(self.last).as_secs_f64() * self.per_second;
        self.last = now;
        self.remaining = (self.remaining + added).min(self.per_second);
        self.transfers = (self.transfers + added / 2.).min(self.per_second / 2.);
        if self.remaining < 1. || (transfer && self.transfers < 1.) {
            return Err(ApiError::Busy);
        }
        self.remaining -= 1.;
        if transfer {
            self.transfers -= 1.;
        }
        Ok(())
    }
}

pub(super) struct Permit {
    _total: OwnedSemaphorePermit,
    _transfer: Option<OwnedSemaphorePermit>,
}

impl Permit {
    pub(super) fn hold(self, response: reqwest::Response) -> reqwest::Response {
        let response: http::Response<reqwest::Body> = response.into();
        response
            .map(|body| {
                reqwest::Body::wrap(body.map_frame(move |frame| {
                    let _guard = &self;
                    frame
                }))
            })
            .into()
    }
}

impl Admission {
    pub(super) fn new(concurrency: usize, rate: u32) -> Self {
        let per_second = f64::from(rate);
        Self {
            total: Arc::new(Semaphore::new(concurrency)),
            transfers: Arc::new(Semaphore::new(concurrency / 2)),
            next_transfer: tokio::sync::Mutex::new(()),
            rate: Mutex::new(Rate {
                per_second,
                remaining: per_second,
                transfers: per_second / 2.,
                last: Instant::now(),
            }),
        }
    }

    pub(super) async fn acquire(&self) -> Result<Permit, ApiError> {
        let take =
            |pool: &Arc<Semaphore>| pool.clone().try_acquire_owned().map_err(|_| ApiError::Busy);
        let transfer = BACKGROUND.try_with(|_| ()).is_ok();
        let permit = Permit {
            _transfer: transfer.then(|| take(&self.transfers)).transpose()?,
            _total: take(&self.total)?,
        };
        self.charge().await?;
        Ok(permit)
    }

    pub(super) async fn charge(&self) -> Result<(), ApiError> {
        if BACKGROUND.try_with(|_| ()).is_err() {
            return self.rate.lock().unwrap().take(false, Instant::now());
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            let _turn = self.next_transfer.lock().await;
            loop {
                let wait = {
                    let mut rate = self.rate.lock().unwrap();
                    if rate.take(true, Instant::now()).is_ok() {
                        return;
                    }
                    let needed = (1. - rate.remaining).max(2. * (1. - rate.transfers));
                    Duration::from_secs_f64(needed / rate.per_second)
                };
                tokio::time::sleep(wait).await;
            }
        })
        .await
        .map_err(|_| ApiError::Busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn transfer_waits_for_refill_without_resending() {
        let gate = Admission::new(4, 10);
        let start = Instant::now();
        for _ in 0..6 {
            drop(background(gate.acquire()).await.unwrap());
        }
        assert!(start.elapsed() >= Duration::from_millis(190));
        assert!(gate.acquire().await.is_ok());
    }

    #[test]
    fn both_budgets_recover_without_accumulating_idle_credit() {
        let gate = Admission::new(4, 4);
        let mut rate = gate.rate.lock().unwrap();
        let now = rate.last + Duration::from_secs(10);
        for transfer in [true, true] {
            rate.take(transfer, now).unwrap();
        }
        assert_eq!(rate.take(true, now), Err(ApiError::Busy));
        rate.take(false, now).unwrap();
        rate.take(false, now).unwrap();
        assert_eq!(rate.take(false, now), Err(ApiError::Busy));
        assert_eq!(
            rate.take(true, now + Duration::from_millis(250)),
            Err(ApiError::Busy)
        );
        rate.take(true, now + Duration::from_millis(500)).unwrap();
    }

    #[tokio::test]
    async fn transfers_leave_room_for_navigation_until_body_is_dropped() {
        let gate = Admission::new(2, 64);
        let response = background(gate.acquire())
            .await
            .unwrap()
            .hold(http::Response::new("bytes").into());
        let stream = response.bytes_stream();
        assert!(background(gate.acquire()).await.is_err());
        let _interactive = gate.acquire().await.unwrap();
        assert!(gate.acquire().await.is_err());
        drop(stream);
        assert!(background(gate.acquire()).await.is_ok());
    }
}
