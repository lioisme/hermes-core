//! A single import facade for independently usable routing infrastructure.
//!
//! The host supplies candidates, HTTP clients and persistence. No database schema or
//! commercial policy is required by this facade.
//!
//! ```
//! use hermes_core_kit::{routing, usage};
//!
//! let candidates = [routing::RouteLeg {
//!     id: 1, physical_model_id: 10, weight: 1, priority: 0, position: 0, is_active: 1,
//! }];
//! let rotation = routing::RotationState::default();
//! let ordered = routing::select_order("ordered", 42, &candidates, &rotation);
//! assert_eq!(ordered[0].id, 1);
//!
//! let mut summary = usage::UsageSummary::default();
//! summary.record(usage::UsageSample {
//!     input_tokens: 12, output_tokens: 5, succeeded: true, duration: None,
//! });
//! assert_eq!(summary.total_tokens(), 17);
//! ```

pub use hermes_core_ai_lexicon as ai_lexicon;
pub use hermes_core_data as data;
pub use hermes_core_driver_support as driver_support;
pub use hermes_core_drivers as drivers;
pub use hermes_core_modelcatalog as modelcatalog;
pub use hermes_core_pricing as pricing;
pub use hermes_core_primitives as primitives;
pub use hermes_core_protocol_anthropic_messages as anthropic;
pub use hermes_core_protocol_gemini as gemini;
pub use hermes_core_protocol_openai_completions as chat_completions;
pub use hermes_core_protocol_openai_responses as responses;
pub use hermes_core_routing as routing;
pub use hermes_core_usage as usage;
