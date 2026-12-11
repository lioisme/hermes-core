//! 模型排队与实例/凭证容量：短临界区准入，许可随出站生命周期释放。

use hermes_core_primitives::time::now_epoch;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{watch, Notify};

use crate::policy::InflightCounters;

pub const CAPACITY_KEYS: [&str; 3] = [
    "max_concurrency",
    "max_concurrency_per_credential",
    "credential_cooldown_secs",
];
pub const CAPACITY_MAX_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CapacityLimits {
    pub max_concurrency: u64,
    pub max_concurrency_per_credential: u64,
    pub credential_cooldown_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderCapacityStatus {
    pub max_concurrency: u64,
    pub max_concurrency_per_credential: u64,
    pub credential_cooldown_secs: u64,
    pub inflight: u64,
    pub credential_inflight: u64,
    pub cooldown_until: Option<i64>,
    pub observed_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapacityRejection {
    InstanceFull,
    CredentialFull,
    Cooling { retry_after_secs: u64 },
}

/// Routing-time, read-only capacity observation for one candidate leg.
///
/// `credential_free` is true when the pool is anonymous (`credential_ids`
/// empty) or at least one named credential has a free slot and is not cooling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapacityHeadroom {
    pub instance_inflight: u64,
    pub instance_limit: u64,
    pub instance_free: bool,
    pub credential_free: bool,
    pub credential_cooling: bool,
}

#[derive(Clone, Copy)]
struct Cooldown {
    started: Instant,
    duration: Duration,
    until_epoch: i64,
}

impl Cooldown {
    fn remaining(self, now: Instant) -> Duration {
        self.duration
            .saturating_sub(now.saturating_duration_since(self.started))
    }
}

#[derive(Default)]
struct CredentialState {
    inflight: u64,
    cooldown: Option<Cooldown>,
}

#[derive(Default)]
struct InstanceState {
    inflight: u64,
    cooldown_secs: u64,
    credentials: HashMap<i64, CredentialState>,
}

#[derive(Default)]
struct InstanceStates {
    counters: HashMap<i64, InstanceState>,
    // PATCH limits outlive idle counters so stale attempts cannot restore old config.
    limits: HashMap<i64, CapacityLimits>,
}

#[derive(Default)]
struct ModelState {
    limit: u64,
    limit_updated: bool,
    inflight: u64,
    waiters: VecDeque<Arc<Notify>>,
    lower_waiters: usize,
}

impl ModelState {
    fn available(&self) -> bool {
        self.limit == 0 || self.inflight < self.limit
    }

    fn wake_front(&self) {
        if self.available() {
            if let Some(waiter) = self.waiters.front() {
                waiter.notify_one();
            }
        }
    }
}

#[derive(Default)]
pub struct CapacityState {
    instances: Mutex<InstanceStates>,
    models: Mutex<HashMap<i64, ModelState>>,
    generation: AtomicU64,
    availability: watch::Sender<()>,
}

impl CapacityState {
    /// Capture before loading targets so an older snapshot cannot undo a hot update.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Subscribe before trying every candidate; `changed()` then observes even a release
    /// between the last failed admission and the wait. Bound the wait at the caller.
    pub fn subscribe_availability(&self) -> watch::Receiver<()> {
        self.availability.subscribe()
    }

    fn acquire_at(
        &self,
        instance_id: i64,
        credential_id: Option<i64>,
        limits: CapacityLimits,
        now: Instant,
    ) -> Result<(), CapacityRejection> {
        let mut states = self.instances.lock();
        let limits = states.limits.get(&instance_id).copied().unwrap_or(limits);
        states.counters.retain(|_, state| {
            Self::prune(state, now);
            state.inflight > 0 || !state.credentials.is_empty()
        });
        let state = states.counters.entry(instance_id).or_default();
        state.cooldown_secs = limits.credential_cooldown_secs;
        Self::prune(state, now);
        if limits.credential_cooldown_secs == 0 {
            for credential in state.credentials.values_mut() {
                credential.cooldown = None;
            }
        }
        if limits.max_concurrency > 0 && state.inflight >= limits.max_concurrency {
            return Err(CapacityRejection::InstanceFull);
        }
        if let Some(id) = credential_id {
            let credential = state.credentials.entry(id).or_default();
            if let Some(cooldown) = credential
                .cooldown
                .filter(|window| !window.remaining(now).is_zero())
            {
                let remaining = cooldown.remaining(now);
                return Err(CapacityRejection::Cooling {
                    retry_after_secs: remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0),
                });
            }
            if limits.max_concurrency_per_credential > 0
                && credential.inflight >= limits.max_concurrency_per_credential
            {
                return Err(CapacityRejection::CredentialFull);
            }
            credential.inflight += 1;
        }
        state.inflight += 1;
        Ok(())
    }

    fn prune(state: &mut InstanceState, now: Instant) {
        state.credentials.retain(|_, credential| {
            if credential
                .cooldown
                .is_some_and(|window| window.remaining(now).is_zero())
            {
                credential.cooldown = None;
            }
            credential.inflight > 0 || credential.cooldown.is_some()
        });
    }

    fn release_at(
        &self,
        instance_id: i64,
        credential_id: Option<i64>,
        cool_down: bool,
        now: Instant,
        epoch: i64,
    ) {
        let mut states = self.instances.lock();
        let Some(state) = states.counters.get_mut(&instance_id) else {
            return;
        };
        if let Some(id) = credential_id {
            if let Some(credential) = state.credentials.get_mut(&id) {
                let cooldown_secs = if cool_down { state.cooldown_secs } else { 0 };
                if cooldown_secs > 0 {
                    let duration = Duration::from_secs(cooldown_secs);
                    if credential
                        .cooldown
                        .is_none_or(|window| window.remaining(now) < duration)
                    {
                        credential.cooldown = Some(Cooldown {
                            started: now,
                            duration,
                            until_epoch: epoch
                                .saturating_add(cooldown_secs.min(i64::MAX as u64) as i64),
                        });
                    }
                }
                debug_assert!(credential.inflight > 0);
                credential.inflight = credential.inflight.saturating_sub(1);
            }
        }
        debug_assert!(state.inflight > 0);
        state.inflight = state.inflight.saturating_sub(1);
        Self::prune(state, now);
        if state.inflight == 0 && state.credentials.is_empty() {
            states.counters.remove(&instance_id);
        }
        drop(states);
        self.availability.send_replace(());
    }

    pub fn update_limits(&self, instance_id: i64, limits: CapacityLimits) {
        let mut states = self.instances.lock();
        states.limits.insert(instance_id, limits);
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(state) = states.counters.get_mut(&instance_id) {
            state.cooldown_secs = limits.credential_cooldown_secs;
            if limits.credential_cooldown_secs == 0 {
                for credential in state.credentials.values_mut() {
                    credential.cooldown = None;
                }
            }
            Self::prune(state, Instant::now());
            if state.inflight == 0 && state.credentials.is_empty() {
                states.counters.remove(&instance_id);
            }
        }
        drop(states);
        self.availability.send_replace(());
    }

    /// Update a running model queue without admitting or revoking existing permits.
    pub fn update_model_limit(&self, model_id: i64, limit: u64) {
        let mut states = self.models.lock();
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some(state) = states.get_mut(&model_id) {
            state.limit = limit;
            state.limit_updated = true;
            state.wake_front();
        }
    }

    pub fn clear_cooldowns(&self, instance_id: i64) {
        let mut states = self.instances.lock();
        if let Some(state) = states.counters.get_mut(&instance_id) {
            state.cooldown_secs = 0;
            for credential in state.credentials.values_mut() {
                credential.cooldown = None;
            }
            Self::prune(state, Instant::now());
            if state.inflight == 0 {
                states.counters.remove(&instance_id);
            }
        }
        drop(states);
        self.availability.send_replace(());
    }

    pub fn snapshot(
        &self,
        instance_id: i64,
        credential_id: Option<i64>,
        limits: CapacityLimits,
    ) -> ProviderCapacityStatus {
        let mut states = self.instances.lock();
        let now = Instant::now();
        let limits = states.limits.get(&instance_id).copied().unwrap_or(limits);
        let state = states.counters.get_mut(&instance_id);
        let (inflight, credential_inflight, cooldown_until) = match state {
            Some(state) => {
                Self::prune(state, now);
                let credential = credential_id.and_then(|id| state.credentials.get(&id));
                (
                    state.inflight,
                    credential.map_or(0, |c| c.inflight),
                    credential.and_then(|c| c.cooldown.map(|window| window.until_epoch)),
                )
            }
            None => (0, 0, None),
        };
        ProviderCapacityStatus {
            max_concurrency: limits.max_concurrency,
            max_concurrency_per_credential: limits.max_concurrency_per_credential,
            credential_cooldown_secs: limits.credential_cooldown_secs,
            inflight,
            credential_inflight,
            cooldown_until: (limits.credential_cooldown_secs > 0)
                .then_some(cooldown_until)
                .flatten(),
            observed_at: now_epoch(),
        }
    }

    /// Read-only headroom for candidate ordering (never admits, never prunes).
    ///
    /// `credential_ids` = credentials this caller may actually use; an empty
    /// slice means the anonymous path (instance limit only). The instance's
    /// hot-updated limits win over the caller snapshot, matching `acquire_at`.
    pub fn headroom(
        &self,
        instance_id: i64,
        credential_ids: &[i64],
        limits: CapacityLimits,
    ) -> CapacityHeadroom {
        let states = self.instances.lock();
        let limits = states.limits.get(&instance_id).copied().unwrap_or(limits);
        let Some(state) = states.counters.get(&instance_id) else {
            return CapacityHeadroom {
                instance_inflight: 0,
                instance_limit: limits.max_concurrency,
                instance_free: true,
                credential_free: true,
                credential_cooling: false,
            };
        };
        let now = Instant::now();
        let instance_free = limits.max_concurrency == 0 || state.inflight < limits.max_concurrency;
        let mut credential_free = credential_ids.is_empty();
        let mut credential_cooling = false;
        for id in credential_ids {
            match state.credentials.get(id) {
                Some(credential) => {
                    let cooling = credential
                        .cooldown
                        .is_some_and(|window| !window.remaining(now).is_zero());
                    credential_cooling |= cooling;
                    let room = limits.max_concurrency_per_credential == 0
                        || credential.inflight < limits.max_concurrency_per_credential;
                    if room && !cooling {
                        credential_free = true;
                    }
                }
                None => credential_free = true,
            }
        }
        CapacityHeadroom {
            instance_inflight: state.inflight,
            instance_limit: limits.max_concurrency,
            instance_free,
            credential_free,
            credential_cooling,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelCapacityRejection {
    QueueFull,
    TimedOut,
}

/// A model slot holds no instance or credential capacity. Attach it to the chosen
/// outbound permit after trying candidates; cancellation and stream drop release it.
pub struct ModelCapacityPermit {
    counters: Arc<InflightCounters>,
    model_id: i64,
    was_queued: bool,
}

impl ModelCapacityPermit {
    pub fn was_queued(&self) -> bool {
        self.was_queued
    }

    /// FIFO admission by `vm.id`, with 0 meaning unlimited. New admissions refresh
    /// the limit unless an explicit hot update superseded their request snapshots.
    pub async fn acquire(
        counters: Arc<InflightCounters>,
        model_id: i64,
        effective_limit: u64,
        max_wait: Duration,
        max_waiters: usize,
    ) -> Result<Self, ModelCapacityRejection> {
        Self::acquire_inner(
            counters,
            model_id,
            effective_limit,
            max_wait,
            max_waiters,
            None,
        )
        .await
    }

    pub async fn acquire_observed(
        counters: Arc<InflightCounters>,
        model_id: i64,
        effective_limit: u64,
        max_wait: Duration,
        max_waiters: usize,
        observed_generation: u64,
    ) -> Result<Self, ModelCapacityRejection> {
        Self::acquire_inner(
            counters,
            model_id,
            effective_limit,
            max_wait,
            max_waiters,
            Some(observed_generation),
        )
        .await
    }

    async fn acquire_inner(
        counters: Arc<InflightCounters>,
        model_id: i64,
        effective_limit: u64,
        max_wait: Duration,
        max_waiters: usize,
        observed_generation: Option<u64>,
    ) -> Result<Self, ModelCapacityRejection> {
        let mut waiter = ModelWaiter {
            counters: counters.clone(),
            model_id,
            notify: Arc::new(Notify::new()),
            queued: false,
        };
        {
            let mut states = counters.capacity.models.lock();
            let state = states.entry(model_id).or_default();
            if !state.limit_updated || observed_generation == Some(counters.capacity.generation()) {
                state.limit = effective_limit;
            }
            state.wake_front();
            if state.waiters.is_empty() && state.available() {
                state.inflight += 1;
            } else {
                if state.waiters.len() + state.lower_waiters >= max_waiters {
                    return Err(ModelCapacityRejection::QueueFull);
                }
                state.waiters.push_back(waiter.notify.clone());
                waiter.queued = true;
            }
        }
        if !waiter.queued {
            return Ok(Self {
                counters,
                model_id,
                was_queued: false,
            });
        }
        let admission = async {
            loop {
                // notify_one stores a permit even if release happened before this await.
                waiter.notify.notified().await;
                let mut states = counters.capacity.models.lock();
                let state = states.get_mut(&model_id).expect("queued model exists");
                if !state.available()
                    || !state
                        .waiters
                        .front()
                        .is_some_and(|front| Arc::ptr_eq(front, &waiter.notify))
                {
                    continue;
                }
                state.waiters.pop_front();
                state.inflight += 1;
                waiter.queued = false;
                state.wake_front();
                return Self {
                    counters: counters.clone(),
                    model_id,
                    was_queued: true,
                };
            }
        };
        tokio::time::timeout(max_wait, admission)
            .await
            .map_err(|_| ModelCapacityRejection::TimedOut)
    }

    /// Reserve on the first instance/credential capacity block; retain across watch
    /// retries and drop on upstream acquisition or return, including cancellation.
    pub fn reserve_waiter(
        &self,
        max_waiters: usize,
    ) -> Result<CapacityWaitGuard, ModelCapacityRejection> {
        let mut states = self.counters.capacity.models.lock();
        let state = states.get_mut(&self.model_id).expect("held model exists");
        if state.waiters.len() + state.lower_waiters >= max_waiters {
            return Err(ModelCapacityRejection::QueueFull);
        }
        state.lower_waiters += 1;
        Ok(CapacityWaitGuard {
            counters: self.counters.clone(),
            model_id: self.model_id,
        })
    }
}

/// A lower-level wait shares its model's queue budget until this guard is dropped.
#[must_use]
pub struct CapacityWaitGuard {
    counters: Arc<InflightCounters>,
    model_id: i64,
}

impl Drop for CapacityWaitGuard {
    fn drop(&mut self) {
        let mut states = self.counters.capacity.models.lock();
        let state = states
            .get_mut(&self.model_id)
            .expect("waiting model exists");
        debug_assert!(state.lower_waiters > 0);
        state.lower_waiters -= 1;
        if state.inflight == 0 && state.waiters.is_empty() && state.lower_waiters == 0 {
            states.remove(&self.model_id);
        }
    }
}

impl Drop for ModelCapacityPermit {
    fn drop(&mut self) {
        let mut states = self.counters.capacity.models.lock();
        let state = states.get_mut(&self.model_id).expect("held model exists");
        debug_assert!(state.inflight > 0);
        state.inflight = state.inflight.saturating_sub(1);
        state.wake_front();
        if state.inflight == 0 && state.waiters.is_empty() && state.lower_waiters == 0 {
            states.remove(&self.model_id);
        }
    }
}

struct ModelWaiter {
    counters: Arc<InflightCounters>,
    model_id: i64,
    notify: Arc<Notify>,
    queued: bool,
}

impl Drop for ModelWaiter {
    fn drop(&mut self) {
        if !self.queued {
            return;
        }
        let mut states = self.counters.capacity.models.lock();
        let state = states.get_mut(&self.model_id).expect("queued model exists");
        if let Some(index) = state
            .waiters
            .iter()
            .position(|waiter| Arc::ptr_eq(waiter, &self.notify))
        {
            state.waiters.remove(index);
        }
        state.wake_front();
        if state.inflight == 0 && state.waiters.is_empty() && state.lower_waiters == 0 {
            states.remove(&self.model_id);
        }
    }
}

pub struct CapacityPermit {
    counters: Arc<InflightCounters>,
    route_id: i64,
    instance_id: i64,
    credential_id: Option<i64>,
    released: bool,
    model: Option<ModelCapacityPermit>,
}

impl CapacityPermit {
    pub fn acquire(
        counters: Arc<InflightCounters>,
        route_id: i64,
        instance_id: i64,
        credential_id: Option<i64>,
        limits: CapacityLimits,
    ) -> Result<Self, CapacityRejection> {
        counters
            .capacity
            .acquire_at(instance_id, credential_id, limits, Instant::now())?;
        counters.enter(route_id);
        Ok(Self {
            counters,
            route_id,
            instance_id,
            credential_id,
            released: false,
            model: None,
        })
    }

    /// Transfer the model slot to the same lifetime as this outbound/stream permit.
    pub fn attach_model(&mut self, model: ModelCapacityPermit) {
        assert!(!self.released, "cannot attach a model to a finished permit");
        assert!(self.model.is_none(), "model slot already attached");
        self.model = Some(model);
    }

    pub fn finish(&mut self, cool_down: bool) {
        if !self.released {
            self.counters.capacity.release_at(
                self.instance_id,
                self.credential_id,
                cool_down,
                Instant::now(),
                now_epoch(),
            );
            self.counters.leave(self.route_id);
            self.released = true;
            self.model.take();
        }
    }
}

impl Drop for CapacityPermit {
    fn drop(&mut self) {
        self.finish(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::{poll_fn, Future};
    use std::pin::Pin;
    use std::task::Poll;

    async fn expect_pending<F: Future>(mut future: Pin<&mut F>) {
        poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
    }

    async fn model_slot(
        counters: &Arc<InflightCounters>,
        model_id: i64,
        limit: u64,
    ) -> ModelCapacityPermit {
        ModelCapacityPermit::acquire(counters.clone(), model_id, limit, Duration::from_secs(1), 8)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn four_credentials_times_five_queue_twenty_first_until_stream_drop() {
        let counters = Arc::new(InflightCounters::default());
        let limits = CapacityLimits {
            max_concurrency_per_credential: 5,
            ..Default::default()
        };
        let mut streams = Vec::new();
        for credential in 0..4 {
            for _ in 0..5 {
                let model = model_slot(&counters, 100, 20).await;
                let mut permit =
                    CapacityPermit::acquire(counters.clone(), 1, 7, Some(credential), limits)
                        .unwrap();
                permit.attach_model(model);
                streams.push(permit);
            }
        }
        let mut next = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            20,
            Duration::from_secs(1),
            8,
        ));
        expect_pending(next.as_mut()).await;
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 20);
        assert_eq!(counters.capacity.models.lock()[&100].waiters.len(), 1);
        assert_eq!(counters.capacity.snapshot(7, Some(3), limits).inflight, 20);
        assert_eq!(counters.get(1), 20);

        drop(streams.pop());
        let model = tokio::time::timeout(Duration::from_secs(1), next)
            .await
            .unwrap()
            .unwrap();
        let mut stream = CapacityPermit::acquire(counters.clone(), 1, 7, Some(3), limits).unwrap();
        stream.attach_model(model);
        assert_eq!(counters.capacity.snapshot(7, Some(3), limits).inflight, 20);
        stream.finish(false);
        stream.finish(false);
        drop(stream);
        drop(streams);
        assert!(counters.capacity.models.lock().is_empty());
        assert!(counters.capacity.instances.lock().counters.is_empty());
        assert_eq!(counters.get(1), 0);
    }

    #[tokio::test]
    async fn model_fifo_queue_is_bounded_and_cancelled_head_hands_off_wakeup() {
        let counters = Arc::new(InflightCounters::default());
        let held = model_slot(&counters, 100, 1).await;
        let mut first = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            3,
        ));
        let mut second = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            3,
        ));
        let mut third = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            3,
        ));
        expect_pending(first.as_mut()).await;
        expect_pending(second.as_mut()).await;
        expect_pending(third.as_mut()).await;
        assert!(matches!(
            ModelCapacityPermit::acquire(counters.clone(), 100, 1, Duration::from_secs(1), 3).await,
            Err(ModelCapacityRejection::QueueFull)
        ));
        drop(held);
        // The head is cancelled after receiving a stored wakeup, before consuming it.
        drop(first);
        expect_pending(third.as_mut()).await;
        let second = tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
        expect_pending(third.as_mut()).await;
        drop(second);
        let third = tokio::time::timeout(Duration::from_secs(1), third)
            .await
            .unwrap()
            .unwrap();
        drop(third);
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn model_timeout_and_cancel_remove_waiters_without_taking_lower_capacity() {
        let counters = Arc::new(InflightCounters::default());
        let held = model_slot(&counters, 100, 1).await;
        assert!(matches!(
            ModelCapacityPermit::acquire(counters.clone(), 100, 1, Duration::ZERO, 0).await,
            Err(ModelCapacityRejection::QueueFull)
        ));
        assert!(matches!(
            ModelCapacityPermit::acquire(counters.clone(), 100, 1, Duration::from_millis(1), 1)
                .await,
            Err(ModelCapacityRejection::TimedOut)
        ));
        assert!(counters.capacity.models.lock()[&100].waiters.is_empty());
        let mut cancelled = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            1,
        ));
        expect_pending(cancelled.as_mut()).await;
        drop(cancelled);
        assert!(counters.capacity.models.lock()[&100].waiters.is_empty());
        assert!(counters.capacity.instances.lock().counters.is_empty());
        assert_eq!(counters.get(1), 0);
        drop(held);
        assert!(counters.capacity.models.lock().is_empty());
        drop(model_slot(&counters, 100, 1).await);
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn model_and_lower_waiters_share_one_bounded_queue() {
        let counters = Arc::new(InflightCounters::default());
        let held = model_slot(&counters, 100, 1).await;
        assert!(matches!(
            held.reserve_waiter(0),
            Err(ModelCapacityRejection::QueueFull)
        ));
        let lower = held.reserve_waiter(2).unwrap();
        let mut queued = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            2,
        ));
        expect_pending(queued.as_mut()).await;
        assert_eq!(counters.capacity.models.lock()[&100].waiters.len(), 1);
        assert_eq!(counters.capacity.models.lock()[&100].lower_waiters, 1);
        assert!(matches!(
            held.reserve_waiter(2),
            Err(ModelCapacityRejection::QueueFull)
        ));
        assert!(matches!(
            ModelCapacityPermit::acquire(counters.clone(), 100, 1, Duration::from_secs(1), 2).await,
            Err(ModelCapacityRejection::QueueFull)
        ));
        drop(lower);
        let lower = held.reserve_waiter(2).unwrap();
        drop(queued);
        let second_lower = held.reserve_waiter(2).unwrap();
        assert_eq!(counters.capacity.models.lock()[&100].lower_waiters, 2);
        assert!(matches!(
            held.reserve_waiter(2),
            Err(ModelCapacityRejection::QueueFull)
        ));
        drop((lower, second_lower, held));
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn cancelled_lower_wait_releases_one_reservation_after_watch_retries() {
        let counters = Arc::new(InflightCounters::default());
        let held = model_slot(&counters, 100, 1).await;
        let mut availability = counters.capacity.subscribe_availability();
        let mut cancelled = Box::pin(async {
            let _wait = held.reserve_waiter(1).unwrap();
            loop {
                availability.changed().await.unwrap();
            }
        });
        expect_pending(cancelled.as_mut()).await;
        for _ in 0..2 {
            counters.capacity.availability.send_replace(());
            expect_pending(cancelled.as_mut()).await;
            assert_eq!(counters.capacity.models.lock()[&100].lower_waiters, 1);
        }
        drop(cancelled);
        assert_eq!(counters.capacity.models.lock()[&100].lower_waiters, 0);
        assert!(counters.capacity.instances.lock().counters.is_empty());
        assert_eq!(counters.get(1), 0);
        drop(held.reserve_waiter(1).unwrap());
        drop(held);
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn lower_reservation_prevents_idle_pruning_regardless_of_drop_order() {
        let counters = Arc::new(InflightCounters::default());
        let held = model_slot(&counters, 100, 1).await;
        let lower = held.reserve_waiter(1).unwrap();
        drop(held);
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 0);
        assert_eq!(counters.capacity.models.lock()[&100].lower_waiters, 1);
        // Queue bounds do not block immediate model admission when a slot is free.
        let held = ModelCapacityPermit::acquire(counters.clone(), 100, 1, Duration::ZERO, 0)
            .await
            .unwrap();
        let mut queued = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            2,
        ));
        expect_pending(queued.as_mut()).await;
        drop(held);
        drop(queued);
        assert_eq!(counters.capacity.models.lock()[&100].lower_waiters, 1);
        drop(lower);
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn lowered_model_limit_applies_to_queued_and_new_admissions() {
        let counters = Arc::new(InflightCounters::default());
        let first = model_slot(&counters, 100, 3).await;
        let second = model_slot(&counters, 100, 3).await;
        let third = model_slot(&counters, 100, 3).await;
        let mut next = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            8,
        ));
        expect_pending(next.as_mut()).await;
        drop(first);
        expect_pending(next.as_mut()).await;
        drop(second);
        expect_pending(next.as_mut()).await;
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 1);
        drop(third);
        let next = tokio::time::timeout(Duration::from_secs(1), next)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 1);
        drop(next);
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn unlimited_update_wakes_existing_queue_without_revoking_old_permits() {
        let counters = Arc::new(InflightCounters::default());
        let held = model_slot(&counters, 100, 1).await;
        let mut first = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            1,
            Duration::from_secs(1),
            8,
        ));
        expect_pending(first.as_mut()).await;
        let mut second = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            0,
            Duration::from_secs(1),
            8,
        ));
        expect_pending(second.as_mut()).await;
        let first = tokio::time::timeout(Duration::from_secs(1), first)
            .await
            .unwrap()
            .unwrap();
        let second = tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 3);
        drop((held, first, second));
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn hot_model_decrease_blocks_old_queued_snapshots_until_all_old_slots_release() {
        let counters = Arc::new(InflightCounters::default());
        let first = model_slot(&counters, 100, 2).await;
        let second = model_slot(&counters, 100, 2).await;
        assert!(!first.was_queued());
        let mut queued = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            2,
            Duration::from_secs(1),
            8,
        ));
        expect_pending(queued.as_mut()).await;
        counters.capacity.update_model_limit(100, 1);
        let mut stale = Box::pin(ModelCapacityPermit::acquire(
            counters.clone(),
            100,
            2,
            Duration::from_secs(1),
            8,
        ));
        expect_pending(stale.as_mut()).await;
        assert_eq!(counters.capacity.models.lock()[&100].limit, 1);
        drop(first);
        expect_pending(queued.as_mut()).await;
        drop(second);
        let queued = queued.await.unwrap();
        assert!(queued.was_queued());
        expect_pending(stale.as_mut()).await;
        drop((queued, stale));
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn hot_model_increase_wakes_queue_and_fresh_observation_updates_aggregate() {
        let counters = Arc::new(InflightCounters::default());
        let first = model_slot(&counters, 100, 2).await;
        let second = model_slot(&counters, 100, 2).await;
        let generation = counters.capacity.generation();
        let mut queued = Box::pin(ModelCapacityPermit::acquire_observed(
            counters.clone(),
            100,
            2,
            Duration::from_secs(1),
            8,
            generation,
        ));
        expect_pending(queued.as_mut()).await;
        counters.capacity.update_model_limit(100, 3);
        let queued = queued.await.unwrap();
        assert!(queued.was_queued());
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 3);
        let mut stale = Box::pin(ModelCapacityPermit::acquire_observed(
            counters.clone(),
            100,
            2,
            Duration::from_secs(1),
            8,
            generation,
        ));
        expect_pending(stale.as_mut()).await;
        assert_eq!(counters.capacity.models.lock()[&100].limit, 3);
        drop(stale);
        let fresh = ModelCapacityPermit::acquire_observed(
            counters.clone(),
            100,
            4,
            Duration::from_secs(1),
            8,
            counters.capacity.generation(),
        )
        .await
        .unwrap();
        assert!(!fresh.was_queued());
        assert_eq!(counters.capacity.models.lock()[&100].inflight, 4);
        assert_eq!(counters.capacity.models.lock()[&100].limit, 4);
        drop((first, second, queued, fresh));
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[test]
    fn hot_instance_limits_override_stale_attempts_even_after_idle_pruning() {
        let counters = Arc::new(InflightCounters::default());
        let old = CapacityLimits {
            max_concurrency: 2,
            max_concurrency_per_credential: 2,
            credential_cooldown_secs: 10,
        };
        let first = CapacityPermit::acquire(counters.clone(), 1, 7, Some(10), old).unwrap();
        let second = CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), old).unwrap();
        let new = CapacityLimits {
            max_concurrency: 1,
            max_concurrency_per_credential: 1,
            credential_cooldown_secs: 0,
        };
        counters.capacity.update_limits(7, new);
        drop(first);
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 3, 7, Some(10), old),
            Err(CapacityRejection::InstanceFull)
        ));
        drop(second);
        assert!(counters.capacity.instances.lock().counters.is_empty());
        let mut held = CapacityPermit::acquire(counters.clone(), 3, 7, Some(10), old).unwrap();
        held.finish(true);
        let status = counters.capacity.snapshot(7, Some(10), old);
        assert_eq!(status.max_concurrency, 1);
        assert_eq!(status.credential_cooldown_secs, 0);
        assert_eq!(status.cooldown_until, None);
        counters.capacity.update_limits(
            7,
            CapacityLimits {
                max_concurrency: 3,
                max_concurrency_per_credential: 3,
                credential_cooldown_secs: 0,
            },
        );
        let permits: Vec<_> = (0..3)
            .map(|route| {
                CapacityPermit::acquire(counters.clone(), route, 7, Some(10), new).unwrap()
            })
            .collect();
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 4, 7, Some(10), new),
            Err(CapacityRejection::InstanceFull)
        ));
        drop(permits);
        counters.capacity.update_limits(
            7,
            CapacityLimits {
                max_concurrency: 0,
                max_concurrency_per_credential: 1,
                credential_cooldown_secs: 0,
            },
        );
        let held = CapacityPermit::acquire(counters.clone(), 1, 7, Some(10), old).unwrap();
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), old),
            Err(CapacityRejection::CredentialFull)
        ));
        drop(held);
        assert!(counters.capacity.instances.lock().counters.is_empty());
        assert_eq!(counters.capacity.instances.lock().limits.len(), 1);
    }

    #[test]
    fn hot_enabled_cooldown_applies_to_failure_of_an_existing_permit() {
        let counters = Arc::new(InflightCounters::default());
        let mut held =
            CapacityPermit::acquire(counters.clone(), 1, 7, Some(10), CapacityLimits::default())
                .unwrap();
        counters.capacity.update_limits(
            7,
            CapacityLimits {
                credential_cooldown_secs: 10,
                ..Default::default()
            },
        );
        held.finish(true);
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), CapacityLimits::default()),
            Err(CapacityRejection::Cooling { .. })
        ));
        counters
            .capacity
            .update_limits(7, CapacityLimits::default());
        assert!(counters.capacity.instances.lock().counters.is_empty());
    }

    #[tokio::test]
    async fn models_share_lower_limits_and_subscribe_before_retry_prevents_lost_wakeup() {
        let counters = Arc::new(InflightCounters::default());
        let limits = CapacityLimits {
            max_concurrency: 2,
            max_concurrency_per_credential: 1,
            ..Default::default()
        };
        let mut held = CapacityPermit::acquire(counters.clone(), 1, 7, Some(10), limits).unwrap();
        held.attach_model(model_slot(&counters, 100, 1).await);
        let model = model_slot(&counters, 200, 1).await;
        let mut availability = counters.capacity.subscribe_availability();
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), limits),
            Err(CapacityRejection::CredentialFull)
        ));
        let mut other = CapacityPermit::acquire(counters.clone(), 2, 7, Some(11), limits).unwrap();
        other.attach_model(model);
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 3, 7, Some(12), limits),
            Err(CapacityRejection::InstanceFull)
        ));
        assert_eq!(counters.get(3), 0);
        // Release before changed() is first polled, just like candidate scanning.
        drop(held);
        tokio::time::timeout(Duration::from_secs(1), availability.changed())
            .await
            .unwrap()
            .unwrap();
        let next = CapacityPermit::acquire(counters.clone(), 3, 7, Some(10), limits).unwrap();
        drop((next, other));
        assert!(counters.capacity.models.lock().is_empty());
        assert!(counters.capacity.instances.lock().counters.is_empty());
    }

    #[tokio::test]
    async fn concurrent_model_admission_never_oversells() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let counters = Arc::new(InflightCounters::default());
        let barrier = Arc::new(tokio::sync::Barrier::new(32));
        let active = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..32 {
            let (counters, barrier, active) = (counters.clone(), barrier.clone(), active.clone());
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                let permit =
                    ModelCapacityPermit::acquire(counters, 100, 5, Duration::from_secs(1), 32)
                        .await
                        .unwrap();
                assert!(active.fetch_add(1, Ordering::SeqCst) < 5);
                tokio::task::yield_now().await;
                active.fetch_sub(1, Ordering::SeqCst);
                drop(permit);
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert!(counters.capacity.models.lock().is_empty());
    }

    #[tokio::test]
    async fn lower_availability_changes_preserve_immediate_cooldown_errors() {
        let counters = Arc::new(InflightCounters::default());
        let limits = CapacityLimits {
            max_concurrency_per_credential: 1,
            credential_cooldown_secs: 10,
            ..Default::default()
        };
        let mut availability = counters.capacity.subscribe_availability();
        let mut held = CapacityPermit::acquire(counters.clone(), 1, 7, Some(10), limits).unwrap();
        held.attach_model(model_slot(&counters, 100, 1).await);
        held.finish(true);
        assert!(availability.has_changed().unwrap());
        availability.borrow_and_update();
        assert!(counters.capacity.models.lock().is_empty());
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), limits),
            Err(CapacityRejection::Cooling { .. })
        ));
        counters.capacity.update_limits(7, limits);
        assert!(availability.has_changed().unwrap());
        availability.borrow_and_update();
        counters.capacity.clear_cooldowns(7);
        assert!(availability.has_changed().unwrap());
        assert!(CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), limits).is_ok());
    }

    #[test]
    fn two_level_admission_is_atomic_and_drop_releases_once() {
        let counters = Arc::new(InflightCounters::default());
        let limits = CapacityLimits {
            max_concurrency: 2,
            max_concurrency_per_credential: 1,
            ..Default::default()
        };
        let mut a = CapacityPermit::acquire(counters.clone(), 1, 7, Some(10), limits).unwrap();
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 2, 7, Some(10), limits),
            Err(CapacityRejection::CredentialFull)
        ));
        let b = CapacityPermit::acquire(counters.clone(), 2, 7, Some(11), limits).unwrap();
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 3, 7, Some(12), limits),
            Err(CapacityRejection::InstanceFull)
        ));
        assert_eq!(counters.capacity.snapshot(7, Some(10), limits).inflight, 2);
        a.finish(false);
        a.finish(false);
        drop(a);
        drop(b);
        assert_eq!(counters.capacity.snapshot(7, Some(10), limits).inflight, 0);
        assert_eq!(counters.get(1), 0);
        assert_eq!(counters.get(2), 0);
    }

    #[test]
    fn cooldown_is_credential_scoped_and_expires_without_fail_open() {
        let state = CapacityState::default();
        let now = Instant::now();
        let limits = CapacityLimits {
            credential_cooldown_secs: 10,
            ..Default::default()
        };
        state.acquire_at(7, Some(10), limits, now).unwrap();
        state.acquire_at(7, Some(10), limits, now).unwrap();
        state.release_at(7, Some(10), true, now, 100);
        state.release_at(7, Some(10), false, now, 100);
        assert!(matches!(
            state.acquire_at(7, Some(10), limits, now),
            Err(CapacityRejection::Cooling { .. })
        ));
        state.acquire_at(7, Some(11), limits, now).unwrap();
        state.acquire_at(8, Some(10), limits, now).unwrap();
        state
            .acquire_at(7, Some(10), limits, now + Duration::from_secs(10))
            .unwrap();
    }

    #[test]
    fn anonymous_counts_only_instance_and_zero_disables_limits() {
        let counters = Arc::new(InflightCounters::default());
        let limits = CapacityLimits {
            max_concurrency: 1,
            max_concurrency_per_credential: 1,
            ..Default::default()
        };
        let a = CapacityPermit::acquire(counters.clone(), 1, 7, None, limits).unwrap();
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 2, 7, None, limits),
            Err(CapacityRejection::InstanceFull)
        ));
        drop(a);
        let all: Vec<_> = (0..20)
            .map(|r| {
                CapacityPermit::acquire(counters.clone(), r, 7, Some(10), CapacityLimits::default())
                    .unwrap()
            })
            .collect();
        assert_eq!(
            counters
                .capacity
                .snapshot(7, Some(10), CapacityLimits::default())
                .inflight,
            20
        );
        drop(all);
        assert_eq!(
            counters
                .capacity
                .snapshot(7, None, CapacityLimits::default())
                .inflight,
            0
        );
    }

    #[test]
    fn huge_cooldown_and_hot_disable_do_not_overflow_or_rearm() {
        let state = CapacityState::default();
        let now = Instant::now();
        let limits = CapacityLimits {
            credential_cooldown_secs: CAPACITY_MAX_INTEGER,
            ..Default::default()
        };
        state.acquire_at(7, Some(1), limits, now).unwrap();
        state.release_at(7, Some(1), true, now, 100);
        assert!(matches!(
            state.acquire_at(7, Some(1), limits, now),
            Err(CapacityRejection::Cooling { .. })
        ));
        state.acquire_at(7, Some(2), limits, now).unwrap();
        state.update_limits(7, CapacityLimits::default());
        state.release_at(7, Some(2), true, now, 100);
        assert_eq!(state.snapshot(7, Some(2), limits).cooldown_until, None);
    }

    #[test]
    fn lowered_capacity_keeps_old_permits_and_blocks_new_admission() {
        let counters = Arc::new(InflightCounters::default());
        let old = CapacityLimits {
            max_concurrency: 2,
            ..Default::default()
        };
        let a = CapacityPermit::acquire(counters.clone(), 1, 7, Some(1), old).unwrap();
        let b = CapacityPermit::acquire(counters.clone(), 2, 7, Some(2), old).unwrap();
        let new = CapacityLimits {
            max_concurrency: 1,
            ..old
        };
        assert!(matches!(
            CapacityPermit::acquire(counters.clone(), 3, 7, Some(3), new),
            Err(CapacityRejection::InstanceFull)
        ));
        drop(a);
        assert_eq!(counters.capacity.snapshot(7, None, new).inflight, 1);
        drop(b);
        assert!(CapacityPermit::acquire(counters, 3, 7, Some(3), new).is_ok());
    }

    #[test]
    fn headroom_observes_slots_without_mutating() {
        let state = CapacityState::default();
        let limits = CapacityLimits {
            max_concurrency: 2,
            max_concurrency_per_credential: 1,
            credential_cooldown_secs: 0,
        };
        let now = Instant::now();
        let h = state.headroom(7, &[10], limits);
        assert!(h.instance_free && h.credential_free && !h.credential_cooling);
        state.acquire_at(7, Some(10), limits, now).unwrap();
        let h = state.headroom(7, &[10], limits);
        assert!(h.instance_free);
        assert!(!h.credential_free);
        assert!(!h.credential_cooling);
        let h = state.headroom(7, &[10, 11], limits);
        assert!(h.credential_free);
        state.acquire_at(7, Some(11), limits, now).unwrap();
        let h = state.headroom(7, &[10, 11], limits);
        assert!(!h.instance_free);
        let cooling = CapacityLimits {
            credential_cooldown_secs: 10,
            ..limits
        };
        state.update_limits(7, cooling);
        state.release_at(7, Some(10), true, now, 100);
        let h = state.headroom(7, &[10], cooling);
        assert!(!h.credential_free);
        assert!(h.credential_cooling);
        let h = state.headroom(7, &[], limits);
        assert!(h.credential_free);
    }

    #[test]
    fn simultaneous_admission_never_oversells() {
        let counters = Arc::new(InflightCounters::default());
        let barrier = Arc::new(std::sync::Barrier::new(32));
        let held = Arc::new(std::sync::Barrier::new(32));
        let limits = CapacityLimits {
            max_concurrency: 5,
            max_concurrency_per_credential: 3,
            ..Default::default()
        };
        let threads: Vec<_> = (0..32)
            .map(|i| {
                let (counters, barrier, held) = (counters.clone(), barrier.clone(), held.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let permit =
                        CapacityPermit::acquire(counters.clone(), i, 7, Some(i % 2), limits);
                    held.wait();
                    let status = counters.capacity.snapshot(7, Some(i % 2), limits);
                    assert!(status.inflight <= 5);
                    assert!(status.credential_inflight <= 3);
                    drop(permit);
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(counters.capacity.snapshot(7, None, limits).inflight, 0);
    }
}
