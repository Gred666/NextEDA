use crate::rpc::*;
use crate::verification::{
    CurrentProject, ProjectRef, ReportPageRequest, ReportPageResult, ReportSummaryResult,
    VerificationChangedNotification, VerificationReportResult,
};
use crate::{EdaCapabilities, EdaCapabilitiesMethod, Initialize, Negotiated};
use serde::{Deserialize, Serialize};
use ts_rs::{Config, TS};

macro_rules! desktop_calls {
    ($($request:ident($method:ty, $params:ty) => $reply:ident($result:ty)),+ $(,)?) => {
        #[derive(Debug, Deserialize, Serialize, TS)]
        #[ts(export_to = "index.ts")]
        #[serde(untagged)]
        pub enum DesktopRequest {
            $($request(Call<$method, $params>),)+
        }

        /// Successful replies to desktop requests are interpreted using the pending method.
        #[derive(Debug, Deserialize, Serialize, TS)]
        #[ts(export_to = "index.ts")]
        #[serde(untagged)]
        pub enum DesktopResult {
            $($reply($result),)+
        }

        /// TypeScript method literals and their successful result types, for contract generation.
        pub fn desktop_result_types(config: &Config) -> impl IntoIterator<Item = (String, String)> {
            [$((<$method as TS>::inline(config), <$result as TS>::name(config))),+]
        }
    };
}

desktop_calls! {
    Initialize(InitializeMethod, Initialize) => Initialized(Negotiated),
    StartThread(ThreadStartMethod, Empty) => ThreadStarted(ThreadStarted),
    StartTurn(TurnStartMethod, StartTurn) => TurnStarted(TurnStarted),
    EdaCapabilities(EdaCapabilitiesMethod, Empty) => EdaCapabilities(EdaCapabilities),
    CurrentProject(ProjectCurrentMethod, Empty) => ProjectCurrent(CurrentProject),
    VerificationReport(VerificationReportMethod, ProjectRef) => VerificationReport(VerificationReportResult),
    ReportSummary(ReportSummaryMethod, ProjectRef) => ReportSummary(ReportSummaryResult),
    ReportPage(ReportPageMethod, ReportPageRequest) => ReportPage(ReportPageResult),
    Cancel(TurnCancelMethod, TurnRef) => Cancelled(Empty),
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

/// Messages dispatched by the desktop session, including replies to desktop calls.
#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum FromCore {
    Approval(#[ts(as = "CoreRequest")] Object<CoreRequest>),
    Event(#[ts(as = "CoreEvent")] Object<CoreEvent>),
    Reply(Reply<DesktopResult>),
}

/// All core-to-desktop wire messages, including project-level notifications.
#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum CoreMessage {
    Session(FromCore),
    VerificationChanged(VerificationChangedNotification),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum FromDesktop {
    Request(#[ts(as = "DesktopRequest")] Object<DesktopRequest>),
    ApprovalReply(Reply<ApprovalReply>),
}
