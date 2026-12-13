//! NextEDA wire types for the desktop, sidecar, and EDA adapter port.
mod capabilities;
mod desktop;
pub mod eda;
mod rpc;
mod verification;

pub use capabilities::*;
pub use desktop::*;
pub use rpc::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;
use ts_rs::TS;
pub use verification::*;

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Initialize {
    #[schemars(inner(range(max = u32::MAX)))]
    pub supported_versions: Vec<NonZeroU32>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct Negotiated {
    #[schemars(range(max = u32::MAX))]
    pub version: NonZeroU32,
}

pub const PROTOCOL_VERSION: NonZeroU32 = NonZeroU32::new(1).unwrap();

impl Initialize {
    pub fn negotiate(&self) -> Result<Negotiated, RpcError> {
        if self.supported_versions.contains(&PROTOCOL_VERSION) {
            Ok(Negotiated {
                version: PROTOCOL_VERSION,
            })
        } else {
            Err(RpcError {
                code: error_code::UNSUPPORTED_VERSION,
                message: format!("没有共同的协议版本，支持 v{PROTOCOL_VERSION}"),
            })
        }
    }
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum SidecarRequest {
    Initialize(Call<InitializeMethod, Initialize>),
    Ping(Call<PingMethod, Empty>),
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum SidecarMessage {
    Request(Object<SidecarRequest>),
    Initialized(Object<Success<Negotiated>>),
    Pong(Object<Success<Empty>>),
    Error(Object<Failure>),
}
