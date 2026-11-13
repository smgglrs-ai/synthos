# Router Control Plane Refinement Mapping

**Date:** 2026-11-10
**Spec:** `formal/tla/NetControlPlane.tla`
**Implementation:** `monomers/policy-server`, `monomers/net-driver`,
`libsynthos/src/policy.rs`, `libsynthos/src/net.rs`,
`libdatapath/src/config.rs`
**Goal:** Show that the Rust control plane refines the TLA+ authority
model, and that each spec invariant has a code-level harness.

---

## 1. Executive summary

The specification models the SYNTHOS-042 phase-2 configuration path
(extended in phase 3 with a second, structurally identical route table
for IPv6):

```text
session member ──NET_CONFIG──► policy server ──ROUTE/ROUTE6/NAPT/NAT/VLAN──► net0
```

Two independent checks protect the driver's mutating path:

1. The policy server admits a client only while that PID is a member of
   a live session (`SessionTable::is_member`).
2. The driver admits a message only from the kernel-registered
   PolicyServer PID (`libsynthos::policy::is_server`).

TLC explores 2,218,525 distinct states (10,382,686 generated) with no
invariant violation. The model partitions the FIB into one slice per
VRF (`Routes0`, `Routes1`), so cross-VRF isolation and slice bounds
are checked alongside the authority chain, it carries the VLAN
membership table as a second bounded set, and the IPv6 FIB as a third
(`Routes6`, with its own capacity — an operation on one table can never
overflow or delete from another). The code-level halves are
covered by Kani:

- `libdatapath`: 263 harnesses at the end of phase 3 slice 3 (183 at
  the end of phase 2, plus 52 for the IPv6 slice 1, 11 for the ICMPv6
  error slice 2, and 17 for the IP-in-IP slice 3: fixed-header parse
  and checksum identities in `ipv6.rs`, per-VRF LPM in `Fib6`, NS/NA
  parse/learn/build in `ndp.rs`, error construction in
  `icmpv6_error.rs`, tunnel table and encapsulation in `ipip.rs`,
  ROUTE6/TUNNEL decoding, and the dual-stack packet path in
  `router.rs`).
- `libsynthos`: 12 session/authority harnesses (including
  `verify_is_policy_sender_*` and `verify_non_member_*`), 2 status-byte
  mapping harnesses that keep broker-side `Unavailable` distinct from the
  driver's `TableFull`, `verify_encode_route_layout_includes_vrf` for the
  VRF byte, 2 VLAN wire-layout harnesses, and 2 IPv6 wire-layout
  harnesses (`verify_encode_route6_layout`,
  `verify_encode_route6_del_identity_ignores_next_hop`).

**Status:** complete for the modelled abstraction. Gaps are recorded in
section 6.

---

## 2. State correspondence

| TLA+ variable | Meaning | Rust equivalent | Location |
|---|---|---|---|
| `registered` | kernel holds a live policy PID | `Option<ProcessId>` from `INFO_GET_POLICY_SERVER_PID`; kernel `POLICY_SERVER_PID` | `catalyst/src/ipc.rs`, `libsynthos/src/policy.rs` |
| `authority` | PIDs in a live session | `SessionTable.sessions` + `SessionTable.members`; `is_member` | `libsynthos/src/policy.rs` |
| `fib` | installed routes, partitioned by VRF | `Router.fib: Fib` (`Route.vrf`, `lookup(ip, vrf)`) | `libdatapath/src/fib.rs` |
| `fib6` | installed IPv6 routes | `Router.fib6: Fib6` (`Route6.vrf`, `lookup(ip, vrf)`) | `libdatapath/src/fib.rs` |
| `Routes6` | configured IPv6 route values | `Route6` decoded from `CMD_ROUTE6_ADD`/`DEL` (35-byte payload) | `libdatapath/src/fib.rs`, `libdatapath/src/config.rs` |
| `Routes0` / `Routes1` | configured route values per VRF | `Route.vrf == 0` / `== 1`; `MAX_VRFS` bounds the wire byte | `libdatapath/src/fib.rs`, `libdatapath/src/config.rs` |
| `napt` | installed NAPT rules | `Router.napt: NaptTable` | `libdatapath/src/nat.rs` |
| `vlan` | installed VLAN membership rules | `Router.vlan: VlanTable` | `libdatapath/src/vlan.rs` |
| `applied` | observation log of applied ops | one status-byte reply per command; the log is a verification abstraction, not runtime state | `monomers/net-driver/src/main.rs` |
| `denied` | rejected request count | `STATUS_DENIED` replies | same |

### Abstraction function

```
α(registered_kernel)  = (get_policy_server_pid() ≠ None)
α(session_table)      = { pid | table.is_member(pid) }
α(router.fib)         = { route | route ∈ fib.routes, route ≠ None }
α(router.fib6)        = { route | route ∈ fib6.routes, route ≠ None }
α(router.napt)        = { rule | rule ∈ napt.rules, rule ≠ None }
α(router.vlan)        = { rule | rule ∈ vlan.rules, rule ≠ None }
α(reply status)       = append [client, sender, policyUp, wasMember, op]
                        to `applied` iff status = STATUS_OK
```

`applied` is intentionally not a runtime structure. It records the
history a TLA+ invariant needs; the implementation records the same
facts in the status byte and the actual table mutation, which the Kani
harnesses observe directly.

---

## 3. Action correspondence

| TLA+ action | Rust path |
|---|---|
| `Authenticate(c)` | `CMD_CREATE_SESSION` → `is_service(b"login", from)` → `SessionTable::create(from)` |
| `Terminate(c)` | `CMD_TERMINATE_SESSION` → `SessionTable::terminate(from, id)` |
| `PolicyExit` | policy process exit → kernel clears the registered PID → `server_pid() == None` |
| `ForwardRoute(c, r)` | `NetConfig::route_add` → `CMD_NET_CONFIG` → `handle_net_config` → `ipc::call(net0)` → `config::decode` → `Router::apply_config` |
| `ForwardRoute6(c, r6)` | `NetConfig::route6_add` → same path with `CMD_ROUTE6_ADD` |
| `ForwardNapt(c, n)` | `NetConfig::napt_add` → same path with `CMD_NAPT_ADD` |
| `ForwardVlan(c, w)` | `NetConfig::vlan_add` → same path with `CMD_VLAN_ADD` |
| `BootInstall` | net-driver sends `NET_EVENT_READY` after registering `net0` → `install_boot_route()` → `NetControl::route_add` |
| `DenyDirect(c)` | driver's `is_control_authority(msg.from)` is false → `STATUS_DENIED`, no table mutation |
| `Idle` | the driver/policy loops block in `ipc::receive`; no state change |

Both loops are single-threaded message loops, which is why the TLA+
actions are atomic: one delivered message is processed to completion
before the next is dequeued.

---

## 4. Invariant coverage

| TLA+ invariant | Code-level proof |
|---|---|
| `AppliedOnlyByPolicy` | `verify_is_policy_sender_is_exact` (only the registered PID matches), `verify_is_policy_sender_requires_registration` (no registration ⇒ deny); driver calls `is_control_authority` before decoding |
| `AppliedPolicyWasRegistered` | `verify_is_policy_sender_requires_registration`; kernel clears the PID on policy exit |
| `AppliedFromMember` | `verify_set_member_requires_session_creator`, `verify_non_member_is_not_authorized`, `verify_terminate_revokes_all_members`, `verify_only_creator_can_terminate` |
| `AuthorityKnown` | `verify_session_ids_are_unique`, `verify_member_capacity_bounded`, `verify_membership_is_not_shared_by_pid` |
| `FibBounded` | `verify_apply_config_table_full_is_reported`, `verify_table_capacity` |
| `Fib6Bounded` | `verify_fib6_capacity`, `verify_apply_config_route6_add_then_delete` |
| `VrfSliceBounded` | `verify_apply_config_route_vrf_isolation`, `verify_vrf_isolation`, `verify_same_prefix_two_vrfs_and_delete_isolation` |
| `FibPartitioned` / `FibVrfsKnown` | `verify_vrf_isolation`, `verify_remove_route_requires_matching_vrf`, `verify_decode_route_rejects_vrf_out_of_range`, `verify_vrf_bounds_rejected` |
| `NaptBounded` | `verify_napt_rule_capacity`, `verify_napt_remove_rule_stops_matching` |
| `VlanBounded` | `verify_rule_capacity`, `verify_apply_config_vlan_add_then_delete` |
| `TypeOK` | `verify_decode_route_roundtrip`, `verify_decode_napt_roundtrip`, `verify_decode_nat_roundtrip_and_direction` |
| `LogBounded` | modelling bound only (the runtime keeps no log); not a safety property of the implementation |

Additional code-level properties that strengthen the spec's abstraction:

- `verify_decode_route_rejects_host_bits` and
  `verify_canonical_network_boundaries`: the network stored in `fib` is
  canonical, so delete-by-prefix is unambiguous.
- `verify_decode_route_del_ignores_next_hop`: deletion is by
  destination (and VRF) only, matching the spec's `op` abstraction.
- `verify_decode_route_vrf_partitions_identity`: the wire format carries
  a distinct VRF byte, so the same prefix in two VRFs decodes to two
  distinct intents rather than colliding.
- `verify_process_in_vrf_selects_partition` /
  `verify_process_defaults_to_vrf_zero`: forwarding selects the FIB
  slice from packet metadata, and the legacy entry point is VRF 0.
- `verify_out_of_range_vrf_has_no_routes` and
  `verify_vrf_bounds_rejected`: an out-of-range VRF is an empty domain;
  it can neither alias a live VRF nor install a stranded route.
- `verify_apply_config_missing_delete_is_not_found`: a delete that does
  not match is reported, not silently applied.
- `verify_nat_remove_rule_requires_full_match` /
  `verify_napt_remove_rule_requires_full_match`: rules are removed only
  on an exact match, so a spec-level op identifies at most one entry.
- `verify_ingress_access_and_trunk`, `verify_egress_is_port_scoped`,
  `verify_identical_rule_is_idempotent`, and
  `verify_one_access_vlan_per_port`: VLAN membership is keyed by
  `(port, vid)`, an identical re-add is idempotent, and a port has at
  most one access VLAN — matching the spec's set-of-ops abstraction.
- `verify_vlan_access_to_trunk_retags`, `verify_vlan_trunk_to_access_strips`,
  and `verify_vlan_missing_egress_membership_is_dropped`: tag handling
  is a pure function of the membership table at both boundaries.
- `verify_vlan_arp_request_uses_output_port`,
  `verify_vlan_arp_reply_is_tagged`, and
  `verify_vlan_icmp_error_is_tagged`: a generated frame is tagged for the
  port it actually leaves by — the output port for an ARP request, the
  ingress port for a reply or ICMP error.
- `verify_vlan_unknown_ingress_tag_is_dropped`,
  `verify_vlan_untagged_on_trunk_is_dropped`, and
  `verify_vlan_tagged_without_config_is_dropped`: frames the port does
  not carry are dropped instead of leaking across the L2 boundary.
- `verify_prefix6_lengths`, `verify_prefix6_bit_boundaries`, and
  `verify_lpm6_prefers_longest_prefix`: the IPv6 LPM is bit-exact over
  128-bit prefixes and prefers the most specific route, so a ROUTE6 op
  identifies exactly the routes the spec's set abstraction says it does.
- `verify_fib6_vrf_isolation` and
  `verify_apply_config_route6_add_then_delete`: the IPv6 FIB is a
  distinct, VRF-partitioned table — an IPv6 op never mutates `fib` and
  vice versa, matching the spec's disjoint `fib`/`fib6` variables.
- `verify_ns_for_us_gets_na_reply`,
  `verify_ns_bad_checksum_is_dropped_unlearned`, and
  `verify_unknown_v6_next_hop_triggers_ns_request`: NDP learning is a
  pure function of checksum-valid messages, and unresolved next hops
  generate solicited NS frames rather than transmitting to an unknown
  MAC.
- `verify_ipv6_no_route_sends_icmpv6_error`,
  `verify_ipv6_hop_limit_one_sends_icmpv6_error`,
  `verify_ipv6_no_route_without_address_is_dropped`, and
  `verify_ipv6_no_route_multicast_is_not_answered`: ICMPv6 error
  generation is a pure function of the offending frame — checksum
  valid, addressed back to the sender, suppressed for unconfigured
  routers and multicast destinations (RFC 4443 §2.4 (e)).

---

## 5. Refinement argument

Assume the TLA+ behavior is generated by `Next`. Map each Rust execution
step to one TLA+ action by the table in section 3. For every step:

1. **Sender authentication.** A driver control step exists only when
   `is_control_authority` returned true, which by
   `verify_is_policy_sender_is_exact` means the sender equals the
   kernel-registered PID (or the step is `DenyDirect` and leaves the
   tables unchanged). This establishes `sender = Policy` and
   `policyUp = TRUE` for every applied entry.
2. **Membership authentication.** A forwarding step exists only when
   `handle_net_config` observed `sessions.is_member(from)`. By
   `verify_non_member_is_not_authorized` and
   `verify_terminate_revokes_all_members`, that predicate implies the
   sender is attached to a session that has not been terminated, i.e. it
   is in `authority`. This establishes `wasMember = TRUE`.
3. **Bounded mutation.** A table insert succeeds only when a free slot
   exists; otherwise the driver returns `STATUS_TABLE_FULL` and the
   table is unchanged. This is exactly the guarded union in
   `ForwardRoute`/`ForwardNapt`/`ForwardVlan`.
4. **Stutter.** A denied or malformed request leaves the tables
   unchanged, matching `DenyDirect` and the spec's `UNCHANGED` clauses.

Therefore every implementation behavior projects onto a behavior
accepted by `Spec`, and every invariant in section 4 is preserved.

---

## 6. Gaps and non-goals

- **Session structure.** The spec collapses sessions to a flat
  `authority` set. The implementation keeps `(id, creator)` records plus
  member-to-session links. The extra structure is covered by the
  `SessionTable` harnesses (`verify_only_creator_can_terminate`,
  `verify_reassociation_moves_membership`) but is not modelled in TLA+.
- **Wire layout.** TLA+ treats operations as opaque model values. Byte
  layouts, endianness, and malformed-input rejection are code-level
  properties in `libdatapath::config`, not protocol-state properties.
- **Concurrency.** Both servers are single-threaded loops, so message
  processing is atomic. A future multi-threaded control plane would need
  the spec to model interleaved table updates.
- **Multiple policy servers.** The kernel permits exactly one registered
  policy server. The spec assumes `Policy` is unique; the kernel's
  `register_policy_server` returns an error on a second registration.
- **Duplicate adds.** The spec treats `fib`/`napt`/`vlan` as sets, so
  re-adding the same op is a no-op. Route and NAPT tables append a second
  entry when there is a free slot (forwarding and NAT are semantically
  idempotent, first match wins). VLAN membership treats an identical
  `(port, vid, mode)` as idempotent and reports a conflicting mode as
  `TableFull`; the spec abstracts both to set union.
- **Denial count.** `denied` is bounded only to keep TLC finite; it has
  no counterpart in the implementation.
