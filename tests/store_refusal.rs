//! The store's refusal reason, as `project` reads it and as its caller never
//! sees it (yaadgaar 154, ruling (a)).
//!
//! `project-db` attaches a `yadgar.store` ErrorInfo detail to a refusal.
//! `project` reads it for its log and its counter. The owned-row verbs still
//! relay the store's code and words (ADR-1784) and `ResolveProject` still maps
//! to its own sentence, each in a NEW status with no detail. The scripted store
//! serves on loopback, so the detail really crosses the wire.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tonic::{Code, Request, Response, Status};
use yadgar_project::pb::yadgar::common::v1 as common;
use yadgar_project::pb::yadgar::project::v1 as pb;
use yadgar_project::pb::yadgar::project::v1::project_db_service_server::{
    ProjectDbService, ProjectDbServiceServer,
};
use yadgar_project::pb::yadgar::project::v1::project_service_server::ProjectService;
use yadgar_project::service::{Project, GATEWAY_CALLER};
use yadgar_telemetry::grpc::store_refusal::refuse;
use yadgar_telemetry::pb::yadgar::common::v1::StoreRefusalReason;

const USER: &str = "yadgar:user:0192f3c1-0000-7abc-8def-0123456789ab";
const WORDS: &str =
    "RenameProject: \"acme/x\" is at version 7, not 6. Read it again and retry (D8)";

const REASONS: &[StoreRefusalReason] = &[
    StoreRefusalReason::Unspecified,
    StoreRefusalReason::VersionMoved,
    StoreRefusalReason::NotFoundInScope,
    StoreRefusalReason::NotModifiable,
];

/// Every verb refuses with `code` and `reason`, built on the store's side.
struct RefusingDb {
    code: Code,
    reason: StoreRefusalReason,
}

impl RefusingDb {
    fn refusal(&self) -> Status {
        refuse(self.code, self.reason, WORDS)
    }
}

#[tonic::async_trait]
impl ProjectDbService for RefusingDb {
    async fn register_project(
        &self,
        _: Request<pb::RegisterProjectRequest>,
    ) -> Result<Response<pb::RegisterProjectResponse>, Status> {
        Err(self.refusal())
    }
    async fn rename_project(
        &self,
        _: Request<pb::RenameProjectRequest>,
    ) -> Result<Response<pb::RenameProjectResponse>, Status> {
        Err(self.refusal())
    }
    async fn archive_project(
        &self,
        _: Request<pb::ArchiveProjectRequest>,
    ) -> Result<Response<pb::ArchiveProjectResponse>, Status> {
        Err(self.refusal())
    }
    async fn unarchive_project(
        &self,
        _: Request<pb::UnarchiveProjectRequest>,
    ) -> Result<Response<pb::UnarchiveProjectResponse>, Status> {
        Err(self.refusal())
    }
    async fn resolve_project(
        &self,
        _: Request<pb::ResolveProjectRequest>,
    ) -> Result<Response<pb::ResolveProjectResponse>, Status> {
        Err(self.refusal())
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
        Err(self.refusal())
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
        Err(self.refusal())
    }
}

async fn wire(code: Code, reason: StoreRefusalReason) -> Project {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let addr = listener.local_addr().expect("the bound address");
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(ProjectDbServiceServer::new(RefusingDb { code, reason }))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
    let channel = tonic::transport::Endpoint::from_shared(format!("http://{addr}"))
        .expect("a valid endpoint")
        .connect()
        .await
        .expect("the mock store accepted the connection");
    Project::new(channel, Duration::from_secs(20))
}

fn scope() -> Option<common::Scope> {
    Some(common::Scope {
        user_id: USER.into(),
        request_id: "gw-request-0192f3c1-reason".into(),
        instance_id: "an-instance".into(),
        ..Default::default()
    })
}

/// The key the gateway relays; a fixture, not a credential.
const KEY: &str = "idem-the-gateway-minted-reason";

fn key() -> Option<common::Idempotency> {
    Some(common::Idempotency { key: KEY.into() })
}

#[derive(Clone, Copy, Debug)]
enum Verb {
    Rename,
    Archive,
    Unarchive,
    Resolve,
}

async fn send(svc: &Project, verb: Verb) -> Status {
    let result = match verb {
        Verb::Rename => svc
            .rename_as(
                Some(GATEWAY_CALLER),
                Request::new(pb::ProjectServiceRenameProjectRequest {
                    idempotency: key(),
                    scope: scope(),
                    from_name: "acme/old-name".into(),
                    to_name: "acme/new-name".into(),
                    expect_version: 6,
                }),
            )
            .await
            .map(|_| ()),
        Verb::Archive => svc
            .archive_as(
                Some(GATEWAY_CALLER),
                Request::new(pb::ProjectServiceArchiveProjectRequest {
                    idempotency: key(),
                    scope: scope(),
                    name: "local/notes".into(),
                    expect_version: 2,
                }),
            )
            .await
            .map(|_| ()),
        Verb::Unarchive => svc
            .unarchive_as(
                Some(GATEWAY_CALLER),
                Request::new(pb::ProjectServiceUnarchiveProjectRequest {
                    idempotency: key(),
                    scope: scope(),
                    name: "local/notes".into(),
                    expect_version: 2,
                }),
            )
            .await
            .map(|_| ()),
        Verb::Resolve => svc
            .resolve_project(Request::new(pb::ProjectServiceResolveProjectRequest {
                candidate_path: "acme/unregistered/thing".into(),
                user_id: String::new(),
            }))
            .await
            .map(|_| ()),
    };
    result.expect_err("the store refused")
}

fn assert_carries_no_store_detail(status: &Status, what: &str) {
    assert!(
        status.details().is_empty(),
        "{what}: the response carries a status detail: {status:?}"
    );
    assert!(
        status
            .metadata()
            .get_bin("grpc-status-details-bin")
            .is_none(),
        "{what}: the response carries the status-details trailer: {status:?}"
    );
}

/// Ruling (a), over the wire, on every verb that reaches a store refusal:
/// whatever reason the store attached, the caller gets no detail. The
/// owned-row verbs keep the store's code and words (ADR-1784).
///
/// Catches: a relay that returns the store's status, or copies its details,
/// instead of building a new one.
#[tokio::test]
async fn response_carries_no_store_detail() {
    for &reason in REASONS {
        for code in [Code::FailedPrecondition, Code::NotFound] {
            let svc = wire(code, reason).await;
            for verb in [Verb::Rename, Verb::Archive, Verb::Unarchive, Verb::Resolve] {
                let status = send(&svc, verb).await;
                let what = format!("{verb:?} {reason:?} {code:?}");
                assert_carries_no_store_detail(&status, &what);
                if !matches!(verb, Verb::Resolve) {
                    assert_eq!((status.code(), status.message()), (code, WORDS), "{what}");
                }
            }
        }
    }
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuffer {
    type Writer = LogBuffer;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn logs() -> &'static LogBuffer {
    static LOGS: OnceLock<LogBuffer> = OnceLock::new();
    LOGS.get_or_init(|| {
        let buffer = LogBuffer::default();
        let _ = tracing_subscriber::fmt()
            .json()
            .with_writer(buffer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .try_init();
        buffer
    })
}

/// The relay's log line and `passthrough`'s each name the reason under its own
/// key.
///
/// Catches: a relay or a passthrough that counts the reason and logs only the
/// code.
#[tokio::test]
async fn the_log_lines_name_the_store_reason() {
    let buffer = logs();
    let svc = wire(Code::FailedPrecondition, StoreRefusalReason::NotModifiable).await;
    let _ = send(&svc, Verb::Archive).await;
    let _ = send(&svc, Verb::Resolve).await;
    let text = String::from_utf8_lossy(&buffer.0.lock().unwrap()).into_owned();
    let named = |event: &str, op: &str| {
        text.lines().any(|l| {
            l.contains(event)
                && l.contains(&format!("\"op\":\"{op}\""))
                && l.contains("\"reason\":\"STORE_REFUSAL_REASON_NOT_MODIFIABLE\"")
        })
    };
    assert!(
        named("project-db refused the write", "archive"),
        "relay:\n{text}"
    );
    assert!(
        named("project-db returned an error", "resolve"),
        "passthrough:\n{text}"
    );
}
