//! The store's internal refusal reason (yaadgaar 154, ruling (a)): read here,
//! logged and counted, and never part of an answer.
//!
//! `project-db` attaches it as a `yadgar.store` ErrorInfo detail. Both readers,
//! `passthrough` and `relay_refusal`, answer with a NEW status built from the
//! code and a message, so the detail and the store hop's metadata never reach
//! the caller: that new status IS the strip.

use tonic::Status;
use yadgar_telemetry::grpc::store_refusal::reason_of;
use yadgar_telemetry::pb::yadgar::common::v1::StoreRefusalReason;

/// The counter of `project-db` refusals, by the store's reason.
///
/// One label, `reason`, whose values are the `StoreRefusalReason` names and
/// nothing else: `reason_of` reads every detail it does not recognise as
/// UNSPECIFIED, so the set is closed whatever arrives (D67).
pub(super) const STORE_REFUSAL_TOTAL: &str = "yadgar_project_store_refusal_total";

/// The reason `project-db` attached to `failed`, counted when `failed` is a
/// REFUSAL: a store that answered and said no. A store that could not answer
/// (UNAVAILABLE, DEADLINE_EXCEEDED, INTERNAL, anything unlisted) is a failure,
/// not a refusal, and is not counted.
pub(super) fn store_reason(failed: &Status) -> StoreRefusalReason {
    use tonic::Code::{Aborted, AlreadyExists, FailedPrecondition, InvalidArgument, NotFound};
    let reason = reason_of(failed);
    if matches!(
        failed.code(),
        FailedPrecondition | NotFound | AlreadyExists | InvalidArgument | Aborted
    ) {
        metrics::counter!(STORE_REFUSAL_TOTAL, "reason" => reason.as_str_name()).increment(1);
    }
    reason
}

#[cfg(test)]
mod tests {
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};
    use tonic::{Code, Status};
    use tonic_types::StatusExt as _;
    use yadgar_telemetry::grpc::store_refusal::refuse;
    use yadgar_telemetry::pb::yadgar::common::v1::StoreRefusalReason;

    use super::STORE_REFUSAL_TOTAL;
    use crate::service::passthrough;
    use crate::service::sync::relay_refusal;

    const WORDS: &str = "column path of table project rejected 'sable ibis 7373'";

    /// What `answer` returns for `status`, and every `reason` label counted.
    fn counted(status: Status, answer: fn(Status, &str) -> Status) -> (Status, Vec<(String, u64)>) {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let answered = metrics::with_local_recorder(&recorder, || answer(status, "op"));
        // ONE SNAPSHOT: `snapshot` drains the registry.
        let labels = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter(|(key, ..)| key.key().name() == STORE_REFUSAL_TOTAL)
            .map(|(key, _, _, value)| {
                let label = key
                    .key()
                    .labels()
                    .find(|l| l.key() == "reason")
                    .map(|l| l.value().to_string())
                    .unwrap_or_default();
                let DebugValue::Counter(n) = value else {
                    panic!("the refusal counter is not a counter: {value:?}");
                };
                (label, n)
            })
            .collect();
        (answered, labels)
    }

    /// Both readers take the reason: each one increments the counter under its
    /// OWN label, and neither answer carries a detail. `passthrough` still
    /// answers the code's sentence; the relay still answers the store's words.
    ///
    /// Catches: a counter labelled with a constant; a reader that reads no
    /// reason; a relay or passthrough that copies the store's details.
    #[test]
    fn passthrough_maps_by_reason() {
        for reason in [
            StoreRefusalReason::VersionMoved,
            StoreRefusalReason::NotFoundInScope,
            StoreRefusalReason::NotModifiable,
        ] {
            let name = reason.as_str_name().to_string();
            let (passed, labels) = counted(refuse(Code::NotFound, reason, WORDS), passthrough);
            assert_eq!(labels, vec![(name.clone(), 1)], "passthrough {reason:?}");
            assert_eq!(
                passed.message(),
                "no registered project is that path or an ancestor of it"
            );
            assert!(passed.details().is_empty(), "passthrough {reason:?}");

            let (relayed, labels) = counted(
                refuse(Code::FailedPrecondition, reason, WORDS),
                relay_refusal,
            );
            assert_eq!(labels, vec![(name, 1)], "relay {reason:?}");
            assert_eq!(
                (relayed.code(), relayed.message()),
                (Code::FailedPrecondition, WORDS)
            );
            assert!(relayed.details().is_empty(), "relay {reason:?}");
        }
    }

    /// No detail, or another domain's: UNSPECIFIED, so the label set stays
    /// closed (D67), and the answer is today's.
    #[test]
    fn a_missing_or_foreign_detail_counts_as_unspecified() {
        let foreign = Status::with_error_details(
            Code::FailedPrecondition,
            WORDS,
            tonic_types::ErrorDetails::with_error_info(
                "STORE_REFUSAL_REASON_NOT_MODIFIABLE",
                "example.com",
                std::collections::HashMap::new(),
            ),
        );
        for status in [Status::failed_precondition(WORDS), foreign] {
            let (relayed, labels) = counted(status, relay_refusal);
            assert_eq!(
                labels,
                vec![("STORE_REFUSAL_REASON_UNSPECIFIED".to_string(), 1)]
            );
            assert_eq!(relayed.message(), WORDS);
            assert!(relayed.details().is_empty());
        }
    }

    /// The counter counts REFUSALS, not a store that could not answer.
    #[test]
    fn a_store_that_did_not_answer_is_not_a_refusal() {
        for code in [Code::Unavailable, Code::DeadlineExceeded, Code::Internal] {
            let (_, labels) = counted(Status::new(code, WORDS), passthrough);
            assert!(labels.is_empty(), "{code:?}: {labels:?}");
        }
    }
}
