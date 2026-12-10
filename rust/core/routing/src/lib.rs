//! Neutral routing primitives: candidate ordering, circuit breakers, cooldowns,
//! capacity admission, attempt planning and retry policy.
//!
//! Request orchestration and persistence contracts belong to their consumers.
pub mod capacity;
pub mod health;
pub mod planning;
pub mod policy;
pub mod rematch;
pub mod resilience;
pub mod strategy;

pub use health::{
    demote_key_for, AccountKey, AccountWindowKey, BreakerState, LegHealth, LegHealthRow, LegKey,
};
pub use planning::{
    attempt_policy, plan_attempts, AttemptPolicy, AttemptPolicyKind, AttemptSlot, EndpointSlot,
    KeyRotation, ATTEMPT_POLICY_KINDS,
};
pub use policy::{
    route_policy, FailoverPolicy, InflightCounters, LeastInflightPolicy, PolicyCtx,
    PriorityWeightPolicy, RandomPolicy, RoutePolicy, RoutePolicyKind, WeightedRoundRobinPolicy,
    ROUTE_POLICY_KINDS,
};
// UNBIENNIUM P4-⑥:RateGovernor 迁址 hermes_core_primitives::rate_governor(限流关节=中立技术底座;
// 判定原语仍单源,编排面经 shared 引用;BH-I3 挂名纠偏)
pub use resilience::{ErrorRateWindow, ResilienceParams, RetryBudget};
pub use strategy::{select_order, RotationState, RouteLeg};
