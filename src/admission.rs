use crate::error::{Error, Result};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;
#[derive(Clone)]
pub struct Admission {
    minute: Arc<Mutex<(Instant, u32)>>,
    streams: Arc<Mutex<HashMap<Uuid, Weak<Semaphore>>>>,
    requests: u32,
    per_grant: usize,
}
impl Admission {
    pub fn new(requests: u32, per_grant: usize) -> Self {
        Self {
            minute: Arc::new(Mutex::new((Instant::now(), 0))),
            streams: Arc::default(),
            requests,
            per_grant,
        }
    }
    pub fn request(&self) -> Result<()> {
        let mut window = self.minute.lock().expect("admission mutex");
        if window.0.elapsed() >= Duration::from_secs(60) {
            *window = (Instant::now(), 0);
        }
        if window.1 >= self.requests {
            return Err(Error::limited("API admission limit exceeded"));
        }
        window.1 += 1;
        Ok(())
    }
    pub fn stream(&self, grant: Uuid) -> Result<OwnedSemaphorePermit> {
        let mut streams = self.streams.lock().expect("stream mutex");
        streams.retain(|_, v| v.strong_count() > 0);
        let semaphore = streams
            .get(&grant)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| {
                let semaphore = Arc::new(Semaphore::new(self.per_grant));
                streams.insert(grant, Arc::downgrade(&semaphore));
                semaphore
            });
        semaphore
            .try_acquire_owned()
            .map_err(|_| Error::limited("active event stream limit exceeded"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn limits_and_disconnect_release() {
        let a = Admission::new(2, 2);
        assert!(a.request().is_ok());
        assert!(a.request().is_ok());
        assert!(a.request().is_err());
        let id = Uuid::new_v4();
        let first = a.stream(id).unwrap();
        let second = a.stream(id).unwrap();
        assert!(a.stream(id).is_err());
        assert!(a.stream(Uuid::new_v4()).is_ok());
        drop(first);
        assert!(a.stream(id).is_ok());
        drop(second);
        let mut window = a.minute.lock().unwrap();
        window.0 = Instant::now() - Duration::from_secs(61);
        drop(window);
        assert!(a.request().is_ok());
    }
}
