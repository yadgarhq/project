//! Unit tests for the tier's guards, without a server.

use super::*;

/// The precision of the guard, asserted without a server: only the BARE
/// segment, and folded for ASCII case.
#[test]
fn the_reserved_root_guard_catches_the_bare_segment_in_any_ascii_case() {
    for path in ["local", "LOCAL", "LoCaL", "lOcAl"] {
        assert!(is_reserved_root(path), "{path} is the reserved segment");
    }
}

#[test]
fn the_reserved_root_guard_catches_nothing_else() {
    for path in [
        "locals",
        "local/home",
        "LOCAL/home",
        "lo-cal",
        "l.ocal",
        "lo_cal",
        "acme/local",
        "",
    ] {
        assert!(!is_reserved_root(path), "{path} is registrable");
    }
}

/// The header stands in ONLY when the `Scope` carries no id. On the read
/// verbs there is no `Scope`, so the header always wins there; a real `Scope`
/// reaching this tier would carry the attested, stronger claim.
#[test]
fn a_scope_request_id_wins_over_the_header() {
    let attested = Scope {
        request_id: "from-the-scope".into(),
        ..Default::default()
    };
    assert_eq!(
        tel_scope_joined(Some(&attested), "from-the-header".into()).request_id,
        "from-the-scope"
    );
    assert_eq!(
        tel_scope_joined(None, "from-the-header".into()).request_id,
        "from-the-header"
    );
    assert_eq!(tel_scope_joined(None, String::new()).request_id, "");
}

/// LEDGER 1643. The list's telemetry payload carries no owner id: the load now
/// relays every private row's owner, and `Outcome.payload` is a rendering of
/// what was returned. The payload keeps the paths, which is what the word
/// count measures; the row count is `Outcome.rows`.
///
/// **THE MUTATION THAT REDS IT:** render the whole response with `{r:?}`.
#[test]
fn the_list_payload_carries_no_owner_id() {
    let owner = "yadgar:user:0192f3c1-an-owner-telemetry-must-not-carry";
    let response = pb::ProjectServiceListProjectsResponse {
        paths: vec![
            pb::RegisteredPath {
                path: "local/the-owner/notes".into(),
                owner_user_id: owner.into(),
                ..Default::default()
            },
            pb::RegisteredPath {
                path: "acme/widgets".into(),
                ..Default::default()
            },
        ],
        next_page_token: String::new(),
    };

    let payload = list::list_payload(&response);
    assert!(!payload.contains(owner), "{payload}");
    assert!(!payload.contains("0192f3c1"), "{payload}");
    assert!(payload.contains("local/the-owner/notes"), "{payload}");
    assert!(payload.contains("acme/widgets"), "{payload}");
}

/// A Scope claiming every field, as a refused `SyncProjects` might.
fn a_claimed_scope(user_id: &str) -> Scope {
    Scope {
        request_id: "the-seeder-s-request-id".into(),
        user_id: user_id.into(),
        instance_id: "a-claimed-instance".into(),
        project_id: "a/claimed-project".into(),
        ..Default::default()
    }
}

/// YAADGAAR 204. An ADMITTED sync records its Scope whole: both checks passed,
/// so the principal is the verified seeder's.
///
/// **THE MUTATION THAT REDS IT:** blank the identity fields on every call.
#[test]
fn an_admitted_sync_records_its_principal() {
    let scope = a_claimed_scope(SEEDER_PRINCIPAL);
    let tel = sync::recorded_scope(Some(SYNC_CALLER), Some(&scope));
    assert_eq!(tel.user_id, SEEDER_PRINCIPAL);
    assert_eq!(tel.request_id, "the-seeder-s-request-id");
    assert_eq!(tel.instance_id, "a-claimed-instance");
    assert_eq!(tel.project_id, "a/claimed-project");
}

/// YAADGAAR 204. A REFUSED sync records the `request_id`, D67's join key, and
/// no identity claim. Each case fails exactly one of the two checks, so a
/// helper that checked only one of them records a claim on the other.
///
/// **THE MUTATIONS THAT RED IT:** record the claimed Scope; check only the
/// caller; check only the principal.
#[test]
fn a_refused_sync_records_only_its_request_id() {
    let seeder = a_claimed_scope(SEEDER_PRINCIPAL);
    let other = a_claimed_scope("yadgar:system:not-the-seeder");
    for (caller, scope) in [
        (Some("gateway-caller"), Some(&seeder)),
        (None, Some(&seeder)),
        (Some(SYNC_CALLER), Some(&other)),
        (Some(SYNC_CALLER), None),
    ] {
        let tel = sync::recorded_scope(caller, scope);
        let want = scope.map_or("", |_| "the-seeder-s-request-id");
        assert_eq!(tel.request_id, want, "{caller:?}");
        assert_eq!(tel.user_id, "", "{caller:?} {scope:?}");
        assert_eq!(tel.instance_id, "", "{caller:?} {scope:?}");
        assert_eq!(tel.project_id, "", "{caller:?} {scope:?}");
    }
}

// ---------------------------------------------------------------------------
// CreateProject, RenameProject, ArchiveProject, UnarchiveProject (ADR-1784,
// ADR-1785, yaadgaar 1076).
// ---------------------------------------------------------------------------

/// A real uuidv7 user id, as `iam-db` mints one.
const A_USER: &str = "yadgar:user:0192f3c1-0000-7abc-8def-0123456789ab";

/// Pinned by LITERAL (ADR-0599): the gateway's leaf, as `platform` issues it.
#[test]
fn the_admitted_owned_row_caller_is_the_gateway_leaf() {
    assert_eq!(GATEWAY_CALLER, "gateway-caller");
}

/// PRIVATE: two or more segments of `[a-z0-9._-]`, neither `.` nor `..`, first
/// segment not `local` (plan, "project (logic tier)").
#[test]
fn a_private_name_is_two_or_more_lowercase_segments_outside_local() {
    for name in [
        "a/b",
        "group/sub/repo",
        "yadgarhq/project",
        "acme/yadgar.io",
        "my_org/my-repo.v2",
        "a/b/c/d/e",
        "locals/x",
        "a/local",
        "a/.b",
    ] {
        assert!(create::is_private_name(name), "{name:?}");
    }
}

#[test]
fn a_private_name_refuses_every_near_miss() {
    for name in [
        "",
        "a",
        "local/x",
        "LOCAL/x",
        "Local/a/b",
        "local/a/b",
        "/a/b",
        "a/b/",
        "a//b",
        "A/b",
        "a/B",
        "a/..",
        "../b",
        "a/.",
        "a b/c",
        "a/b\n",
        "a/é",
        "https://github.com/a/b",
    ] {
        assert!(!create::is_private_name(name), "{name:?}");
    }
}

/// LOCAL: exactly `local/<segment>`.
#[test]
fn a_local_name_is_exactly_local_and_one_segment() {
    for name in ["local/x", "local/notes", "local/aws-work", "local/a.b_c-d"] {
        assert!(create::is_local_name(name), "{name:?}");
    }
    for name in [
        "",
        "local",
        "local/",
        "local/a/b",
        "LOCAL/x",
        "local/X",
        "local/.",
        "local/..",
        "notes",
        "a/b",
        "x/local/y",
    ] {
        assert!(!create::is_local_name(name), "{name:?}");
    }
}

/// The store answers rename, archive and unarchive with `meta` only, so the
/// tier names the kind from the owned row's name: `local/...` is LOCAL,
/// anything else PRIVATE (the class `project-db`'s `owned_kind` enforces).
#[test]
fn an_owned_name_s_kind_follows_its_local_prefix() {
    assert_eq!(create::kind_of_owned("local/notes"), pb::ProjectKind::Local);
    assert_eq!(create::kind_of_owned("LOCAL/notes"), pb::ProjectKind::Local);
    assert_eq!(create::kind_of_owned("acme/x"), pb::ProjectKind::Private);
    assert_eq!(create::kind_of_owned("locals/x"), pb::ProjectKind::Private);
    assert_eq!(create::kind_of_owned("g/sub/r"), pb::ProjectKind::Private);
}

/// YAADGAAR 204, applied to the owned-row verbs. An admitted call records its
/// Scope whole: the gateway attested it.
#[test]
fn an_admitted_owned_row_call_records_its_principal() {
    let scope = a_claimed_scope(A_USER);
    let tel = create::recorded_scope(Some(GATEWAY_CALLER), Some(&scope));
    assert_eq!(tel.user_id, A_USER);
    assert_eq!(tel.request_id, "the-seeder-s-request-id");
    assert_eq!(tel.instance_id, "a-claimed-instance");
    assert_eq!(tel.project_id, "a/claimed-project");
}

/// The spelling `iam-db` mints, and nothing else (copied from the gateway's
/// `account.rs` tests' intent; the crates share no code, D4).
#[test]
fn only_a_canonical_v7_user_id_is_canonical() {
    assert!(create::is_canonical_user_id(A_USER));
    assert!(create::is_canonical_user_id(
        "yadgar:user:0192f3c1-0000-7abc-bdef-0123456789ab"
    ));
    for id in [
        "",
        "yadgar:system:seeder",
        "yadgar:user:",
        "yadgar:user:0192F3C1-0000-7ABC-8DEF-0123456789AB",
        "YADGAR:USER:0192f3c1-0000-7abc-8def-0123456789ab",
        // Version 4.
        "yadgar:user:0192f3c1-0000-4abc-8def-0123456789ab",
        // Variant `c` (not RFC 4122).
        "yadgar:user:0192f3c1-0000-7abc-cdef-0123456789ab",
        // No hyphens.
        "yadgar:user:0192f3c100007abc8def0123456789ab",
        // Padded.
        " yadgar:user:0192f3c1-0000-7abc-8def-0123456789ab",
        "yadgar:user:0192f3c1-0000-7abc-8def-0123456789ab ",
        // A non-hex letter.
        "yadgar:user:0192f3c1-0000-7abc-8def-0123456789ag",
        "0192f3c1-0000-7abc-8def-0123456789ab",
    ] {
        assert!(!create::is_canonical_user_id(id), "{id:?}");
    }
}

/// A refused call records its `request_id` and no identity claim: a wrong
/// caller, the gateway's caller with a system principal (the seeder's
/// forgery), the gateway's caller with a non-canonical id, and no Scope.
#[test]
fn a_refused_owned_row_call_records_only_its_request_id() {
    let user = a_claimed_scope(A_USER);
    let seeder = a_claimed_scope(SEEDER_PRINCIPAL);
    let upper = a_claimed_scope(&A_USER.to_uppercase());
    for (caller, scope) in [
        (Some(GATEWAY_CALLER), Some(&seeder)),
        (Some(GATEWAY_CALLER), Some(&upper)),
        (Some(GATEWAY_CALLER), None),
        (Some(SYNC_CALLER), Some(&user)),
        (Some("gateway-caller "), Some(&user)),
        (None, Some(&user)),
        (None, None),
    ] {
        let tel = create::recorded_scope(caller, scope);
        let want = scope.map_or("", |_| "the-seeder-s-request-id");
        assert_eq!(tel.request_id, want, "{caller:?}");
        assert_eq!(tel.user_id, "", "{caller:?} {scope:?}");
        assert_eq!(tel.instance_id, "", "{caller:?} {scope:?}");
        assert_eq!(tel.project_id, "", "{caller:?} {scope:?}");
    }
}

/// The owned-row verbs' telemetry payload is the name and nothing else:
/// `meta` carries `owner_user_id`.
#[test]
fn the_owned_row_payload_is_the_name_only() {
    assert_eq!(create::name_payload("local/notes"), "local/notes");
}
