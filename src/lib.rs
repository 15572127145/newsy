//! Newsy: an agentic daily news briefing.
//!
//! The binary is a thin wrapper around this library so that the research loop,
//! storage and delivery code can be exercised without a live model or bot.

pub mod agent;
pub mod bot;
pub mod cli;
pub mod config;
pub mod delivery;
pub mod fetch;
pub mod llm;
pub mod pair;
pub mod report;
pub mod scheduler;
pub mod search;
pub mod service;
pub mod setup;
pub mod store;
pub mod util;
