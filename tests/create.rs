//! The owned-row verbs: `CreateProject`, `RenameProject`, `ArchiveProject` and
//! `UnarchiveProject` (ADR-1784, ADR-1785, yaadgaar 1076), and the retired
//! `RegisterPrivateProject`.
//!
//! A REAL SERVER, as in `tests/service.rs`: the mock is a `ProjectDbService`
//! on loopback, because a relayed refusal's code and message are wire
//! properties. The mTLS half (a real leaf through the real listener) is in
//! `tests/sync.rs`.
//!
//! What these pin is mostly the REQUEST the tier sends: the attested scope,
//! the idempotency key and the version reach the store unchanged, and a
//! refused call reaches it not at all.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tonic::{Code, Request, Response, Status};
use yadgar_project::pb::yadgar::common::v1 as common;
use yadgar_project::pb::yadgar::project::v1 as pb;
use yadgar_project::pb::yadgar::project::v1::project_db_service_server::{
    ProjectDbService, ProjectDbServiceServer,
};
use yadgar_project::pb::yadgar::project::v1::project_service_server::ProjectService;
use yadgar_project::service::{Project, GATEWAY_CALLER};

/// The attested caller, a real uuidv7 user id.
const USER: &str = "yadgar:user:0192f3c1-0000-7abc-8def-0123456789ab";

/// The key the gateway relays; the tier must carry it unchanged.
const KEY: &str = "idem-the-gateway-minted-4711";

/// The project URN the store assigned: nothing the tier could derive.
const STORE_ID: &str = "yadgar:project:0192f3c1-assigned-by-the-store";

const CEILING: Duration = Duration::from_secs(20);

/// Callers that are not the gateway's leaf, near misses included.
const NOT_THE_GATEWAY: [Option<&str>; 6] = [
    None,
    Some("seeder-caller"),
    Some("task-caller"),
    Some("project-caller"),
    Some("Gateway-Caller"),
    Some("gateway-caller "),
];

fn scope() -> common::Scope {
    common::Scope {
        user_id: USER.into(),
        request_id: "gw-request-0192f3c1-owned".into(),
        instance_id: "an-instance".into(),
        ..Default::default()
    }
}

fn idempotency() -> Option<common::Idempotency> {
    Some(common::Idempotency { key: KEY.into() })
}

/// What the store's answer carries: values the tier could not have chosen.
fn store_meta() -> common::Meta {
    common::Meta {
        id: STORE_ID.into(),
        version: 7,
        owner_user_id: USER.into(),
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------
// The mock store.
// ---------------------------------------------------------------------------

type Canned<T> = Result<T, (Code, &'static str)>;

#[derive(Default)]
struct Recorded {
    register: Vec<pb::RegisterProjectRequest>,
    rename: Vec<pb::RenameProjectRequest>,
    archive: Vec<pb::ArchiveProjectRequest>,
    unarchive: Vec<pb::UnarchiveProjectRequest>,
    /// The `grpc-timeout` each `RegisterProject` arrived with (ADR-1019).
    register_timeouts: Vec<Option<String>>,
    /// The same, for each `ArchiveProject`.
    archive_timeouts: Vec<Option<String>>,
}

impl Recorded {
    fn calls(&self) -> usize {
        self.register.len() + self.rename.len() + self.archive.len() + self.unarchive.len()
    }
}

#[derive(Default)]
struct MockDb {
    register: Option<Canned<pb::RegisterProjectResponse>>,
    rename: Option<Canned<pb::RenameProjectResponse>>,
    archive: Option<Canned<pb::ArchiveProjectResponse>>,
    unarchive: Option<Canned<pb::UnarchiveProjectResponse>>,
    seen: Arc<Mutex<Recorded>>,
}

fn answer<T: Clone>(canned: &Option<Canned<T>>, rpc: &str) -> Result<Response<T>, Status> {
    match canned {
        Some(Ok(value)) => Ok(Response::new(value.clone())),
        Some(Err((code, message))) => Err(Status::new(*code, *message)),
        None => Err(Status::unimplemented(format!(
            "the mock store has no scripted outcome for {rpc}"
        ))),
    }
}

/// The raw `grpc-timeout` a store call arrived with; `None` is no header.
fn grpc_timeout<T>(request: &Request<T>) -> Option<String> {
    request
        .metadata()
        .get("grpc-timeout")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// The wire form (digits and one unit letter) as a `Duration`. Parsed here
/// rather than through `yadgar-dial`, so the test does not trust the code it
/// checks.
fn parse_timeout(raw: &str) -> Duration {
    let (digits, unit) = raw.split_at(raw.len() - 1);
    let n: u64 = digits.parse().expect("digits");
    match unit {
        "H" => Duration::from_secs(n * 3600),
        "M" => Duration::from_secs(n * 60),
        "S" => Duration::from_secs(n),
        "m" => Duration::from_millis(n),
        "u" => Duration::from_micros(n),
        "n" => Duration::from_nanos(n),
        other => panic!("grpc-timeout unit {other:?} in {raw:?}"),
    }
}

#[tonic::async_trait]
impl ProjectDbService for MockDb {
    async fn register_project(
        &self,
        request: Request<pb::RegisterProjectRequest>,
    ) -> Result<Response<pb::RegisterProjectResponse>, Status> {
        let timeout = grpc_timeout(&request);
        let mut seen = self.seen.lock().unwrap();
        seen.register_timeouts.push(timeout);
        seen.register.push(request.into_inner());
        answer(&self.register, "RegisterProject")
    }

    async fn rename_project(
        &self,
        request: Request<pb::RenameProjectRequest>,
    ) -> Result<Response<pb::RenameProjectResponse>, Status> {
        self.seen.lock().unwrap().rename.push(request.into_inner());
        answer(&self.rename, "RenameProject")
    }

    async fn archive_project(
        &self,
        request: Request<pb::ArchiveProjectRequest>,
    ) -> Result<Response<pb::ArchiveProjectResponse>, Status> {
        let timeout = grpc_timeout(&request);
        let mut seen = self.seen.lock().unwrap();
        seen.archive_timeouts.push(timeout);
        seen.archive.push(request.into_inner());
        answer(&self.archive, "ArchiveProject")
    }

    async fn unarchive_project(
        &self,
        request: Request<pb::UnarchiveProjectRequest>,
    ) -> Result<Response<pb::UnarchiveProjectResponse>, Status> {
        self.seen
            .lock()
            .unwrap()
            .unarchive
            .push(request.into_inner());
        answer(&self.unarchive, "UnarchiveProject")
    }

    async fn resolve_project(
        &self,
        _: Request<pb::ResolveProjectRequest>,
    ) -> Result<Response<pb::ResolveProjectResponse>, Status> {
        Err(Status::unimplemented(
            "no owned-row verb may call ResolveProject",
        ))
    }

    async fn get_project(
        &self,
        _: Request<pb::GetProjectRequest>,
    ) -> Result<Response<pb::GetProjectResponse>, Status> {
        Err(Status::unimplemented("the tier must never call GetProject"))
    }

    async fn list_projects(
        &self,
        _: Request<pb::ListProjectsRequest>,
    ) -> Result<Response<pb::ListProjectsResponse>, Status> {
        Err(Status::unimplemented(
            "no owned-row verb may call ListProjects",
        ))
    }

    async fn touch_projects(
        &self,
        _: Request<pb::TouchProjectsRequest>,
    ) -> Result<Response<pb::TouchProjectsResponse>, Status> {
        Err(Status::unimplemented(
            "the tier must never call TouchProjects",
        ))
    }

    async fn sync_projects(
        &self,
        _: Request<pb::SyncProjectsRequest>,
    ) -> Result<Response<pb::SyncProjectsResponse>, Status> {
        Err(Status::unimplemented(
            "no owned-row verb may call SyncProjects",
        ))
    }
}

async fn wire(mock: MockDb) -> (Project, Arc<Mutex<Recorded>>) {
    let seen = mock.seen.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let addr = listener.local_addr().expect("the bound address");
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(ProjectDbServiceServer::new(mock))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
    let channel = tonic::transport::Endpoint::from_shared(format!("http://{addr}"))
        .expect("a valid endpoint")
        .connect()
        .await
        .expect("the mock store accepted the connection");
    (Project::new(channel, CEILING), seen)
}

/// A store that answers every owned-row verb.
fn a_store_answering_all() -> MockDb {
    MockDb {
        register: Some(Ok(pb::RegisterProjectResponse {
            meta: Some(store_meta()),
            existed: false,
            status: pb::ProjectStatus::Active as i32,
        })),
        rename: Some(Ok(pb::RenameProjectResponse {
            meta: Some(store_meta()),
        })),
        archive: Some(Ok(pb::ArchiveProjectResponse {
            meta: Some(store_meta()),
        })),
        unarchive: Some(Ok(pb::UnarchiveProjectResponse {
            meta: Some(store_meta()),
        })),
        ..Default::default()
    }
}

fn a_create(kind: pb::ProjectKind, name: &str) -> pb::ProjectServiceCreateProjectRequest {
    pb::ProjectServiceCreateProjectRequest {
        idempotency: idempotency(),
        scope: Some(scope()),
        kind: kind as i32,
        name: name.into(),
        display_name: String::new(),
    }
}

// ---------------------------------------------------------------------------
// CreateProject.
// ---------------------------------------------------------------------------

/// The store receives `RegisterProject{path: name, kind}` with the attested
/// scope, the key, an empty `source_repo` and the last segment as the display
/// name; the response carries the store's `meta`, `existed` and `status`.
#[tokio::test]
async fn the_gateway_creates_a_private_project_with_the_attested_scope() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let got = svc
        .create_as(
            Some(GATEWAY_CALLER),
            Request::new(a_create(pb::ProjectKind::Private, "group/sub/repo")),
        )
        .await
        .expect("the gateway may create")
        .into_inner();

    assert_eq!(
        seen.lock().unwrap().register,
        vec![pb::RegisterProjectRequest {
            idempotency: idempotency(),
            scope: Some(scope()),
            path: "group/sub/repo".into(),
            display_name: "repo".into(),
            source_repo: String::new(),
            kind: pb::ProjectKind::Private as i32,
        }]
    );
    assert_eq!(
        got,
        pb::ProjectServiceCreateProjectResponse {
            meta: Some(store_meta()),
            name: "group/sub/repo".into(),
            kind: pb::ProjectKind::Private as i32,
            status: pb::ProjectStatus::Active as i32,
            existed: false,
        }
    );
}

#[tokio::test]
async fn the_gateway_creates_a_local_project() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let got = svc
        .create_as(
            Some(GATEWAY_CALLER),
            Request::new(a_create(pb::ProjectKind::Local, "local/notes")),
        )
        .await
        .expect("the gateway may create")
        .into_inner();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.register.len(), 1);
    assert_eq!(seen.register[0].path, "local/notes");
    assert_eq!(seen.register[0].kind, pb::ProjectKind::Local as i32);
    assert_eq!(seen.register[0].display_name, "notes");
    assert_eq!(got.kind, pb::ProjectKind::Local as i32);
    assert_eq!(got.name, "local/notes");
}

#[tokio::test]
async fn an_explicit_display_name_passes_through() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let mut req = a_create(pb::ProjectKind::Private, "acme/widgets");
    req.display_name = "The Widgets, Named".into();
    svc.create_as(Some(GATEWAY_CALLER), Request::new(req))
        .await
        .expect("the gateway may create");
    assert_eq!(
        seen.lock().unwrap().register[0].display_name,
        "The Widgets, Named"
    );
}

/// A repeat create answers the existing row (ADR-1769's repeat rule): the
/// store's `existed` and `status` reach the gateway unchanged.
#[tokio::test]
async fn a_repeat_of_an_archived_row_says_so() {
    let (svc, _) = wire(MockDb {
        register: Some(Ok(pb::RegisterProjectResponse {
            meta: Some(store_meta()),
            existed: true,
            status: pb::ProjectStatus::Archived as i32,
        })),
        ..Default::default()
    })
    .await;
    let got = svc
        .create_as(
            Some(GATEWAY_CALLER),
            Request::new(a_create(pb::ProjectKind::Local, "local/notes")),
        )
        .await
        .expect("answered")
        .into_inner();
    assert!(got.existed);
    assert_eq!(got.status, pb::ProjectStatus::Archived as i32);
}

/// The grammar for the kind (proto v2.0.0, plan "project (logic tier)"):
/// refused `INVALID_ARGUMENT`, and nothing is sent.
#[tokio::test]
async fn a_name_that_does_not_fit_its_kind_is_refused_before_the_store() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    for (kind, name) in [
        (pb::ProjectKind::Private, "local/x"),
        (pb::ProjectKind::Local, "local/a/b"),
        (pb::ProjectKind::Private, "LOCAL/x"),
        (pb::ProjectKind::Private, "repo"),
        (pb::ProjectKind::Private, "Acme/widgets"),
        (pb::ProjectKind::Private, "acme/../x"),
        (pb::ProjectKind::Local, "notes"),
        (pb::ProjectKind::Local, "acme/notes"),
        (pb::ProjectKind::Local, "local/"),
        (pb::ProjectKind::Org, "acme/widgets"),
        (pb::ProjectKind::Unspecified, "acme/widgets"),
    ] {
        let err = svc
            .create_as(Some(GATEWAY_CALLER), Request::new(a_create(kind, name)))
            .await
            .expect_err(name);
        assert_eq!(err.code(), Code::InvalidArgument, "{kind:?} {name:?}");
    }
    // An out-of-range kind number names no kind either.
    let mut req = a_create(pb::ProjectKind::Private, "acme/widgets");
    req.kind = 99;
    let err = svc
        .create_as(Some(GATEWAY_CALLER), Request::new(req))
        .await
        .expect_err("kind 99");
    assert_eq!(err.code(), Code::InvalidArgument);
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// The store's refusal is relayed with its code AND its words: the reason
/// token is what the gateway passes through (proto, `CreateProject`).
#[tokio::test]
async fn a_reserved_namespace_refusal_is_relayed_verbatim() {
    const RESERVED: &str = "PROJECT_NAMESPACE_RESERVED: \"acme\" is an organisation namespace \
         declared in acme/estate. Add the project to that repository's seeder.registry.";
    let (svc, _) = wire(MockDb {
        register: Some(Err((Code::FailedPrecondition, RESERVED))),
        ..Default::default()
    })
    .await;
    let err = svc
        .create_as(
            Some(GATEWAY_CALLER),
            Request::new(a_create(pb::ProjectKind::Private, "acme/widgets")),
        )
        .await
        .expect_err("the store refused");
    assert_eq!(err.code(), Code::FailedPrecondition);
    assert_eq!(err.message(), RESERVED);
}

/// Bounded by the caller's deadline, capped at the ceiling (ADR-1019).
#[tokio::test]
async fn create_without_a_deadline_tells_the_store_the_ceiling() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    svc.create_as(
        Some(GATEWAY_CALLER),
        Request::new(a_create(pb::ProjectKind::Private, "acme/widgets")),
    )
    .await
    .expect("answered");
    let timeouts = seen.lock().unwrap().register_timeouts.clone();
    assert_eq!(timeouts.len(), 1);
    let raw = timeouts[0]
        .clone()
        .expect("no grpc-timeout reached the store");
    let got = parse_timeout(&raw);
    assert_eq!(got, CEILING);
}

// ---------------------------------------------------------------------------
// The caller check, on every owned-row verb.
// ---------------------------------------------------------------------------

/// Any caller other than `gateway-caller` is PERMISSION_DENIED before the
/// store, and before the grammar: the name below would also be refused.
#[tokio::test]
async fn only_the_gateway_may_call_an_owned_row_verb() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    for caller in NOT_THE_GATEWAY {
        let errs = [
            svc.create_as(
                caller,
                Request::new(a_create(pb::ProjectKind::Private, "local/x")),
            )
            .await
            .expect_err("create"),
            svc.rename_as(caller, Request::new(a_rename()))
                .await
                .expect_err("rename"),
            svc.archive_as(caller, Request::new(an_archive()))
                .await
                .expect_err("archive"),
            svc.unarchive_as(caller, Request::new(an_unarchive()))
                .await
                .expect_err("unarchive"),
        ];
        for err in errs {
            assert_eq!(err.code(), Code::PermissionDenied, "{caller:?}: {err:?}");
            // A WIRING refusal, never a membership fact: the gateway must not
            // render it as `PROJECT_NOT_MEMBER`.
            assert!(err.message().contains("wiring"), "{}", err.message());
            assert!(!err.message().contains("member"), "{}", err.message());
        }
    }
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// THE PRINCIPAL (ADR-0954): after the caller, every owned-row verb needs a
/// present Scope whose `user_id` is a canonical `yadgar:user:<uuidv7>`.
/// Otherwise `INVALID_ARGUMENT`, and the store receives nothing.
#[tokio::test]
async fn an_absent_or_non_canonical_principal_is_refused_before_the_store() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let bad: [Option<common::Scope>; 5] = [
        None,
        Some(common::Scope::default()),
        Some(common::Scope {
            user_id: "yadgar:system:seeder".into(),
            ..Default::default()
        }),
        Some(common::Scope {
            user_id: USER.to_uppercase(),
            ..Default::default()
        }),
        Some(common::Scope {
            // Version 4.
            user_id: "yadgar:user:0192f3c1-0000-4abc-8def-0123456789ab".into(),
            ..Default::default()
        }),
    ];
    for (case, scope) in bad.into_iter().enumerate() {
        let mut create = a_create(pb::ProjectKind::Private, "acme/widgets");
        create.scope = scope.clone();
        let mut rename = a_rename();
        rename.scope = scope.clone();
        let mut archive = an_archive();
        archive.scope = scope.clone();
        let mut unarchive = an_unarchive();
        unarchive.scope = scope.clone();
        let errs = [
            svc.create_as(Some(GATEWAY_CALLER), Request::new(create))
                .await
                .expect_err("create"),
            svc.rename_as(Some(GATEWAY_CALLER), Request::new(rename))
                .await
                .expect_err("rename"),
            svc.archive_as(Some(GATEWAY_CALLER), Request::new(archive))
                .await
                .expect_err("archive"),
            svc.unarchive_as(Some(GATEWAY_CALLER), Request::new(unarchive))
                .await
                .expect_err("unarchive"),
        ];
        for err in errs {
            // The case number, not the Scope: a failure prints no user id.
            assert_eq!(err.code(), Code::InvalidArgument, "case {case}");
        }
    }
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// The caller is checked before the principal: a wrong caller with no Scope
/// is PERMISSION_DENIED, not INVALID_ARGUMENT.
#[tokio::test]
async fn the_caller_is_checked_before_the_principal() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let mut archive = an_archive();
    archive.scope = None;
    let err = svc
        .archive_as(Some("task-caller"), Request::new(archive))
        .await
        .expect_err("wrong caller");
    assert_eq!(err.code(), Code::PermissionDenied);
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// A direct trait call carries no peer chain, so it names no caller and is
/// refused: each HANDLER reads the caller from the verified leaf. A handler
/// that passed `Some(GATEWAY_CALLER)` instead of the leaf's name is caught.
#[tokio::test]
async fn a_direct_call_has_no_peer_chain_and_is_refused() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let errs = [
        svc.create_project(Request::new(a_create(
            pb::ProjectKind::Private,
            "acme/widgets",
        )))
        .await
        .expect_err("create"),
        svc.rename_project(Request::new(a_rename()))
            .await
            .expect_err("rename"),
        svc.archive_project(Request::new(an_archive()))
            .await
            .expect_err("archive"),
        svc.unarchive_project(Request::new(an_unarchive()))
            .await
            .expect_err("unarchive"),
    ];
    for err in errs {
        assert_eq!(err.code(), Code::PermissionDenied, "{err:?}");
    }
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// Captures every `CallRecord` line `yadgar_telemetry::record::emit` writes,
/// for as long as the guard `record::set_sink` hands back lives.
#[derive(Clone, Default)]
struct RecordCapture(Arc<Mutex<Vec<String>>>);

impl yadgar_telemetry::record::Sink for RecordCapture {
    fn write_record(&self, line: &str) -> std::io::Result<()> {
        self.0.lock().expect("the capture").push(line.to_string());
        Ok(())
    }
}

/// The one `CallRecord` line `run` emitted. The sink is THREAD-scoped, and
/// `#[tokio::test]` runs the handler on the test's own thread.
async fn the_call_record<F: std::future::Future>(run: F) -> String {
    let records = RecordCapture::default();
    {
        let _sink = yadgar_telemetry::record::set_sink(Arc::new(records.clone()));
        let _ = run.await;
    }
    let lines = records.0.lock().expect("the capture").clone();
    assert_eq!(lines.len(), 1, "exactly one CallRecord");
    lines[0].clone()
}

/// D67, YAADGAAR 204. A refused write from a caller that is not the gateway
/// is recorded as PERMISSION_DENIED, and the record carries no claimed
/// principal: the user's uuid does not appear in it.
#[tokio::test]
async fn a_refused_write_records_no_claimed_principal() {
    let uuid = USER.strip_prefix("yadgar:user:").expect("a user id");
    let (svc, seen) = wire(a_store_answering_all()).await;
    let caller = Some("task-caller");
    let records = [
        (
            "CreateProject",
            the_call_record(svc.create_as(
                caller,
                Request::new(a_create(pb::ProjectKind::Private, "acme/widgets")),
            ))
            .await,
        ),
        (
            "RenameProject",
            the_call_record(svc.rename_as(caller, Request::new(a_rename()))).await,
        ),
        (
            "ArchiveProject",
            the_call_record(svc.archive_as(caller, Request::new(an_archive()))).await,
        ),
        (
            "UnarchiveProject",
            the_call_record(svc.unarchive_as(caller, Request::new(an_unarchive()))).await,
        ),
    ];
    for (rpc, record) in records {
        assert!(record.contains("PERMISSION_DENIED"), "{rpc}");
        assert!(record.contains(rpc), "{rpc}");
        assert!(!record.contains(uuid), "{rpc} recorded the claimed user");
    }
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// ADR-1019: a caller's deadline SHORTER than the ceiling is what the store
/// is told, so a write the gateway has given up on does not run on.
#[tokio::test]
async fn archive_relays_a_short_caller_deadline_to_the_store() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let mut request = Request::new(an_archive());
    request.set_timeout(Duration::from_millis(300));
    svc.archive_as(Some(GATEWAY_CALLER), request)
        .await
        .expect("answered");
    let raw = seen.lock().unwrap().archive_timeouts[0]
        .clone()
        .expect("a grpc-timeout");
    let told = parse_timeout(&raw);
    assert!(told <= Duration::from_millis(300), "told {told:?}");
    assert!(told < CEILING, "told {told:?}");
}

// ---------------------------------------------------------------------------
// RenameProject, ArchiveProject, UnarchiveProject.
// ---------------------------------------------------------------------------

fn a_rename() -> pb::ProjectServiceRenameProjectRequest {
    pb::ProjectServiceRenameProjectRequest {
        idempotency: idempotency(),
        scope: Some(scope()),
        from_name: "acme/old-name".into(),
        to_name: "acme/new-name".into(),
        expect_version: 6,
    }
}

fn an_archive() -> pb::ProjectServiceArchiveProjectRequest {
    pb::ProjectServiceArchiveProjectRequest {
        idempotency: idempotency(),
        scope: Some(scope()),
        name: "local/notes".into(),
        expect_version: 2,
    }
}

fn an_unarchive() -> pb::ProjectServiceUnarchiveProjectRequest {
    pb::ProjectServiceUnarchiveProjectRequest {
        idempotency: idempotency(),
        scope: Some(scope()),
        name: "local/notes".into(),
        expect_version: 2,
    }
}

#[tokio::test]
async fn a_rename_reaches_the_store_with_the_scope_and_the_version() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let got = svc
        .rename_as(Some(GATEWAY_CALLER), Request::new(a_rename()))
        .await
        .expect("the gateway may rename")
        .into_inner();
    assert_eq!(
        seen.lock().unwrap().rename,
        vec![pb::RenameProjectRequest {
            idempotency: idempotency(),
            scope: Some(scope()),
            from_path: "acme/old-name".into(),
            to_path: "acme/new-name".into(),
            expect_version: 6,
        }]
    );
    assert_eq!(
        got,
        pb::ProjectServiceRenameProjectResponse {
            meta: Some(store_meta()),
            name: "acme/new-name".into(),
            kind: pb::ProjectKind::Private as i32,
            status: pb::ProjectStatus::Active as i32,
        }
    );
}

#[tokio::test]
async fn an_archive_reaches_the_store_with_the_scope_and_the_version() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let got = svc
        .archive_as(Some(GATEWAY_CALLER), Request::new(an_archive()))
        .await
        .expect("the gateway may archive")
        .into_inner();
    assert_eq!(
        seen.lock().unwrap().archive,
        vec![pb::ArchiveProjectRequest {
            idempotency: idempotency(),
            scope: Some(scope()),
            path: "local/notes".into(),
            expect_version: 2,
        }]
    );
    assert_eq!(
        got,
        pb::ProjectServiceArchiveProjectResponse {
            meta: Some(store_meta()),
            name: "local/notes".into(),
            kind: pb::ProjectKind::Local as i32,
            status: pb::ProjectStatus::Archived as i32,
        }
    );
}

#[tokio::test]
async fn an_unarchive_reaches_the_store_with_the_scope_and_the_version() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let got = svc
        .unarchive_as(Some(GATEWAY_CALLER), Request::new(an_unarchive()))
        .await
        .expect("the gateway may unarchive")
        .into_inner();
    assert_eq!(
        seen.lock().unwrap().unarchive,
        vec![pb::UnarchiveProjectRequest {
            idempotency: idempotency(),
            scope: Some(scope()),
            path: "local/notes".into(),
            expect_version: 2,
        }]
    );
    assert_eq!(
        got,
        pb::ProjectServiceUnarchiveProjectResponse {
            meta: Some(store_meta()),
            name: "local/notes".into(),
            kind: pb::ProjectKind::Local as i32,
            status: pb::ProjectStatus::Active as i32,
        }
    );
}

/// A version conflict and an org row are the store's refusals; both reach the
/// gateway with their code and words.
#[tokio::test]
async fn rename_and_archive_refusals_are_relayed_verbatim() {
    const STALE: &str = "expect_version 6 does not match the stored version 7";
    const ORG: &str = "an organisation project is archived only by the seeder";
    let (svc, _) = wire(MockDb {
        rename: Some(Err((Code::Aborted, STALE))),
        archive: Some(Err((Code::FailedPrecondition, ORG))),
        unarchive: Some(Err((Code::NotFound, "no such project for this owner"))),
        ..Default::default()
    })
    .await;
    let err = svc
        .rename_as(Some(GATEWAY_CALLER), Request::new(a_rename()))
        .await
        .expect_err("stale");
    assert_eq!((err.code(), err.message()), (Code::Aborted, STALE));
    let err = svc
        .archive_as(Some(GATEWAY_CALLER), Request::new(an_archive()))
        .await
        .expect_err("org");
    assert_eq!((err.code(), err.message()), (Code::FailedPrecondition, ORG));
    let err = svc
        .unarchive_as(Some(GATEWAY_CALLER), Request::new(an_unarchive()))
        .await
        .expect_err("not found");
    assert_eq!(
        (err.code(), err.message()),
        (Code::NotFound, "no such project for this owner")
    );
}

// ---------------------------------------------------------------------------
// RegisterPrivateProject, retired (ADR-1784).
// ---------------------------------------------------------------------------

#[tokio::test]
async fn register_private_project_answers_unimplemented_naming_create_project() {
    let (svc, seen) = wire(a_store_answering_all()).await;
    let err = svc
        .register_private_project(Request::new(
            pb::ProjectServiceRegisterPrivateProjectRequest {
                idempotency: idempotency(),
                scope: Some(scope()),
                repo: "acme/widgets".into(),
                display_name: String::new(),
            },
        ))
        .await
        .expect_err("deprecated");
    assert_eq!(err.code(), Code::Unimplemented);
    assert!(err.message().contains("CreateProject"), "{err:?}");
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

// ---------------------------------------------------------------------------
// The chart names the gateway as a caller (#1067).
// ---------------------------------------------------------------------------

/// The comment above `networkPolicy.clients` named no caller and said the
/// gateway reaches no `ProjectService`. The gateway is now this tier's caller.
#[test]
fn the_chart_s_clients_comment_names_the_gateway() {
    let values = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("chart/values.yaml"),
    )
    .expect("chart/values.yaml");
    let at = values
        .find("\n  clients:")
        .expect("networkPolicy.clients in chart/values.yaml");
    let start = values[..at].rfind("\n  enabled:").expect("the enabled key");
    let comment = &values[start..at];
    assert!(comment.contains("`gateway`"), "{comment}");
    assert!(comment.contains("gateway-caller"), "{comment}");
    assert!(
        !comment.contains("reaches no ProjectService"),
        "the stale claim survives: {comment}"
    );
}
