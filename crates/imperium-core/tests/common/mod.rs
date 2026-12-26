//! Shared fixtures for core integration tests.

// Each integration target uses only the helpers it needs.
#![allow(dead_code)]

pub(crate) mod config;
pub(crate) mod events;
pub(crate) mod git;
pub(crate) mod http;
pub(crate) mod rpc;
