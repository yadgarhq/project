//! What an operator reads when the boot refuses (ledger 1258).
//!
//! `main` used to return `Result<(), Box<dyn Error>>`, and Rust prints a `main`
//! that returns `Err` with DEBUG. Every refusal in `main.rs` and `boot.rs` was already
//! converted to its sentence, so it did not arrive as a variant name — it
//! arrived as a quoted, escaped string: `Error: "LISTEN_TLS_ENABLED is set but
//! …"`, every inner quote a `\"`. `main` now calls `run()` and prints
//! `Error: {e}` with Display. The unit tests in `src/` prove the sentences
//! exist; only running the BINARY proves they reach the operator as written.
//!
//! **The exit code is not what these tests discriminate.** An `Err` from
//! `main` exits 1 and so does `ExitCode::FAILURE`, so reverting to
//! `-> Result` turns the Display assertion red and leaves the exit code alone.

mod support;

use std::net::TcpListener;
use std::process::Command;

use support::{
    cleartext_env, listener_limits, mountinfo, run_to_exit, run_to_exit_with_document, Booted, BIN,
    MARGIN,
};

/// The `Error: ` line from a refused boot, held to plain Display.
fn refusal_line(status: std::process::ExitStatus, stderr: &str) -> String {
    assert!(
        !status.success(),
        "a refused boot must exit non-zero: {status:?}"
    );
    let line = stderr
        .lines()
        .rfind(|l| l.starts_with("Error: "))
        .unwrap_or_else(|| panic!("no `Error: ` line on stderr: {stderr}"))
        .to_string();
    assert!(
        !line.starts_with("Error: \"") && !line.contains("\\\""),
        "the refusal was printed as a Debug string: {line}"
    );
    line
}

/// Run the binary directly, for refusals that come before `shared.yaml` is
/// read and so need no mount namespace.
fn refusal_without_mounts(vars: &[(&str, &str)]) -> String {
    let out = Command::new(BIN)
        .env_clear()
        .envs(vars.iter().copied())
        .output()
        .expect("the test rig could not start the binary");
    refusal_line(out.status, &String::from_utf8_lossy(&out.stderr))
}

/// A TYPED error: `ServeTlsError::NoServingFile`, the first refusal `run` can
/// reach with the switch and the mode stated. Debug of the error would print
/// the variant name; Debug of its sentence printed the sentence in quotes.
/// Display prints the sentence.
#[test]
fn a_typed_refusal_is_printed_as_its_sentence() {
    let line = refusal_without_mounts(&[
        ("LISTEN_TLS_ENABLED", "1"),
        ("LISTEN_TLS_CLIENT_AUTH", "off"),
    ]);
    assert!(
        line.contains("LISTEN_TLS_ENABLED is \"1\" but LISTEN_TLS_CERT_FILE is not set"),
        "the refusal must name both variables"
    );
    assert!(
        line.contains("`tls.certSecret`"),
        "the refusal must name the chart key tls.certSecret"
    );
    assert!(
        !line.contains("NoServingFile"),
        "the operator got the Debug variant name, not the sentence"
    );
}

/// ADR-0845 AT THE REAL BOOT PATH, not at the library function alone. This
/// proves the block `boot.rs` actually passes to `ServerTls::from_env` —
/// `serve::CHART_KEY` — reaches the operator as the exact chart key, through
/// the compiled binary `main` runs. The shared type appends the leaf, so a
/// `CHART_KEY` of `"tls.enabled"` would print `tls.enabled.enabled`; the
/// backticks in the assertion are what tell the two apart.
#[test]
fn an_absent_listen_tls_enabled_names_the_chart_key_at_the_real_boot_path() {
    let line = refusal_without_mounts(&[]);
    assert!(
        line.contains("LISTEN_TLS_ENABLED"),
        "the refusal must name the variable LISTEN_TLS_ENABLED"
    );
    assert!(
        line.contains("`tls.enabled`"),
        "the refusal must name the chart key tls.enabled exactly"
    );
}

/// ADR-0854 AT THE REAL BOOT PATH: an absent `LISTEN_TLS_CLIENT_AUTH` refuses
/// even a cleartext boot, naming the variable and `tls.clientAuth`.
#[test]
fn an_absent_listen_tls_client_auth_names_the_chart_key_at_the_real_boot_path() {
    let line = refusal_without_mounts(&[("LISTEN_TLS_ENABLED", "0")]);
    assert!(
        line.contains("LISTEN_TLS_CLIENT_AUTH is not set"),
        "the refusal must name the variable LISTEN_TLS_CLIENT_AUTH"
    );
    assert!(
        line.contains("`tls.clientAuth`"),
        "the refusal must name the chart key tls.clientAuth exactly"
    );
}

/// THE LISTENER'S UNUSABLE IDENTITY IS WALKED AT THE REAL BOOT PATH
/// (ledger 590, 733). The shared `ServeTlsError::Unusable` keeps tonic's reason one
/// `source()` hop down, under a head that says only "unusable". `boot.rs`
/// renders it with `main.rs`'s `refusal`; reverting that call site to
/// `to_string()` drops `keys may not be consistent` and turns this red.
#[test]
fn an_unusable_listener_identity_names_the_reason_at_the_real_boot_path() {
    let pair = |cn: &str| {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec![cn.to_string()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        (cert.pem(), key.serialize_pem())
    };
    let (cert_pem, _) = pair("localhost");
    let (_, other_key_pem) = pair("localhost");
    let dir = std::env::temp_dir().join(format!(
        "yadgar-project-boot-unusable-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let cert = dir.join("tls.crt");
    let key = dir.join("tls.key");
    std::fs::write(&cert, cert_pem).unwrap();
    std::fs::write(&key, other_key_pem).unwrap();
    let (cert, key) = (cert.display().to_string(), key.display().to_string());

    let mut vars = vec![
        ("LISTEN_TLS_ENABLED", "1"),
        ("LISTEN_TLS_CLIENT_AUTH", "off"),
        ("LISTEN_TLS_CERT_FILE", cert.as_str()),
        ("LISTEN_TLS_KEY_FILE", key.as_str()),
    ];
    // The limits are read before the server is built from them (ADR-1006).
    vars.extend(listener_limits());
    let line = refusal_without_mounts(&vars);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        line.contains("keys may not be consistent"),
        "the refusal must carry the reason under tonic's `transport error`"
    );
}

/// A bare parse, named on the way out: the port is read before the shared
/// document, so this also needs no mount namespace.
#[test]
fn an_unparsable_db_port_names_the_variable() {
    let mut vars = cleartext_env();
    vars.retain(|(k, _)| *k != "PROJECT_DB_PORT");
    vars.push(("PROJECT_DB_PORT", "abc"));
    let line = refusal_without_mounts(&vars);
    assert!(
        line.contains("PROJECT_DB_PORT is not a port number"),
        "the refusal must name the variable: {line}"
    );
}

/// `LISTEN` is parsed after the shared document is read and the schedule is
/// resolved, so this boot needs the document mounted to get that far.
#[test]
fn an_unparsable_listen_names_the_variable() {
    let mut vars = cleartext_env();
    vars.retain(|(k, _)| *k != "LISTEN");
    vars.push(("LISTEN", "notanaddr"));
    let (status, stderr) = run_to_exit(&vars);
    let line = refusal_line(status, &stderr);
    assert!(
        line.contains("LISTEN is not a host:port address"),
        "the refusal must name the variable: {line}"
    );
    assert!(
        !line.contains("AddrParseError"),
        "the operator got the Debug of the parse error: {line}"
    );
}

/// `METRICS_LISTEN` is parsed in `serve_until_drained`, after the shared
/// document, so this also needs the mount. Nothing currently exercises this
/// one bare parse: without this test, turning its `map_err` back into a bare
/// `?` would compile, pass every other suite, and only show up as a Debug
/// string in a crash loop nobody runs this harness against.
#[test]
fn an_unparsable_metrics_listen_names_the_variable() {
    let mut vars = cleartext_env();
    vars.retain(|(k, _)| *k != "METRICS_LISTEN");
    vars.push(("METRICS_LISTEN", "notanaddr"));
    let (status, stderr) = run_to_exit(&vars);
    let line = refusal_line(status, &stderr);
    assert!(
        line.contains("METRICS_LISTEN is not a host:port address"),
        "the refusal must name the variable: {line}"
    );
    assert!(
        !line.contains("AddrParseError"),
        "the operator got the Debug of the parse error: {line}"
    );
}

/// A TRANSPORT failure rather than a misconfiguration: `LISTEN` names a real
/// `host:port`, but another socket already holds it. `boot::prepare` cannot
/// see this — it only validates TLS, never binds — so the refusal has to come
/// from the server's own bind, inside the task `serve_until_drained` spawns.
///
/// **THE PROCESS MUST EXIT NON-ZERO ON ITS OWN** (yaadgaar #313).
/// `yadgar_lifecycle::drain_within` returns `Drain::Finished(Err(..))` the
/// moment the serving task ends, so a failed bind exits through the same arm as
/// any other server error. This test sends no SIGTERM: a process that waits for
/// one has not failed, it is idling with nothing bound.
///
/// **TWO REAL MISCONFIGURATIONS PRODUCE THIS, and the chart catches neither
/// automatically.** A port already held by another container in THIS SAME
/// POD (pods never share a network namespace with each other, so this is
/// never a cross-pod collision) leaves the `tcpSocket` readinessProbe on
/// `grpc` passing against that OTHER container. An address this host cannot use
/// (`EADDRNOTAVAIL`) or cannot bind (`EACCES`) fails that same probe. Either
/// way the exit is what makes the rollout stall instead of serving nothing.
///
/// Held in-process rather than by a second `unshare` child: the listener and
/// the binary under test must share one network namespace for the collision
/// to be real, and `unshare -rm` only ever isolates the mount namespace
/// (`-m`), never the network one, so a plain `TcpListener` here collides with
/// the child exactly as a sidecar container in the same pod would.
#[test]
fn a_bind_failure_names_the_listen_address() {
    let holder = TcpListener::bind("127.0.0.1:0").expect("a free port must be available to hold");
    let addr = holder
        .local_addr()
        .expect("a bound listener has an address");
    let listen = addr.to_string();

    let mut vars = cleartext_env();
    vars.retain(|(k, _)| *k != "LISTEN");
    vars.push(("LISTEN", listen.as_str()));

    let mut project = Booted::start(&vars);
    // The listener is bound BEFORE "project listening" is logged (see
    // `serve_until_drained`), so a failed bind exits without ever logging it.
    // No `terminate()`: the process has to end by itself. The refusal line is
    // the proof it noticed the failed bind, and it must arrive within 5 s.
    project.wait_for_line(
        "the bind failure's refusal, with no SIGTERM sent",
        MARGIN,
        |l| l.starts_with("Error: "),
    );
    // The exit follows the line. `MARGIN` is the harness's own slack for a
    // process in its own mount namespace, whose reaping waits on the kernel's
    // namespace teardown (one CI run took over 5 s). It only has to tell an
    // exit from the idle-forever bug.
    let status = project.wait_for_exit("on its own after the bind failed", MARGIN);
    let seen = project.seen().join("\n");
    drop(holder);
    assert!(
        !seen.contains("\"project listening\""),
        "a failed bind must not log that the server is listening: {seen}"
    );

    let line = refusal_line(status, &seen);
    assert!(
        line.contains(&format!(
            "the gRPC server on LISTEN={listen} stopped with an error"
        )),
        "the refusal must name the LISTEN address: {line}"
    );
    assert!(
        line.contains("Address already in use"),
        "the refusal must carry the OS reason, not just tonic's own `transport error`: {line}"
    );
}

/// ADR-1006: each of the five listener limits is REQUIRED, with no compiled-in
/// default (ADR-0569). An absent, non-numeric or out-of-range value refuses the
/// boot, naming the variable AND the chart value that renders it. Read before
/// `shared.yaml`, so no mount namespace.
#[test]
fn a_missing_or_bad_listener_limit_names_the_variable_and_the_chart_key() {
    let keys = [
        (
            "LISTEN_MAX_CONCURRENT_STREAMS",
            "server.limits.maxConcurrentStreams",
        ),
        (
            "LISTEN_KEEPALIVE_INTERVAL_SECS",
            "server.limits.keepaliveIntervalSeconds",
        ),
        (
            "LISTEN_KEEPALIVE_TIMEOUT_SECS",
            "server.limits.keepaliveTimeoutSeconds",
        ),
        (
            "LISTEN_MAX_HEADER_LIST_BYTES",
            "server.limits.maxHeaderListBytes",
        ),
        (
            "LISTEN_MAX_CONNECTION_AGE_SECS",
            "server.limits.maxConnectionAgeSeconds",
        ),
    ];
    for (var, chart) in keys {
        for bad in [None, Some("abc"), Some("0")] {
            let mut vars = cleartext_env();
            vars.retain(|(k, _)| *k != var);
            if let Some(value) = bad {
                vars.push((var, value));
            }
            let line = refusal_without_mounts(&vars);
            assert!(
                line.contains(var),
                "{var}={bad:?}: the refusal must name the variable: {line}"
            );
            assert!(
                line.contains(chart),
                "{var}={bad:?}: the refusal must name the chart key {chart}: {line}"
            );
        }
    }
}

/// ADR-0925 Q-C1: `PROJECT_DB_REQUEST_TIMEOUT_SECONDS` has no compiled-in default, so
/// each of these four values refuses the boot, naming the variable AND the
/// chart key that renders it. Read before `shared.yaml`, so no mount namespace.
#[test]
fn a_missing_or_out_of_range_request_timeout_names_the_variable_and_the_chart_key() {
    for bad in [None, Some("0"), Some("13"), Some("60")] {
        let mut vars = cleartext_env();
        vars.retain(|(k, _)| *k != "PROJECT_DB_REQUEST_TIMEOUT_SECONDS");
        if let Some(value) = bad {
            vars.push(("PROJECT_DB_REQUEST_TIMEOUT_SECONDS", value));
        }
        let line = refusal_without_mounts(&vars);
        assert!(
            line.contains("PROJECT_DB_REQUEST_TIMEOUT_SECONDS"),
            "{bad:?}: the refusal must name the variable: {line}"
        );
        assert!(
            line.contains("projectDb.requestTimeoutSeconds"),
            "{bad:?}: the refusal must name the chart key: {line}"
        );
    }
}

/// THE LINE MEANS THE PORT IS BOUND (yaadgaar #1389, the race write#14 fixed).
/// `project listening` used to be logged before the server task was spawned, so a
/// client that connected the moment it read the line could get
/// `ConnectionRefused`. The race is narrow, so one boot proves little: boot
/// repeatedly and connect with NO retry each time.
#[test]
fn the_listening_line_is_never_logged_before_the_port_accepts_a_connection() {
    for round in 0..25 {
        let listen = free_port();
        let mut vars = cleartext_env();
        vars.retain(|(k, _)| *k != "LISTEN");
        vars.push(("LISTEN", listen.as_str()));
        let mut booted = Booted::start(&vars);
        booted.wait_until_listening();
        // CLOSED BEFORE SIGTERM: an open connection holds the drain for its
        // whole budget.
        let connected = std::net::TcpStream::connect(&listen).map(drop);
        booted.terminate();
        booted.wait_for_exit("after SIGTERM", MARGIN);
        connected.unwrap_or_else(|e| {
            panic!("round {round}: the line was logged but {listen} refused: {e}")
        });
    }
}

/// A loopback address nothing holds: bound to port 0, read, then released, so
/// the binary under test can bind it.
fn free_port() -> String {
    let probe = TcpListener::bind("127.0.0.1:0").expect("a free port must be available");
    probe
        .local_addr()
        .expect("a bound listener has an address")
        .to_string()
}

/// yaadgaar #1486 (ledger 590, 733): the rotation schedule's refusal keeps its cause
/// out of `Display` (it is the `source`), so the binary must walk the chain. A
/// poll interval of `60s` is refused naming the knob AND the parse reason,
/// which prints exactly once.
#[test]
fn an_unparsable_rotation_interval_prints_its_parse_reason_once() {
    let (status, stderr) = run_to_exit_with_document(
        &cleartext_env(),
        "tlsRotation:\n  pollSeconds: 60s\n  splayMaxSeconds: 300\n",
    );
    assert!(
        !status.success(),
        "a refused boot must exit non-zero: {stderr}"
    );
    assert!(
        stderr.contains("pollSeconds"),
        "the knob is not named: {stderr}"
    );
    assert_eq!(
        stderr.matches("invalid digit found in string").count(),
        1,
        "the parse reason must print exactly once: {stderr}"
    );
}

/// THE EXIT OF A BOOT MUST NOT WAIT ON THE HOST'S DISK (yaadgaar 1556, found in
/// recall by 1549). The overlay the rig mounts over `/etc` is flushed to its
/// upper layer's filesystem when the namespace dies, unless it is `volatile`.
/// On a busy CI runner that flush outlasted `BOOT_DEADLINE` and refusing boots
/// failed after printing their `Error: ` line. The flush has no deterministic
/// trigger here, so this holds the mount option that removes it.
#[test]
fn the_rigs_overlay_is_volatile_so_its_teardown_does_not_flush_the_host_disk() {
    let table = mountinfo();
    // The host may itself be an overlay (a container runner): take the mount
    // on `/etc`, the fifth field, which is the rig's.
    let line = table
        .lines()
        .rfind(|l| l.split(' ').nth(4) == Some("/etc") && l.contains(" - overlay overlay "))
        .unwrap_or_else(|| panic!("no overlay mount on /etc in:\n{table}"));
    // Older kernels show the flag as `volatile`, newer ones as `fsync=volatile`.
    let super_options = line.rsplit(" - overlay overlay ").next().unwrap();
    assert!(
        super_options
            .split(',')
            .any(|o| o == "volatile" || o == "fsync=volatile"),
        "the overlay must be mounted `volatile`: {super_options}"
    );
}
