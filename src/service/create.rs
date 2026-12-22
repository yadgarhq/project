//! The owned-row verbs: `CreateProject`, `RenameProject`, `ArchiveProject` and
//! `UnarchiveProject` (ADR-1784, ADR-1785, yaadgaar 1076).
//!
//! Its own file for the same reason as `sync.rs` and `list.rs`: these verbs
//! decide who may call them. All four admit the gateway's leaf only, relay the
//! attested `Scope` and the idempotency key unchanged, and relay the store's
//! refusals with their code AND message, so a reason token such as
//! `PROJECT_NAMESPACE_RESERVED` reaches the gateway. The gRPC handlers stay
//! with the others in `ProjectService`'s impl and call the `*_as` functions
//! here.
//!
//! **THIS TIER CHECKS ONLY WHAT THE CONTRACT SAYS IT CHECKS.** The caller on
//! all four, and the name grammar for the kind on `CreateProject`. The owner,
//! the version, the class a rename keeps, the reserved namespaces and every
//! other rule belong to `project-db`, which validates what it is sent.
//!
//! This file replaces `register.rs`: `RegisterPrivateProject` (ADR-1767) built
//! a `local/<seg>/<owner>/<repo>` path, and ADR-1784 retired it.

use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use super::sync::relay_refusal;
use super::Project;
use crate::pb::yadgar::common::v1::Scope;
use crate::pb::yadgar::project::v1 as pb;

/// The ONE caller the owned-row verbs admit, and the one caller that may ask
/// `ResolveProject` about a user's own rows: the common name on the gateway's
/// client leaf, as `platform` issues it (`gateway-client-tls`). Compared
/// EXACTLY, as [`super::SYNC_CALLER`] and [`super::LIST_CALLER`] are. A
/// constant and not a knob, for the reason `LIST_CALLER` gives.
pub const GATEWAY_CALLER: &str = "gateway-caller";

/// The reserved first segment of every LOCAL name (ADR-1784).
const LOCAL_ROOT: &str = "local";

/// The caller check. `None` (no TLS, no client certificate, an ambiguous
/// subject) is a refusal. The refusal is a WIRING fault, not a membership fact,
/// and its message says so.
fn admit_caller(rpc: &str, caller: Option<&str>) -> Result<(), Status> {
    if caller == Some(GATEWAY_CALLER) {
        return Ok(());
    }
    Err(Status::permission_denied(format!(
        "{rpc} is callable by the gateway only (ADR-1784): the client certificate must name \
         {GATEWAY_CALLER:?}, and this one names {}. This is a caller wiring refusal, and it \
         says nothing about the user's projects",
        caller.map_or_else(|| "no caller".to_string(), |c| format!("{c:?}"))
    )))
}

/// The two identity checks for a call that names a user, in order:
///
/// 1. **The caller** is [`GATEWAY_CALLER`], else `PERMISSION_DENIED`.
/// 2. **The principal** is a canonical `yadgar:user:<uuidv7>`, else
///    `INVALID_ARGUMENT`. A system principal (the seeder's included) names no
///    owner.
///
/// Both run before the relay, so a refused call never reaches the store.
/// [`recorded_scope`] calls this too, so what D67 records cannot drift from
/// who is admitted.
pub(super) fn admit_user(rpc: &str, caller: Option<&str>, user_id: &str) -> Result<(), Status> {
    admit_caller(rpc, caller)?;
    if is_canonical_user_id(user_id) {
        return Ok(());
    }
    Err(Status::invalid_argument(format!(
        "{rpc}: the user id must be a canonical yadgar:user:<lowercase uuidv7> (ADR-0954); \
         a system principal or an absent scope names no owner"
    )))
}

/// [`admit_user`] for a request that carries a `Scope`. An absent Scope is
/// `INVALID_ARGUMENT`, as a non-canonical user id is.
fn admit(rpc: &str, caller: Option<&str>, scope: Option<&Scope>) -> Result<(), Status> {
    admit_user(rpc, caller, scope.map_or("", |s| s.user_id.as_str()))
}

/// The prefix `iam-db` mints every user id with: `yadgar:user:<uuidv7>`.
const USER_ID_PREFIX: &str = "yadgar:user:";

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

/// The Scope D67 records for an owned-row call.
///
/// **ONLY AN ADMITTED CALL'S IDENTITY IS RECORDED** (yaadgaar 204): the
/// gateway's caller AND a canonical user. Anything else keeps only
/// `request_id`, D67's join key, so the gateway's leaf carrying the seeder's
/// principal is not attributed to the seeder.
pub(super) fn recorded_scope(
    caller: Option<&str>,
    scope: Option<&Scope>,
) -> yadgar_telemetry::observe::Scope {
    let claimed = super::tel_scope(scope);
    if admit("recorded", caller, scope).is_ok() {
        return claimed;
    }
    yadgar_telemetry::observe::Scope {
        request_id: claimed.request_id,
        ..Default::default()
    }
}

/// The text the telemetry crate measures: the name only. **NOT `{r:?}`:**
/// `meta` carries `owner_user_id`.
pub(super) fn name_payload(name: &str) -> String {
    name.to_owned()
}

/// One segment of a name: `[a-z0-9._-]`, non-empty, neither `.` nor `..`.
/// `project-db`'s alphabet less its upper case.
fn is_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

/// A PRIVATE name: two or more segments, first segment not `local`. So
/// `group/sub/repo` passes (R6 (3)). Refused, never repaired.
pub(super) fn is_private_name(name: &str) -> bool {
    let segments: Vec<&str> = name.split('/').collect();
    segments.len() >= 2
        && segments.iter().all(|s| is_segment(s))
        && !segments[0].eq_ignore_ascii_case(LOCAL_ROOT)
}

/// A LOCAL name: exactly `local/<segment>`.
pub(super) fn is_local_name(name: &str) -> bool {
    match name.split_once('/') {
        Some((LOCAL_ROOT, rest)) => !rest.contains('/') && is_segment(rest),
        _ => false,
    }
}

/// The kind of an OWNED row, from its name. The store answers rename, archive
/// and unarchive with `meta` only, and serves owned rows only; its
/// `owned_kind` makes a `local/` name LOCAL and any other owned name PRIVATE,
/// and a rename keeps the class. So the name decides, as the contract's
/// `ProjectKind` says the owner and the name do.
pub(super) fn kind_of_owned(name: &str) -> pb::ProjectKind {
    match name.split_once('/') {
        Some((root, _)) if root.eq_ignore_ascii_case(LOCAL_ROOT) => pb::ProjectKind::Local,
        _ => pb::ProjectKind::Private,
    }
}

/// The grammar for the requested kind, else `INVALID_ARGUMENT`.
fn check_name(kind: i32, name: &str) -> Result<pb::ProjectKind, Status> {
    match pb::ProjectKind::try_from(kind) {
        Ok(pb::ProjectKind::Private) if is_private_name(name) => Ok(pb::ProjectKind::Private),
        Ok(pb::ProjectKind::Local) if is_local_name(name) => Ok(pb::ProjectKind::Local),
        Ok(pb::ProjectKind::Private) => Err(Status::invalid_argument(
            "a PRIVATE name is two or more segments of [a-z0-9._-], neither `.` nor `..`, \
             and its first segment is not `local`",
        )),
        Ok(pb::ProjectKind::Local) => Err(Status::invalid_argument(
            "a LOCAL name is exactly `local/<segment>`, the segment of [a-z0-9._-] and \
             neither `.` nor `..`",
        )),
        _ => Err(Status::invalid_argument(
            "kind must be PROJECT_KIND_PRIVATE or PROJECT_KIND_LOCAL (ADR-1784)",
        )),
    }
}

/// The outcome every owned-row verb records: one row, its name as the payload.
fn outcome(r: &impl prost::Message, name: &str) -> Outcome {
    Outcome {
        status: "OK",
        payload: name_payload(name),
        encoded_bytes: Some(r.encoded_len() as u64),
        class: Class::Envelope,
        rows: 1,
        ..Default::default()
    }
}

impl Project {
    /// THE CREATE. Admit the gateway, check the name for its kind, relay to
    /// `ProjectDbService.RegisterProject` with `path` = `name`.
    pub async fn create_as(
        &self,
        caller: Option<&str>,
        request: Request<pb::ProjectServiceCreateProjectRequest>,
    ) -> Result<Response<pb::ProjectServiceCreateProjectResponse>, Status> {
        // Started FIRST, so `observe-coverage` credits the delegating handler.
        let call = Call::start(
            "project",
            "CreateProject",
            Kind::Write,
            recorded_scope(caller, request.get_ref().scope.as_ref()),
        );
        let deadline = Deadline::of(&request);
        // EXHAUSTIVE, so a field added to the contract fails to compile here.
        let pb::ProjectServiceCreateProjectRequest {
            idempotency,
            scope,
            kind,
            name,
            display_name,
        } = request.into_inner();

        call.run(
            async move {
                admit("CreateProject", caller, scope.as_ref())?;
                let kind = check_name(kind, &name)?;
                // EMPTY MEANS THE LAST SEGMENT (the contract).
                let display_name = if display_name.is_empty() {
                    name.rsplit('/').next().unwrap_or_default().to_owned()
                } else {
                    display_name
                };
                let store = Request::new(pb::RegisterProjectRequest {
                    idempotency,
                    scope,
                    path: name.clone(),
                    display_name,
                    // An owned row governs no repository namespace.
                    source_repo: String::new(),
                    kind: kind as i32,
                });
                let mut db = self.db.clone();
                let pb::RegisterProjectResponse {
                    meta,
                    existed,
                    status,
                } = deadline
                    .call(self.ceiling, store, |r| db.register_project(r))
                    .await
                    .map_err(|e| relay_refusal(e, "create"))?
                    .into_inner();
                Ok(pb::ProjectServiceCreateProjectResponse {
                    meta,
                    name,
                    kind: kind as i32,
                    status,
                    existed,
                })
            },
            |r| outcome(r, &r.name),
            status_name,
        )
        .await
        .map(Response::new)
    }

    /// THE RENAME. Relay to `ProjectDbService.RenameProject`. The store refuses
    /// an archived row, so an answer is an ACTIVE row.
    pub async fn rename_as(
        &self,
        caller: Option<&str>,
        request: Request<pb::ProjectServiceRenameProjectRequest>,
    ) -> Result<Response<pb::ProjectServiceRenameProjectResponse>, Status> {
        let call = Call::start(
            "project",
            "RenameProject",
            Kind::Write,
            recorded_scope(caller, request.get_ref().scope.as_ref()),
        );
        let deadline = Deadline::of(&request);
        let pb::ProjectServiceRenameProjectRequest {
            idempotency,
            scope,
            from_name,
            to_name,
            expect_version,
        } = request.into_inner();

        call.run(
            async move {
                admit("RenameProject", caller, scope.as_ref())?;
                let store = Request::new(pb::RenameProjectRequest {
                    idempotency,
                    scope,
                    from_path: from_name,
                    to_path: to_name.clone(),
                    expect_version,
                });
                let mut db = self.db.clone();
                let pb::RenameProjectResponse { meta } = deadline
                    .call(self.ceiling, store, |r| db.rename_project(r))
                    .await
                    .map_err(|e| relay_refusal(e, "rename"))?
                    .into_inner();
                Ok(pb::ProjectServiceRenameProjectResponse {
                    meta,
                    kind: kind_of_owned(&to_name) as i32,
                    name: to_name,
                    status: pb::ProjectStatus::Active as i32,
                })
            },
            |r| outcome(r, &r.name),
            status_name,
        )
        .await
        .map(Response::new)
    }

    /// THE ARCHIVE. Relay to `ProjectDbService.ArchiveProject`; an answer is
    /// an ARCHIVED row (the store's archive is idempotent, D9).
    pub async fn archive_as(
        &self,
        caller: Option<&str>,
        request: Request<pb::ProjectServiceArchiveProjectRequest>,
    ) -> Result<Response<pb::ProjectServiceArchiveProjectResponse>, Status> {
        let call = Call::start(
            "project",
            "ArchiveProject",
            Kind::Write,
            recorded_scope(caller, request.get_ref().scope.as_ref()),
        );
        let deadline = Deadline::of(&request);
        let pb::ProjectServiceArchiveProjectRequest {
            idempotency,
            scope,
            name,
            expect_version,
        } = request.into_inner();

        call.run(
            async move {
                admit("ArchiveProject", caller, scope.as_ref())?;
                let store = Request::new(pb::ArchiveProjectRequest {
                    idempotency,
                    scope,
                    path: name.clone(),
                    expect_version,
                });
                let mut db = self.db.clone();
                let pb::ArchiveProjectResponse { meta } = deadline
                    .call(self.ceiling, store, |r| db.archive_project(r))
                    .await
                    .map_err(|e| relay_refusal(e, "archive"))?
                    .into_inner();
                Ok(pb::ProjectServiceArchiveProjectResponse {
                    meta,
                    kind: kind_of_owned(&name) as i32,
                    name,
                    status: pb::ProjectStatus::Archived as i32,
                })
            },
            |r| outcome(r, &r.name),
            status_name,
        )
        .await
        .map(Response::new)
    }

    /// THE UNARCHIVE. Relay to `ProjectDbService.UnarchiveProject`; an answer
    /// is an ACTIVE row.
    pub async fn unarchive_as(
        &self,
        caller: Option<&str>,
        request: Request<pb::ProjectServiceUnarchiveProjectRequest>,
    ) -> Result<Response<pb::ProjectServiceUnarchiveProjectResponse>, Status> {
        let call = Call::start(
            "project",
            "UnarchiveProject",
            Kind::Write,
            recorded_scope(caller, request.get_ref().scope.as_ref()),
        );
        let deadline = Deadline::of(&request);
        let pb::ProjectServiceUnarchiveProjectRequest {
            idempotency,
            scope,
            name,
            expect_version,
        } = request.into_inner();

        call.run(
            async move {
                admit("UnarchiveProject", caller, scope.as_ref())?;
                let store = Request::new(pb::UnarchiveProjectRequest {
                    idempotency,
                    scope,
                    path: name.clone(),
                    expect_version,
                });
                let mut db = self.db.clone();
                let pb::UnarchiveProjectResponse { meta } = deadline
                    .call(self.ceiling, store, |r| db.unarchive_project(r))
                    .await
                    .map_err(|e| relay_refusal(e, "unarchive"))?
                    .into_inner();
                Ok(pb::ProjectServiceUnarchiveProjectResponse {
                    meta,
                    kind: kind_of_owned(&name) as i32,
                    name,
                    status: pb::ProjectStatus::Active as i32,
                })
            },
            |r| outcome(r, &r.name),
            status_name,
        )
        .await
        .map(Response::new)
    }
}
