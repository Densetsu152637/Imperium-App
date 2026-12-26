//! Claude over Anthropic's Messages API (`POST /v1/messages`): the model table and the
//! translation of a Chat Completions shaped request into a Messages request.

// The client that reads these arrives with the stream decoder.
#![cfg_attr(not(test), allow(dead_code))]

pub(crate) mod models;
mod request;
