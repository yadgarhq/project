//! `ProjectService.RegisterPrivateProject` — the gateway's one write verb
//! (ADR-1767, yaadgaar 1060).
//!
//! Its own file for the same reason as `sync.rs` and `list.rs`: it decides who
//! may call it. It also decides the PATH: the request never carries one, and
//! this tier builds `local/<seg>/<owner>/<repo>` from the attested
//! `scope.user_id`, so a caller can only ever name its own segment. The gRPC
//! handler stays with the others in `ProjectService`'s impl and calls
//! [`Project::register_as`].

use tonic::Status;
use yadgar_dial::Deadline;

use super::sync::relay_refusal;
use super::Project;
use crate::pb::yadgar::common::v1::Scope;
use crate::pb::yadgar::project::v1 as pb;

/// The ONE caller `RegisterPrivateProject` admits: the common name on the
/// gateway's client leaf, as `platform` issues it (`gateway-client-tls`).
/// Compared EXACTLY, as [`super::SYNC_CALLER`] and [`super::LIST_CALLER`] are.
/// A constant and not a knob, for the reason `LIST_CALLER` gives.
pub const REGISTER_CALLER: &str = "gateway-caller";

/// The prefix `iam-db` mints every user id with: `yadgar:user:<uuidv7>`.
const USER_ID_PREFIX: &str = "yadgar:user:";

/// The reserved root every private path lives under (ADR-0954).
const PRIVATE_ROOT: &str = "local";

impl Project {
    /// THE REGISTRATION, for a caller whose identity has already been read.
    ///
    /// **THE GRPC HANDLER IS THE ONLY PRODUCTION CALLER**, and it passes the
    /// common name of the verified client leaf, as [`Project::sync_as`] is
    /// passed it.
    ///
    /// **THE ORDER IS THE CONTRACT'S:** the caller (`PERMISSION_DENIED`), then
    /// the principal, then the repo (both `INVALID_ARGUMENT`). Every check runs
    /// before the relay, so a refused call never reaches the store. The store
    /// still validates the path it is sent; this tier refuses only what the
    /// contract says THIS tier refuses, and never repairs a `repo`.
    pub async fn register_as(
        &self,
        caller: Option<&str>,
        deadline: Deadline,
        req: pb::ProjectServiceRegisterPrivateProjectRequest,
    ) -> Result<pb::ProjectServiceRegisterPrivateProjectResponse, Status> {
        let seg = admit(caller, req.scope.as_ref())?.to_owned();

        // EXHAUSTIVE, so a field added to the contract fails to compile here
        // rather than being dropped on the relay without a word.
        let pb::ProjectServiceRegisterPrivateProjectRequest {
            idempotency,
            scope,
            repo,
            display_name,
        } = req;
        if !is_canonical_repo(&repo) {
            return Err(Status::invalid_argument(
                "repo must be exactly <owner>/<repo> in canonical form: two non-empty \
                 lowercase segments of [a-z0-9._-], neither `.` nor `..`, with no scheme, \
                 host, or leading or trailing slash",
            ));
        }
        // EMPTY MEANS THE LAST SEGMENT (the contract). Defaulted here, so the
        // store's idempotency comparison sees one value for both spellings.
        let display_name = if display_name.is_empty() {
            repo.rsplit('/').next().unwrap_or_default().to_owned()
        } else {
            display_name
        };
        let path = format!("{PRIVATE_ROOT}/{seg}/{repo}");

        let store = tonic::Request::new(pb::RegisterProjectRequest {
            // THE KEY AND THE SCOPE AS RECEIVED: the store keys its claim by
            // `(scope.project_id, scope.user_id, key)` and takes the owner from
            // `scope.user_id`. The Scope's `request_id` joins D67's records.
            idempotency,
            scope,
            path: path.clone(),
            display_name,
            // A PRIVATE row governs no repository namespace (the contract).
            source_repo: String::new(),
        });
        // BOUNDED BY THE GATEWAY'S DEADLINE (ADR-1019), as the other verbs are.
        let mut db = self.db.clone();
        let registered = deadline
            .call(self.ceiling, store, |r| db.register_project(r))
            .await
            .map_err(|e| relay_refusal(e, "register"))?
            .into_inner();

        // EXHAUSTIVE for the same reason as the request.
        let pb::RegisterProjectResponse { meta } = registered;
        Ok(pb::ProjectServiceRegisterPrivateProjectResponse { meta, path })
    }
}

/// The two identity checks, in the contract's order, and the caller's own
/// account segment when both pass.
///
/// 1. **The caller** is [`REGISTER_CALLER`], else `PERMISSION_DENIED`. That
///    refusal is a WIRING fault, not a membership fact, and its message says
///    so: the gateway never renders it as `PROJECT_NOT_MEMBER`.
/// 2. **The principal** is a canonical `yadgar:user:<uuidv7>`, else
///    `INVALID_ARGUMENT`. An absent Scope and a system principal (the
///    seeder's included) are refused the same way.
///
/// [`recorded_scope`] calls this too, so what D67 records cannot drift from
/// who is admitted.
fn admit<'s>(caller: Option<&str>, scope: Option<&'s Scope>) -> Result<&'s str, Status> {
    if caller != Some(REGISTER_CALLER) {
        return Err(Status::permission_denied(format!(
            "RegisterPrivateProject is callable by the gateway only (ADR-1767): the client \
             certificate must name {REGISTER_CALLER:?}, and this one names {}. This is a \
             caller wiring refusal, and it says nothing about the user's projects",
            caller.map_or_else(|| "no caller".to_string(), |c| format!("{c:?}"))
        )));
    }
    scope
        .and_then(|s| account_segment(&s.user_id))
        .ok_or_else(|| {
            Status::invalid_argument(
                "scope.user_id must be a canonical yadgar:user:<lowercase uuidv7> \
                 (ADR-0954); a system principal or an absent scope names no account",
            )
        })
}

/// The Scope D67 records for a `RegisterPrivateProject` call.
///
/// **ONLY AN ADMITTED CALL'S IDENTITY IS RECORDED**, as on `SyncProjects`
/// (yaadgaar 204): the gateway's caller AND a canonical user. Anything else
/// keeps only `request_id`, D67's join key, so the gateway's leaf carrying the
/// seeder's principal is not attributed to the seeder.
pub(super) fn recorded_scope(
    caller: Option<&str>,
    scope: Option<&Scope>,
) -> yadgar_telemetry::observe::Scope {
    let claimed = super::tel_scope(scope);
    if admit(caller, scope).is_ok() {
        return claimed;
    }
    yadgar_telemetry::observe::Scope {
        request_id: claimed.request_id,
        ..Default::default()
    }
}

/// The text the telemetry crate measures: the registered path, and nothing
/// else. **NOT `{r:?}`:** `meta` carries `owner_user_id`, as the list's rows
/// do (see `list::list_payload`).
pub(super) fn register_payload(r: &pb::ProjectServiceRegisterPrivateProjectResponse) -> String {
    r.path.clone()
}

/// Whether `id` is spelt EXACTLY as `iam-db` mints it: `yadgar:user:`, then a
/// lowercase, hyphenated 8-4-4-4-12 uuid of version 7 and RFC 4122 variant.
///
/// **DUPLICATED, NOT IMPORTED,** from `yadgarhq/gateway`
/// `src/project/account.rs` (`is_canonical_user_id`): the two repositories
/// share no crate (D4). Keep the two in step; the literal tests in
/// `service/tests.rs` pin this copy.
pub(super) fn is_canonical_user_id(id: &str) -> bool {
    let Some(uuid) = id.strip_prefix(USER_ID_PREFIX) else {
        return false;
    };
    let bytes = uuid.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let shape_ok = bytes.iter().enumerate().all(|(i, &b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
    });
    shape_ok && bytes[14] == b'7' && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
}

/// The caller's own `local/` segment, or `None` when `user_id` is not
/// canonical. Duplicated from the gateway's `account_segment`, as above.
fn account_segment(user_id: &str) -> Option<&str> {
    if !is_canonical_user_id(user_id) {
        return None;
    }
    user_id.strip_prefix(USER_ID_PREFIX)
}

/// Whether `repo` is exactly `<owner>/<repo>` in the canonical form
/// `plans/project-validation.md` specifies for a git address.
///
/// Two segments, each non-empty, neither `.` nor `..`, each drawn from
/// `project-db`'s segment alphabet (`src/path.rs`, `segment_is_legal`) less
/// its upper case — canonical is lowercased. A `.git` suffix is allowed:
/// canonical strips exactly one, so `owner/docs.git` is canonical output. A
/// scheme, a host, or a leading or trailing slash fails the segment count or
/// the alphabet. REFUSED, never repaired: a caller sending a
/// non-canonical value has a canonicalisation bug, and fixing it here would
/// hide it. The store's own checks (length among them) still run on the path.
pub(super) fn is_canonical_repo(repo: &str) -> bool {
    let mut segments = repo.split('/');
    let (Some(owner), Some(name), None) = (segments.next(), segments.next(), segments.next())
    else {
        return false;
    };
    is_canonical_segment(owner) && is_canonical_segment(name)
}

fn is_canonical_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}
