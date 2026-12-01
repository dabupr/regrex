//! Stopping a search or a scan early, from another thread or after a time
//! limit (see [`crate::SearchConfig::stop`]).

/// A way to stop a scan from another thread, or after a time limit. Clones
/// share the same switch.
#[derive(Debug, Clone, Default)]
pub struct Stop {
    flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    deadline: Option<std::time::Instant>,
}

impl Stop {
    /// A switch that is off until [`Stop::stop`] is called.
    pub fn new() -> Self {
        Stop {
            flag: Some(Default::default()),
            deadline: None,
        }
    }

    /// Also stops once `limit` has passed from now. Not for WebAssembly,
    /// which has no clock.
    pub fn with_time_limit(mut self, limit: std::time::Duration) -> Self {
        self.deadline = std::time::Instant::now().checked_add(limit);
        self
    }

    /// Stops the scans that use this switch or a clone of it.
    pub fn stop(&self) {
        if let Some(flag) = &self.flag {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Whether the scan should stop now.
    pub fn is_stopped(&self) -> bool {
        self.flag
            .as_ref()
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
            || self
                .deadline
                .is_some_and(|d| std::time::Instant::now() >= d)
    }
}
