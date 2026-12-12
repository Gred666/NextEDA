use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{fmt, marker::PhantomData};
use ts_rs::TS;

/// Require a named JSON object. Serde also accepts positional arrays for
/// ordinary structs, which would disagree with our JSON Schema and TS types.
#[derive(Debug, Clone, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[schemars(transparent)]
pub struct Object<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        struct Fields<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Fields<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }

        de.deserialize_map(Fields(PhantomData))
    }
}

#[derive(Debug, Serialize, JsonSchema, TS, Clone, PartialEq, Eq, Hash)]
#[ts(export_to = "index.ts")]
pub struct Id(#[schemars(length(min = 1))] String);

impl TryFrom<String> for Id {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() {
            Err("expected a non-empty identifier")
        } else {
            Ok(Self(value))
        }
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        String::deserialize(de)?
            .try_into()
            .map_err(de::Error::custom)
    }
}

// JSON-RPC literals must be strings. Serde's default unit-enum decoder
// additionally accepts a one-key object (including for approval decisions).
macro_rules! wire_strings {
    ($name:ident { $($variant:ident = $wire:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema, TS)]
        #[ts(export_to = "index.ts")]
        pub enum $name {
            $(#[serde(rename = $wire)] $variant),+
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
                let value = std::borrow::Cow::<'de, str>::deserialize(de)?;
                match value.as_ref() {
                    $($wire => Ok(Self::$variant),)+
                    other => Err(de::Error::unknown_variant(other, &[$($wire),+])),
                }
            }
        }
    };
}

pub(crate) use wire_strings;

wire_strings!(JsonRpc { V2 = "2.0" });
wire_strings!(Decision { Allow = "allow", Deny = "deny" });

wire_strings!(InitializeMethod { Method = "initialize" });
wire_strings!(ThreadStartMethod { Method = "thread/start" });
wire_strings!(TurnStartMethod { Method = "turn/start" });
wire_strings!(TurnCancelMethod { Method = "turn/cancel" });
wire_strings!(ApprovalMethod { Method = "approval/request" });
wire_strings!(ItemStartedMethod { Method = "item/started" });
wire_strings!(ItemDeltaMethod { Method = "item/delta" });
wire_strings!(ItemCompletedMethod { Method = "item/completed" });
wire_strings!(TurnCompletedMethod { Method = "turn/completed" });
wire_strings!(ProjectCurrentMethod { Method = "project/current" });
wire_strings!(VerificationReportMethod { Method = "verification/report" });
wire_strings!(ReportSummaryMethod { Method = "verification/report/summary" });
wire_strings!(ReportPageMethod { Method = "verification/report/page" });
wire_strings!(PingMethod { Method = "ping" });
wire_strings!(FinishedStatus { Completed = "completed", Denied = "denied", Cancelled = "cancelled" });
wire_strings!(FailedStatus { Failed = "failed" });

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
#[ts(type = "Record<string, never>")]
pub struct Empty {}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct Call<M, P> {
    pub method: M,
    pub jsonrpc: JsonRpc,
    pub id: Id,
    #[ts(as = "P")]
    pub params: Object<P>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct Notification<M, P> {
    pub method: M,
    pub jsonrpc: JsonRpc,
    #[ts(as = "P")]
    pub params: Object<P>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct Success<R> {
    pub jsonrpc: JsonRpc,
    pub id: Id,
    #[ts(as = "R")]
    pub result: Object<R>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct RpcError {
    #[schemars(range(min = i32::MIN, max = i32::MAX))]
    pub code: i32,
    pub message: String,
}

/// Known v1 codes. Unknown i32 codes remain decodable for newer peers.
pub mod error_code {
    macro_rules! codes {
        ($($name:ident = $value:expr),+ $(,)?) => {
            $(pub const $name: i32 = $value;)+
            pub const ALL: &[(&str, i32)] = &[$((stringify!($name), $name)),+];
        };
    }

    codes! {
        PARSE_ERROR = -32700,
        INVALID_REQUEST = -32600,
        METHOD_NOT_FOUND = -32601,
        INVALID_PARAMS = -32602,
        INTERNAL_ERROR = -32603,
        UNSUPPORTED_VERSION = 1001,
        STATE_CONFLICT = 1002,
        TARGET_NOT_FOUND = 1003,
        EXECUTION_FAILED = 1004,
    }
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum ErrorId {
    Known(Id),
    Unknown(()),
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct Failure {
    pub jsonrpc: JsonRpc,
    pub id: ErrorId,
    #[ts(as = "RpcError")]
    pub error: Object<RpcError>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum Reply<R> {
    Success(#[ts(as = "Success<R>")] Object<Success<R>>),
    Error(#[ts(as = "Failure")] Object<Failure>),
}
