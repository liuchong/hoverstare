//! Native four-protocol client, Canonical Stream IR, and codec layer (spec 21).

pub mod anthropic;
pub mod client;
pub mod gemini;
pub mod ir;
pub mod openai_chat;
pub mod openai_responses;

pub use client::{
    AnySseDecoder, AnySseEncoder, ProtocolClient, ProtocolResponse, UpstreamError, build_headers,
    decode_response, encode_request, encode_response, endpoint_url, is_loopback_url,
    is_transient_status,
};
pub use ir::{
    CanonicalMessage, CanonicalPart, CanonicalReply, CanonicalRequest, CanonicalStreamEvent,
    CanonicalToolDef, CanonicalToolResult, StopReason, StreamAccumulator,
};
