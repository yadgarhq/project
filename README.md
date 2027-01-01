# project

The project registry's **logic tier**: business rules, no store. It serves
`yadgar.project.v1.ProjectService` and reaches its data only over
`ProjectDbService`, in `project-db`.

Decisions in [`yadgarhq/docs`](https://github.com/yadgarhq/docs): D4 (the twin
split), D23 (client-side balancing), D52 and D53 (the registry and what a path
means), D70 (how the protos get here).

## It holds no store, and that absence is the design

There is no `sqlx` and no `yadgar-store` in this crate's dependency tree. A logic
service reaches its data only over the `-db` API — which is what makes the twin a
**connection concentrator** rather than merely a boundary. N replicas of this
service with embedded pools would multiply connections against an engine with
hard limits (D4).

`proto-contract-design.md` keeps a per-repo check that the binary has no store
SDK in its dependency tree, for exactly this reason.

## Three RPCs, and the other five are absent for stated reasons

`ProjectDbService` declares eight verbs. `ProjectService` declares three, and
`yadgar/project/v1/project.proto` gives the reason for each absence in its own
words. Mirroring eight verbs one for one would be a proxy, and a proxy earns
nothing over the store it wraps.

| rpc               | why it is not here                                                                                                                                                                                     |
| ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ListProjects`    | **served** — the registry LOAD, so a caller resolves in memory rather than over the network on every request. The gateway's leaf only. See [The load's caller](#the-loads-caller)                      |
| `ResolveProject`  | **served** — the fallback, asked when the caller has no loaded set to walk                                                                                                                             |
| `SyncProjects`    | **served** — the seeder's one write verb (ADR-0936): the organisation's whole declaration, relayed to the store in one call. See [The seeder's sync](#the-seeders-sync)                                |
| `RegisterProject` | absent by decision: ADR-0705 gives this tier no per-row Register, Rename or Archive verb, and ADR-0936 keeps that refusal. Organisation rows arrive through `SyncProjects`                             |
| `RenameProject`   | absent by the same decision, and it answers `UNIMPLEMENTED` in `project-db` too: an alias keeps a stored `Meta.project_id` valid but not current, and the job that retags older records does not exist |
| `ArchiveProject`  | the same two reasons. A sync's archive is a status flip inside `SyncProjects`, not this verb                                                                                                           |
| `GetProject`      | no caller. Inventing one to justify a verb is the shape the contract refuses                                                                                                                           |
| `TouchProjects`   | a call this tier will MAKE, never a verb it EXPOSES, and staged behind `queue`                                                                                                                         |

**Adding any of the five is a contract change first.** They are on no
`ProjectService` at any tag, so there is nothing here to implement.

## What it adds over `project-db`

`ResolveProject` is a pass-through on the RESPONSE — the two response messages
are field for field identical, and they are separate types only because buf's
`RPC_REQUEST_RESPONSE_UNIQUE` refuses to let two rpcs share one. What the tier
owns is the REQUEST it sends, and, on the list, three obligations the contract
states on the response:

- **The bare reserved segment is dropped.** `local` is reserved because the
  private class of project ids lives beneath it. A row at the bare segment
  becomes the nearest registered ancestor of every private path in the estate.
  The store refuses to MINT such a row and drops the segment from its ancestor
  chain, but a code-only guard does not delete a row an earlier build already
  accepted — so a caller walking this set performs a SECOND walk, and one
  carrying a `local` row re-opens exactly what the first closed. **The
  comparison folds ASCII case**, because the store's does: `project.path` takes
  the server default collation, measured `utf8mb4_uca1400_ai_ci`. `local/home`
  and `locals` both stay, and only the bare segment goes.
- **The set is not filtered by status.** The store's resolution walks live paths
  and aliases without consulting status and reports the status it found. A
  caller that dropped archived rows from its own walk would resolve a candidate
  to a different ancestor than `ResolveProject` resolves it to — two answers for
  one path, differing only in which route the caller took.
- **The page token is forwarded verbatim, in both directions.** The caller loops
  until it comes back empty. A partial set is not a smaller registry; it is a
  wrong one, and the value is bound into rows that no later pass can merge. The
  token is the store's keyset cursor over ITS last row, so it is never
  recomputed from the rows that survived the reserved-segment filter.

Since proto v1.20.0 each row also carries `owner_user_id`: the store's
`Meta.owner_user_id`, relayed unchanged. It is the registrant of a private
(`local/…`) row and `""` on every org row. A row with no `Meta` reports `""`.
The tier never derives it from the path or from `created_by`. The gateway's
membership check (ADR-0947, `plans/project-membership.md`) reads it.

## The load's caller

The load carries the owner of every private row, so `ListProjects` admits one
caller: the verified client leaf must name exactly `gateway-caller`, the common
name `platform` writes on `gateway-client-tls`. The gateway is the load's only
production caller (ledger 1643). Any other leaf, and a call with no client
certificate, is refused `PERMISSION_DENIED` before the store is asked. The name
is a constant (`LIST_CALLER`), as `seeder-caller` is for the sync, not a chart
value. `ResolveProject` checks no caller.

The call record's payload for the list is the paths alone, so no owner id
enters it. The row count is the record's `rows_returned`.

`exact: false` is neither an error nor a detail: it is the safety property that
makes resolving upward acceptable instead of refusing, and D52 chose the upward
resolution on the condition that the soft failure is made visible. It is
forwarded, never swallowed.

## The seeder's sync

`SyncProjects` is the one write verb on this tier (ADR-0936, amending ADR-0705).
The D35 seeder sends the organisation's whole declared list, and this tier
relays it to `ProjectDbService.SyncProjects`, which applies it in one
transaction. The gateway never exposes the verb on any route.

**The caller check is this tier's policy, and it runs before the relay.** A
call is admitted only when both checks pass, and neither is trusted alone
(ADR-0942):

- The verified client leaf's common name is exactly `seeder-caller`. mTLS alone
  proves "one of ours", because every module's leaf verifies against the same
  authority. The name is read with `yadgar_lifecycle::serve_tls::caller_common_name`,
  the same function `project-db` uses for its own `project-caller` check.
- `scope.user_id` is exactly `yadgar:system:seeder`, the seeder's fixed system
  principal.

Any other caller is refused `PERMISSION_DENIED`, the gateway's leaf included,
and the store is never called.

**The relay is field for field.** The seeder builds this Scope itself, because
no gateway sits on this path (ADR-0942). Its `request_id` is relayed unchanged,
so D67's records for one sync join across both hops. The mass-archive flag
(ADR-0939) is relayed too; the store applies that guard.

**Store refusals keep their code and their message**, unlike the two read
verbs. The caller is an internal Job, and its log is the operator's only view of
which declared path the store refused.

**There is no cache to refresh.** This tier holds no registry state, so every
replica's next `ListProjects` relays the committed set. `tests/sync.rs` pins it
with two replicas.

## The two reads send no `Scope`

Neither `ProjectService` READ request carries a `yadgar.common.v1.Scope`, and
neither can: `ListProjects`'s caller is a boot load holding no token, no header
and no request, and `ResolveProject` is asked by the gateway WHILE CONSTRUCTING
the estate's only `Scope`. So there is nothing to forward, and this tier sends
`scope: None` on `project-db`'s `ListProjects` and `ResolveProject`.

`project-db`'s reads accept an absent `Scope` (ledger 762, route (c) of
`plans/the-project-logic-tier.md` §6): no read there filters, keys or
partitions on one. Until that change, `project-db` refused an absent `Scope`
and this tier sent an empty placeholder to pass the check. **So `project-db`
must be deployed with that change before this tier is**: this tier against an
older `project-db` is refused on every read. `SyncProjects` is unaffected — it
relays the seeder's own `Scope` (ADR-0942).

D67's `request_id` does not travel in a `Scope` on these two calls. The gateway
stamps it as the `x-yadgar-request-id` header (ledger 1248); this tier reads
it, records it, and forwards it to `project-db` as the same header
(ledger 1254).

## Client-side balancing

gRPC holds **one** long-lived HTTP/2 connection. A normal Service balances at
connection time, so a client would open one connection, get one pod, and send
everything there for the life of the process — the other replicas idle while
looking healthy.

So `project-db`'s Service is **headless**: DNS returns every pod address and this
service balances across them itself. A background task re-resolves every 5s and
applies the difference to the channel's endpoint set. Two things the loop
deliberately does not do: it never acts on an empty resolution, and it never
tears down a working channel because DNS failed.

The balancing lives in the
[`yadgar-dial`](https://github.com/yadgarhq/dial) crate, pinned by tag in
`Cargo.toml`. What is here is `src/upstream.rs`: this service's decision about
which transport to reach `project-db` over.

## It does not wait for `project-db` to be ready

The boot dial is lazy (ADR-0532): the name is seeded into the balancer and
dialled until an address answers, so `connect` returns a channel and the failure
moves to the request. Blocking this service's startup on the twin would turn one
module's slow migration into a cascading outage, and under D68 a pod stuck in
startup is one the autoscaler cannot help.

**What that costs, said plainly.** The readiness probe is a `tcpSocket` on the
gRPC port, so this pod is Ready as soon as it is listening — and with
`project-db` absent it is Ready and answers `UNAVAILABLE` to every RPC it serves,
because this service is a facade over its twin and holds no state of its own.
The probe is deliberately not changed to gate on the upstream: D69's boot-failure
rule is about a capability of an engine the module OWNS, and this module owns
none, so the only thing it could gate on is an RPC asking `project-db` whether
`project-db` is up — inference by proxy, which D69's first rule refuses by name.

The discriminator that generalises is whether a restart could change the outcome.
A permanent gap — an unusable CA bundle, a missing client certificate, a host
that is not a URI authority — still fails boot. A transient absence dials lazily.

`passthrough` in `src/service.rs` is where the contract is kept: a `-db`
answering `UNAVAILABLE` reaches the caller as `UNAVAILABLE`, `DEADLINE_EXCEEDED`
as `DEADLINE_EXCEEDED` (ADR-1019: the caller's deadline bounds every `-db` call,
and a spent budget must not read as a retryable outage), and `NOT_FOUND` as
`NOT_FOUND` — one condition carrying one code across both tiers, which is what
the contract asks for. The
store's MESSAGE never reaches a caller: it may name tables and columns.

## SIGTERM, not SIGINT

Kubernetes ends a pod by sending **SIGTERM**, then waits out
`terminationGracePeriodSeconds` before SIGKILL. It never sends SIGINT. So
`yadgar_lifecycle::shutdown` listens for both, and it installs the handlers when
it is CALLED rather than when the future is first polled — a signal arriving in
that window would otherwise take SIGTERM's default disposition and kill the
process mid-request.

**The drain is bounded, because something other than a signal can start one.**
`rotate` ends the serve itself, and nothing outside the process bounds a drain
the process began: `terminationGracePeriodSeconds` never runs for a self-exit.
`yadgar_lifecycle::DRAIN_BUDGET` is 25s against this chart's 35s grace period; on
expiry the process logs an error and ends anyway. Its clock starts when shutdown
is REQUESTED, which is why the server is asked to stop through a channel rather
than handed the shutdown future. `tests/chart_grace_period.rs` holds the chart's
number to the constant this repository pins.

## A renewed certificate arrives by restart, not by reload

The certificate this service presents is read ONCE, when the listener is built,
and the client certificate it presents to `project-db` is read ONCE, inside the
dial. `tonic 0.14` cannot swap a running server's TLS configuration. cert-manager
renews before expiry and kubelet refreshes the mounted files — the chart mounts
those Secrets as DIRECTORIES rather than with `subPath` precisely so it does —
but nothing would make the process read them again (ADR-0523).

So `rotate::watch_set` hashes the files `main` opened, one digest per file, as
each is read. Three members, each earning its place for a different reason:

- **the serving certificate AND its key**, or the pair rotates half-watched;
- **the upstream CA bundle AND the client certificate and key** — the client
  certificate is the load-bearing one, because ADR-0516 records that an expired
  client leaf STOPS a hop rather than degrading it: the process works perfectly
  until a date and then cannot reach its own store, with no exit, no gauge
  movement and no log;
- **the mounted configuration document, unconditionally**, so an operator
  editing `shared.yaml` restarts the pod exactly as editing a certificate would.

When one of them changes it logs which file and the old and new leaf
fingerprint, waits out this pod's splay, drains, and returns. **A rotated
certificate is not an error, so the process exits 0.**

**A hash, never a modification time.** Kubelet rotates a mounted Secret by
renaming a new `..data` symlink over the old one, so every path resolves to a new
inode with a fresh mtime on every resync, changed or not.

**`watch_set` is a function, and that is the point rather than tidiness.** In
`task` the set was two builder calls forty lines apart in `main.rs`; no test
spawned the binary then, so deleting either compiled and passed the whole suite.
`main.rs` and `tests/assembly.rs` call the SAME function here, so a deleted
member turns a test red, and `tests/exit_chain.rs` now runs the binary itself
(ledger 748). That assembly test shipped in this module's first commit rather than
arriving in a later sweep.

## Installing

Install project from the published OCI chart: `helm install project oci://ghcr.io/yadgarhq/charts/project --version <version>`. The release pins that chart to the image digest.

A checkout of `chart/` renders `image.tag: latest`, a moving tag. Use a checkout for development only.

## Local development

```bash
make proto     # refresh the vendored protos from PROTO_VERSION (D70)
cargo test     # they need no engine and no -db
```

`protoc` must be on `PATH` — types are generated, never hand-written (D16).

## Configuration

| variable                              | required? — and what the chart renders                                           | what it is                                                                                                                                            |
| ------------------------------------- | -------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| `PROJECT_DB_HOST` / `PROJECT_DB_PORT` | required — from `projectDb.host` / `projectDb.port`                              | the twin's headless Service                                                                                                                           |
| `LISTEN`                              | required — `0.0.0.0:50052`, matching the chart's `containerPort`                 | the gRPC address this service binds                                                                                                                   |
| `METRICS_LISTEN`                      | required — `0.0.0.0:9090`                                                        | the Prometheus endpoint (D67)                                                                                                                         |
| `RUST_LOG`                            | the binary falls back to `info` (an argued ADR-0569 exception)                   | a DEFAULT, not `from_default_env`'s silence                                                                                                           |
| `LISTEN_TLS_ENABLED`                  | required, no default — from `tls.enabled` (ADR-0845)                             | exactly `1` (TLS) or `0` (cleartext); absent or anything else refuses the boot                                                                        |
| `LISTEN_TLS_CLIENT_AUTH`              | required, no default — from `tls.clientAuth`, even with TLS off                  | exactly `off`, `optional` or `required`: whether callers are verified                                                                                 |
| `LISTEN_TLS_CERT_FILE`                | unset                                                                            | PEM certificate this service PRESENTS                                                                                                                 |
| `LISTEN_TLS_KEY_FILE`                 | unset                                                                            | its private key                                                                                                                                       |
| `LISTEN_TLS_CLIENT_CA_FILE`           | from `tls.clientCaSecret`; required by `optional` / `required`                   | PEM bundle CALLERS are verified against (`yadgar_lifecycle::serve_tls`)                                                                               |
| `LISTEN_MAX_CONCURRENT_STREAMS`       | required, no default — from `server.limits.maxConcurrentStreams` (256, ADR-1006) | most concurrent streams one connection may open; 1..=10000                                                                                            |
| `LISTEN_KEEPALIVE_INTERVAL_SECS`      | required, no default — from `server.limits.keepaliveIntervalSeconds` (30)        | how often an idle connection is PINGed; 2..=3600                                                                                                      |
| `LISTEN_KEEPALIVE_TIMEOUT_SECS`       | required, no default — from `server.limits.keepaliveTimeoutSeconds` (10)         | how long a PING may go unanswered; 1..=600 and below the interval                                                                                     |
| `LISTEN_MAX_HEADER_LIST_BYTES`        | required, no default — from `server.limits.maxHeaderListBytes` (16384)           | the largest request header list; 1024..=1048576                                                                                                       |
| `LISTEN_MAX_CONNECTION_AGE_SECS`      | required, no default — from `server.limits.maxConnectionAgeSeconds` (1800)       | how long a connection lives before the server sends GOAWAY, in seconds; 1..=86400. Read by yadgar-lifecycle from v0.4.0 on, ignored by older releases |
| `PROJECT_DB_TLS_ENABLED`              | unset                                                                            | exactly `1` to dial `project-db` over TLS                                                                                                             |
| `PROJECT_DB_TLS_CA_FILE`              | unset                                                                            | PEM bundle `project-db` is VERIFIED against                                                                                                           |
| `PROJECT_DB_TLS_DOMAIN`               | unset                                                                            | only when the certificate names something else                                                                                                        |
| `PROJECT_DB_TLS_CLIENT_CERT_FILE`     | unset                                                                            | the certificate this service PRESENTS to `project-db` — mutual TLS (ADR-0516)                                                                         |
| `PROJECT_DB_TLS_CLIENT_KEY_FILE`      | unset                                                                            | its private key. Both or neither: half an identity is refused at boot                                                                                 |

The rotation schedule is NOT an environment variable. It is read from
`yadgarhq/config`'s `shared.yaml` (`tlsRotation.pollSeconds` /
`splayMaxSeconds`), mounted at `/etc/yadgar/config/shared/shared.yaml`. There is
no compiled-in default: an absent or empty knob refuses the boot (ADR-0569).

**Three directions, and the prefix says which.** `LISTEN_TLS_*` configures the
listener — `LISTEN` is already the variable naming the address it binds.
`PROJECT_DB_TLS_*` configures the dial, and a dial is named for the upstream it
reaches. Within the dial, `PROJECT_DB_TLS_CA_FILE` is how this service VERIFIES
`project-db` and `PROJECT_DB_TLS_CLIENT_*` is what it PRESENTS to `project-db` —
the same word, opposite directions.

Both groups are **opt-in and off**, and every enable flag is exactly the string
`1` — a permissive parse is how a setting meant to be off ends up on, and how a
revert lever stops moving. A flag that is on with a file that is missing,
unreadable or unusable **refuses the boot naming the file**. It never falls back
to cleartext.

## What this release deliberately does not do

- **It publishes no NATS events.** A registry-change event needs a broker
  account, and it hits a wall before that: `RegisterProject` is on
  `ProjectDbService` only and `project-db` has no NATS client, so a registration
  performed the way registrations are performed today is invisible to this
  process and cannot produce an event. There is no NATS dependency in this crate.
- **It has no `src/boot.rs`.** There is no engine to probe and nothing to
  migrate; D69's boot-failure rule is about a capability of an engine the module
  OWNS.
- **It ships no `chart/templates/serviceaccount.yaml`.** `iam` declares one;
  `task` and `project-db` do not, and nothing in the estate selects on a
  ServiceAccount — the NetworkPolicies that exist select on pod labels. Matching
  the twin keeps the pair symmetric.
- **It ships no `MIGRATION_NOTES.md`.** This module's operator steps lived in the
  retired `yadgarhq/deploy` (ADR-0803), whose estate layer is now
  `yadgarhq/argocd`, and on GitHub.
