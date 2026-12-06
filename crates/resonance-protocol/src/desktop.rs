use crate::{Call, Empty, Id, Initialize, Negotiated, Notification, Object, Reply, RpcError};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(tag = "method")]
pub enum DesktopRequest {
    #[serde(rename = "initialize")]
    Initialize(Call<Initialize>),
    #[serde(rename = "thread/start")]
    StartThread(Call<Empty>),
    #[serde(rename = "turn/start")]
    StartTurn(Call<StartTurn>),
    #[serde(rename = "turn/cancel")]
    Cancel(Call<TurnRef>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(tag = "method")]
pub enum CoreRequest {
    #[serde(rename = "approval/request")]
    Approval(Call<Approval>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(tag = "method")]
pub enum CoreEvent {
    #[serde(rename = "item/started")]
    ItemStarted(Notification<ItemRef>),
    #[serde(rename = "item/delta")]
    ItemDelta(Notification<ItemText>),
    #[serde(rename = "item/completed")]
    ItemCompleted(Notification<ItemText>),
    #[serde(rename = "turn/completed")]
    TurnCompleted(Notification<TurnEnd>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartTurn {
    pub thread_id: Id,
    pub input: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadStarted {
    pub thread_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnStarted {
    pub turn_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRef {
    pub thread_id: Id,
    pub turn_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemRef {
    pub thread_id: Id,
    pub turn_id: Id,
    pub item_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemText {
    pub thread_id: Id,
    pub turn_id: Id,
    pub item_id: Id,
    pub text: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Approval {
    pub thread_id: Id,
    pub turn_id: Id,
    pub summary: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Allow,
    Deny,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ApprovalReply {
    pub decision: Decision,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailedTurn {
    pub thread_id: Id,
    pub turn_id: Id,
    #[ts(as = "RpcError")]
    pub error: Object<RpcError>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum TurnEnd {
    Completed(TurnRef),
    Denied(TurnRef),
    Cancelled(TurnRef),
    Failed(FailedTurn),
}

/// Successful replies to desktop requests are interpreted using the pending method.
#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(untagged)]
pub enum DesktopResult {
    Initialized(Negotiated),
    ThreadStarted(ThreadStarted),
    TurnStarted(TurnStarted),
    Cancelled(Empty),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(untagged)]
pub enum FromCore {
    Approval(CoreRequest),
    Event(CoreEvent),
    Reply(Reply<DesktopResult>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(untagged)]
pub enum FromDesktop {
    Request(DesktopRequest),
    ApprovalReply(Reply<ApprovalReply>),
}
