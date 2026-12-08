use crate::rpc::*;
use crate::{Initialize, Negotiated};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum DesktopRequest {
    Initialize(Call<InitializeMethod, Initialize>),
    StartThread(Call<ThreadStartMethod, Empty>),
    StartTurn(Call<TurnStartMethod, StartTurn>),
    Cancel(Call<TurnCancelMethod, TurnRef>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum CoreRequest {
    Approval(Call<ApprovalMethod, Approval>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum CoreEvent {
    ItemStarted(Notification<ItemStartedMethod, ItemRef>),
    ItemDelta(Notification<ItemDeltaMethod, ItemText>),
    ItemCompleted(Notification<ItemCompletedMethod, ItemText>),
    TurnCompleted(Notification<TurnCompletedMethod, TurnEnd>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartTurn {
    pub thread_id: Id,
    pub input: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadStarted {
    pub thread_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnStarted {
    pub turn_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRef {
    pub thread_id: Id,
    pub turn_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemRef {
    pub thread_id: Id,
    pub turn_id: Id,
    pub item_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemText {
    pub thread_id: Id,
    pub turn_id: Id,
    pub item_id: Id,
    pub text: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Approval {
    pub thread_id: Id,
    pub turn_id: Id,
    pub summary: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct ApprovalReply {
    pub decision: Decision,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailedTurn {
    pub status: FailedStatus,
    pub thread_id: Id,
    pub turn_id: Id,
    #[ts(as = "RpcError")]
    pub error: Object<RpcError>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinishedTurn {
    pub status: FinishedStatus,
    pub thread_id: Id,
    pub turn_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum TurnEnd {
    Finished(FinishedTurn),
    Failed(FailedTurn),
}

/// Successful replies to desktop requests are interpreted using the pending method.
#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum DesktopResult {
    Initialized(Negotiated),
    ThreadStarted(ThreadStarted),
    TurnStarted(TurnStarted),
    Cancelled(Empty),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum FromCore {
    Approval(#[ts(as = "CoreRequest")] Object<CoreRequest>),
    Event(#[ts(as = "CoreEvent")] Object<CoreEvent>),
    Reply(Reply<DesktopResult>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum FromDesktop {
    Request(#[ts(as = "DesktopRequest")] Object<DesktopRequest>),
    ApprovalReply(Reply<ApprovalReply>),
}
