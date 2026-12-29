//! Forwarding information base — per-VRF longest-prefix match over a
//! fixed table.
//!
//! Routes are partitioned by VRF: a lookup only considers routes whose
//! `vrf` matches the packet's VRF, so identical prefixes may exist
//! independently in different VRFs (the grout model). The table is a
//! single allocation-free array; the VRF is a filter on the scan, which
//! keeps isolation structural rather than a policy convention. Lookup is
//! a linear scan choosing the most specific matching route — simple,
//! allocation-free, and fully Kani-verifiable. Scaling to hash/trie
//! structures is a later, separately verified optimization behind the
//! same interface.

#[cfg(not(kani))]
pub(crate) const MAX_ROUTES: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_ROUTES: usize = 4;

/// Number of VRFs the dataplane distinguishes (VRF 0 is the default).
///
/// `Route.vrf` is a byte on the control wire; values at or above this
/// bound are rejected by both the decoder and the table, so unused VRF
/// ids cannot silently accumulate routes that no packet can reach.
#[cfg(not(kani))]
pub const MAX_VRFS: usize = 16;
#[cfg(kani)]
pub const MAX_VRFS: usize = 2;

/// One forwarding route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    /// Destination network address (host bytes must be zero below the prefix).
    pub network: [u8; 4],
    /// Prefix length in bits, 0..=32. A /0 route is the default route.
    pub prefix_len: u8,
    /// Next-hop IP (ignored for the MVP's single-port setup; still
    /// recorded so multi-port graphs can be wired without a data
    /// format change).
    pub next_hop: [u8; 4],
    /// Output port the packet should leave on.
    pub port: u8,
    /// Virtual routing domain this route belongs to, `< MAX_VRFS`.
    pub vrf: u8,
}

/// True if `ip` falls within `network/prefix_len`.
pub fn prefix_matches(network: &[u8; 4], ip: &[u8; 4], prefix_len: u8) -> bool {
    if prefix_len > 32 {
        return false;
    }
    let mut i = 0;
    while i < 4 {
        let bit_base = (i as u8) * 8;
        if prefix_len <= bit_base {
            // No bits of this byte (or any later byte) are part of the prefix
            return true;
        }
        let bits = if prefix_len - bit_base >= 8 {
            8
        } else {
            prefix_len - bit_base
        };
        let mask: u8 = if bits == 8 { 0xFF } else { !(0xFFu8 >> bits) };
        if network[i] & mask != ip[i] & mask {
            return false;
        }
        i += 1;
    }
    true
}

pub struct Fib {
    routes: [Option<Route>; MAX_ROUTES],
}

impl Fib {
    pub const fn new() -> Self {
        Fib {
            routes: [None; MAX_ROUTES],
        }
    }

    /// Add a route. Fails (returns false) when the table is full or the
    /// route names a VRF outside `0..MAX_VRFS`.
    pub fn add_route(&mut self, route: Route) -> bool {
        if route.vrf as usize >= MAX_VRFS {
            return false;
        }
        let mut i = 0;
        while i < MAX_ROUTES {
            if self.routes[i].is_none() {
                self.routes[i] = Some(route);
                return true;
            }
            i += 1;
        }
        false
    }

    /// Remove the first route with exactly this destination prefix in
    /// `vrf`.
    ///
    /// Deletion is by `(vrf, network, prefix_len)` (the control-plane
    /// convention: `ip route del DEST/PREFIX vrf N`); the next hop and
    /// port of the removed entry are irrelevant to the match. Returns
    /// false when no such route is present.
    pub fn remove_route(&mut self, network: &[u8; 4], prefix_len: u8, vrf: u8) -> bool {
        let mut i = 0;
        while i < MAX_ROUTES {
            match self.routes[i] {
                Some(route)
                    if route.network == *network
                        && route.prefix_len == prefix_len
                        && route.vrf == vrf =>
                {
                    self.routes[i] = None;
                    return true;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    pub fn route_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_ROUTES {
            if self.routes[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// Number of routes installed in one VRF.
    pub fn route_count_in_vrf(&self, vrf: u8) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_ROUTES {
            if let Some(route) = self.routes[i] {
                if route.vrf == vrf {
                    n += 1;
                }
            }
            i += 1;
        }
        n
    }

    /// Longest-prefix match within `vrf`. Returns the next hop and
    /// output port of the most specific route covering `ip` in that VRF,
    /// or None if no route matches (a /0 route matches everything).
    pub fn lookup(&self, ip: &[u8; 4], vrf: u8) -> Option<([u8; 4], u8)> {
        let mut best: Option<Route> = None;
        let mut i = 0;
        while i < MAX_ROUTES {
            if let Some(route) = self.routes[i] {
                if route.vrf == vrf && prefix_matches(&route.network, ip, route.prefix_len) {
                    match best {
                        Some(b) if b.prefix_len >= route.prefix_len => {}
                        _ => best = Some(route),
                    }
                }
            }
            i += 1;
        }
        best.map(|r| (r.next_hop, r.port))
    }
}

impl Default for Fib {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// IPv6 FIB
// ---------------------------------------------------------------------------

/// Number of IPv6 routes the table holds (bounded like the IPv4 FIB;
/// production and Kani sizes differ to keep symbolic execution
/// tractable).
#[cfg(not(kani))]
pub(crate) const MAX_ROUTES6: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_ROUTES6: usize = 4;

/// One IPv6 forwarding route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route6 {
    /// Destination network address (host bytes must be zero below the prefix).
    pub network: [u8; 16],
    /// Prefix length in bits, 0..=128. A /0 route is the default route.
    pub prefix_len: u8,
    /// Next-hop IPv6 address.
    pub next_hop: [u8; 16],
    /// Output port the packet should leave on.
    pub port: u8,
    /// Virtual routing domain this route belongs to, `< MAX_VRFS`.
    pub vrf: u8,
}

/// True if `ip` falls within `network/prefix_len` (IPv6, 0..=128).
///
/// Same byte-mask structure as the IPv4 [`prefix_matches`], generalized
/// to sixteen bytes.
pub fn prefix_matches6(network: &[u8; 16], ip: &[u8; 16], prefix_len: u8) -> bool {
    if prefix_len > 128 {
        return false;
    }
    let mut i = 0;
    while i < 16 {
        let bit_base = (i as u8) * 8;
        if prefix_len <= bit_base {
            return true;
        }
        let bits = if prefix_len - bit_base >= 8 {
            8
        } else {
            prefix_len - bit_base
        };
        let mask: u8 = if bits == 8 { 0xFF } else { !(0xFFu8 >> bits) };
        if network[i] & mask != ip[i] & mask {
            return false;
        }
        i += 1;
    }
    true
}

/// IPv6 forwarding table — per-VRF longest-prefix match over a fixed
/// array, structurally identical to [`Fib`].
pub struct Fib6 {
    routes: [Option<Route6>; MAX_ROUTES6],
}

impl Fib6 {
    pub const fn new() -> Self {
        Fib6 {
            routes: [None; MAX_ROUTES6],
        }
    }

    /// Add a route. Fails (returns false) when the table is full or the
    /// route names a VRF outside `0..MAX_VRFS`.
    pub fn add_route(&mut self, route: Route6) -> bool {
        if route.vrf as usize >= MAX_VRFS {
            return false;
        }
        if route.prefix_len > 128 {
            return false;
        }
        let mut i = 0;
        while i < MAX_ROUTES6 {
            if self.routes[i].is_none() {
                self.routes[i] = Some(route);
                return true;
            }
            i += 1;
        }
        false
    }

    /// Remove the first route with exactly this destination prefix in
    /// `vrf`. Returns false when no such route is present.
    pub fn remove_route(&mut self, network: &[u8; 16], prefix_len: u8, vrf: u8) -> bool {
        let mut i = 0;
        while i < MAX_ROUTES6 {
            match self.routes[i] {
                Some(route)
                    if route.network == *network
                        && route.prefix_len == prefix_len
                        && route.vrf == vrf =>
                {
                    self.routes[i] = None;
                    return true;
                }
                _ => {}
            }
            i += 1;
        }
        false
    }

    pub fn route_count(&self) -> usize {
        let mut n = 0;
        let mut i = 0;
        while i < MAX_ROUTES6 {
            if self.routes[i].is_some() {
                n += 1;
            }
            i += 1;
        }
        n
    }

    /// Longest-prefix match within `vrf`. Returns the next hop and
    /// output port of the most specific route covering `ip` in that
    /// VRF, or None if no route matches.
    pub fn lookup(&self, ip: &[u8; 16], vrf: u8) -> Option<([u8; 16], u8)> {
        let mut best: Option<Route6> = None;
        let mut i = 0;
        while i < MAX_ROUTES6 {
            if let Some(route) = self.routes[i] {
                if route.vrf == vrf && prefix_matches6(&route.network, ip, route.prefix_len) {
                    match best {
                        Some(b) if b.prefix_len >= route.prefix_len => {}
                        _ => best = Some(route),
                    }
                }
            }
            i += 1;
        }
        best.map(|r| (r.next_hop, r.port))
    }
}

impl Default for Fib6 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn verify_prefix_full_match() {
        let net = [10, 0, 0, 0];
        assert!(prefix_matches(&net, &[10, 0, 0, 1], 32) == false);
        assert!(prefix_matches(&net, &[10, 0, 0, 0], 32) == true);
    }

    #[kani::proof]
    fn verify_prefix_lengths() {
        let net = [10, 1, 2, 3];
        // /8: only first byte considered
        assert!(prefix_matches(&net, &[10, 9, 9, 9], 8));
        assert!(!prefix_matches(&net, &[11, 1, 2, 3], 8));
        // /0 matches everything
        let ip: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        assert!(prefix_matches(&[0, 0, 0, 0], &ip, 0));
        // /33 is invalid, matches nothing
        assert!(!prefix_matches(&net, &[10, 1, 2, 3], 33));
    }

    #[kani::proof]
    fn verify_prefix_bit_boundaries() {
        let net = [0b1010_1010, 0, 0, 0];
        // 4-bit prefix: high nibble must match
        assert!(prefix_matches(&net, &[0b1010_0000, 9, 9, 9], 4));
        assert!(!prefix_matches(&net, &[0b1011_0000, 0, 0, 0], 4));
        // 5-bit prefix
        assert!(prefix_matches(&net, &[0b1010_1000, 0, 0, 0], 5));
        assert!(!prefix_matches(&net, &[0b1010_0111, 0, 0, 0], 5));
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_lpm_prefers_longest_prefix() {
        let mut fib = Fib::new();
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [1, 1, 1, 1],
            port: 1,
            vrf: 0,
        }));
        assert!(fib.add_route(Route {
            network: [10, 1, 0, 0],
            prefix_len: 16,
            next_hop: [2, 2, 2, 2],
            port: 2,
            vrf: 0,
        }));
        // 10.1.x.x → the /16 route
        let hit = fib.lookup(&[10, 1, 5, 5], 0).unwrap();
        assert!(hit.0 == [2, 2, 2, 2] && hit.1 == 2);
        // 10.2.x.x → the /8 route
        let hit = fib.lookup(&[10, 2, 5, 5], 0).unwrap();
        assert!(hit.0 == [1, 1, 1, 1] && hit.1 == 1);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_default_route_matches_all() {
        let mut fib = Fib::new();
        assert!(fib.add_route(Route {
            network: [0, 0, 0, 0],
            prefix_len: 0,
            next_hop: [10, 0, 2, 2],
            port: 0,
            vrf: 0,
        }));
        let ip: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let hit = fib.lookup(&ip, 0).unwrap();
        assert!(hit.0 == [10, 0, 2, 2] && hit.1 == 0);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_no_route_misses() {
        let fib = Fib::new();
        assert!(fib.lookup(&[10, 0, 0, 1], 0).is_none());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_table_capacity() {
        let mut fib = Fib::new();
        let mut i = 0;
        while i < MAX_ROUTES {
            assert!(fib.add_route(Route {
                network: [10, 0, i as u8, 0],
                prefix_len: 24,
                next_hop: [1, 1, 1, 1],
                port: 0,
                vrf: 0,
            }));
            i += 1;
        }
        assert!(!fib.add_route(Route {
            network: [10, 9, 9, 0],
            prefix_len: 24,
            next_hop: [1, 1, 1, 1],
            port: 0,
            vrf: 0,
        }));
        assert!(fib.route_count() == MAX_ROUTES);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_remove_route_deletes_exact_prefix() {
        let mut fib = Fib::new();
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [1, 1, 1, 1],
            port: 1,
            vrf: 0,
        }));
        assert!(fib.add_route(Route {
            network: [10, 1, 0, 0],
            prefix_len: 16,
            next_hop: [2, 2, 2, 2],
            port: 2,
            vrf: 0,
        }));

        assert!(fib.remove_route(&[10, 0, 0, 0], 8, 0));
        assert!(fib.route_count() == 1);
        // The /16 route survives and still wins for 10.1.x.x.
        let hit = fib.lookup(&[10, 1, 5, 5], 0).unwrap();
        assert!(hit.0 == [2, 2, 2, 2] && hit.1 == 2);
        // The removed /8 no longer covers 10.2.x.x.
        assert!(fib.lookup(&[10, 2, 5, 5], 0).is_none());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_remove_route_requires_prefix_match() {
        let mut fib = Fib::new();
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [1, 1, 1, 1],
            port: 1,
            vrf: 0,
        }));
        // Same network, different prefix length: no deletion.
        assert!(!fib.remove_route(&[10, 0, 0, 0], 16, 0));
        // Different network, same prefix length: no deletion.
        assert!(!fib.remove_route(&[10, 1, 0, 0], 8, 0));
        assert!(fib.route_count() == 1);
        assert!(fib.lookup(&[10, 2, 3, 4], 0).is_some());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_remove_missing_route_is_noop() {
        let mut fib = Fib::new();
        let network: [u8; 4] = kani::any();
        let prefix_len: u8 = kani::any();
        let vrf: u8 = kani::any();
        kani::assume(prefix_len <= 32);
        assert!(!fib.remove_route(&network, prefix_len, vrf));
        assert!(fib.route_count() == 0);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_equal_prefix_first_wins_stably() {
        // Two identical prefixes in the same VRF: lookup must return one
        // of them, deterministically the first inserted (>= keeps
        // existing best).
        let mut fib = Fib::new();
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [1, 1, 1, 1],
            port: 1,
            vrf: 0,
        }));
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [2, 2, 2, 2],
            port: 2,
            vrf: 0,
        }));
        let hit = fib.lookup(&[10, 5, 5, 5], 0).unwrap();
        assert!(hit.0 == [1, 1, 1, 1] && hit.1 == 1);
    }

    // ------------------------- per-VRF harnesses -------------------------

    fn route(network: [u8; 4], prefix_len: u8, next_hop: [u8; 4], port: u8, vrf: u8) -> Route {
        Route {
            network,
            prefix_len,
            next_hop,
            port,
            vrf,
        }
    }

    /// The same default prefix in two VRFs resolves to different next
    /// hops: the VRF is part of lookup identity, not a tie-breaker.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_vrf_isolation() {
        let mut fib = Fib::new();
        assert!(fib.add_route(route([0, 0, 0, 0], 0, [10, 0, 2, 2], 0, 0)));
        assert!(fib.add_route(route([0, 0, 0, 0], 0, [10, 0, 3, 2], 1, 1)));

        let ip: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let hit0 = fib.lookup(&ip, 0).unwrap();
        assert!(hit0.0 == [10, 0, 2, 2] && hit0.1 == 0);
        let hit1 = fib.lookup(&ip, 1).unwrap();
        assert!(hit1.0 == [10, 0, 3, 2] && hit1.1 == 1);
        assert!(fib.route_count() == 2);
        assert!(fib.route_count_in_vrf(0) == 1);
        assert!(fib.route_count_in_vrf(1) == 1);
    }

    /// A route installed in one VRF is invisible to every other VRF.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_lookup_ignores_other_vrf() {
        let mut fib = Fib::new();
        assert!(fib.add_route(route([10, 0, 0, 0], 8, [1, 1, 1, 1], 1, 1)));
        assert!(fib.lookup(&[10, 0, 0, 1], 0).is_none());
        assert!(fib.lookup(&[10, 0, 0, 1], 1).is_some());
    }

    /// The same exact prefix may exist in two VRFs, each with its own
    /// next hop, and deletion in one leaves the other intact.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_same_prefix_two_vrfs_and_delete_isolation() {
        let mut fib = Fib::new();
        assert!(fib.add_route(route([10, 9, 0, 0], 16, [1, 1, 1, 1], 1, 0)));
        assert!(fib.add_route(route([10, 9, 0, 0], 16, [2, 2, 2, 2], 2, 1)));
        assert!(fib.route_count() == 2);

        assert!(fib.remove_route(&[10, 9, 0, 0], 16, 0));
        assert!(fib.route_count() == 1);
        assert!(fib.lookup(&[10, 9, 1, 1], 0).is_none());
        let hit = fib.lookup(&[10, 9, 1, 1], 1).unwrap();
        assert!(hit.0 == [2, 2, 2, 2] && hit.1 == 2);
    }

    /// Deleting with a non-matching VRF is a no-op even when the prefix
    /// exists in another VRF.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_remove_route_requires_matching_vrf() {
        let mut fib = Fib::new();
        assert!(fib.add_route(route([10, 0, 0, 0], 8, [1, 1, 1, 1], 1, 1)));
        assert!(!fib.remove_route(&[10, 0, 0, 0], 8, 0));
        assert!(fib.route_count() == 1);
        assert!(fib.remove_route(&[10, 0, 0, 0], 8, 1));
        assert!(fib.route_count() == 0);
    }

    /// Longest-prefix match stays inside the requested VRF: a more
    /// specific route in another VRF must not win.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_vrf_lpm_is_partitioned() {
        let mut fib = Fib::new();
        assert!(fib.add_route(route([10, 0, 0, 0], 8, [1, 1, 1, 1], 1, 0)));
        assert!(fib.add_route(route([10, 1, 0, 0], 16, [2, 2, 2, 2], 2, 1)));
        let hit0 = fib.lookup(&[10, 1, 5, 5], 0).unwrap();
        assert!(hit0.0 == [1, 1, 1, 1] && hit0.1 == 1);
        let hit1 = fib.lookup(&[10, 1, 5, 5], 1).unwrap();
        assert!(hit1.0 == [2, 2, 2, 2] && hit1.1 == 2);
    }

    /// VRFs outside `0..MAX_VRFS` are not installable, so no route can
    /// be stranded in a domain the wire format cannot name.
    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_vrf_bounds_rejected() {
        let mut fib = Fib::new();
        assert!(!fib.add_route(route([10, 0, 0, 0], 8, [1, 1, 1, 1], 0, MAX_VRFS as u8)));
        assert!(!fib.add_route(route([10, 0, 0, 0], 8, [1, 1, 1, 1], 0, 255)));
        assert!(fib.route_count() == 0);
        // The highest in-range VRF is accepted.
        assert!(fib.add_route(route(
            [10, 0, 0, 0],
            8,
            [1, 1, 1, 1],
            0,
            (MAX_VRFS - 1) as u8
        )));
        assert!(fib.route_count() == 1);
    }

    // ------------------------- IPv6 (Fib6) harnesses -------------------------

    fn any16(seed: u8) -> [u8; 16] {
        [seed; 16]
    }

    fn route6(network: [u8; 16], prefix_len: u8, next_hop: [u8; 16], port: u8, vrf: u8) -> Route6 {
        Route6 {
            network,
            prefix_len,
            next_hop,
            port,
            vrf,
        }
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_prefix6_lengths() {
        // 2000::/8: only the first byte is network.
        let mut net = [0u8; 16];
        net[0] = 0x20;
        let mut hit = [9u8; 16];
        hit[0] = 0x20;
        assert!(prefix_matches6(&net, &hit, 8));
        let mut miss = [0x20u8; 16];
        miss[0] = 0x21;
        assert!(!prefix_matches6(&net, &miss, 8));
        // /0 matches everything
        let ip: [u8; 16] = [
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        ];
        assert!(prefix_matches6(&[0; 16], &ip, 0));
        // /129 is invalid, matches nothing
        assert!(!prefix_matches6(&net, &net, 129));
        // /128 is exact match
        assert!(prefix_matches6(&net, &net, 128));
        assert!(!prefix_matches6(&net, &hit, 128));
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_prefix6_bit_boundaries() {
        let mut net = [0u8; 16];
        net[0] = 0b1010_1010;
        let mut hit = [0u8; 16];
        hit[0] = 0b1010_0000;
        let mut miss = [0u8; 16];
        miss[0] = 0b1011_0000;
        // 4-bit prefix: high nibble of the first byte
        assert!(prefix_matches6(&net, &hit, 4));
        assert!(!prefix_matches6(&net, &miss, 4));
        // 12-bit prefix: all of byte 0 and the high nibble of byte 1
        let mut net12 = net;
        net12[1] = 0b1100_0000;
        let mut hit12 = net12;
        hit12[1] = 0b1100_1111;
        let mut miss12 = net12;
        miss12[1] = 0b0100_0000;
        assert!(prefix_matches6(&net12, &hit12, 12));
        assert!(!prefix_matches6(&net12, &miss12, 12));
        // /128: exact match only
        assert!(prefix_matches6(&net12, &net12, 128));
        assert!(!prefix_matches6(&net12, &hit12, 128));
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_lpm6_prefers_longest_prefix() {
        let mut fib = Fib6::new();
        // 2000::/8 via port 1, 2001::/16 via port 2.
        let mut net8 = [0u8; 16];
        net8[0] = 0x20;
        let mut net16 = [0u8; 16];
        net16[0] = 0x20;
        net16[1] = 0x01;
        assert!(fib.add_route(route6(net8, 8, any16(1), 1, 0)));
        assert!(fib.add_route(route6(net16, 16, any16(2), 2, 0)));
        // 2001::… → the /16 route
        let mut dst = [5u8; 16];
        dst[0] = 0x20;
        dst[1] = 0x01;
        let hit = fib.lookup(&dst, 0).unwrap();
        assert!(hit.0 == any16(2) && hit.1 == 2);
        // 2002::… → the /8 route
        let mut dst2 = [5u8; 16];
        dst2[0] = 0x20;
        dst2[1] = 0x02;
        let hit2 = fib.lookup(&dst2, 0).unwrap();
        assert!(hit2.0 == any16(1) && hit2.1 == 1);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_default_route6_matches_all() {
        let mut fib = Fib6::new();
        assert!(fib.add_route(route6([0; 16], 0, any16(3), 0, 0)));
        let ip: [u8; 16] = [
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        ];
        let hit = fib.lookup(&ip, 0).unwrap();
        assert!(hit.0 == any16(3) && hit.1 == 0);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_no_route6_misses() {
        let fib = Fib6::new();
        assert!(fib.lookup(&any16(9), 0).is_none());
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_fib6_capacity() {
        let mut fib = Fib6::new();
        let mut i = 0;
        while i < MAX_ROUTES6 {
            let mut network = [0u8; 16];
            network[0] = 0x20;
            network[1] = i as u8;
            assert!(fib.add_route(route6(network, 32, any16(1), 0, 0)));
            i += 1;
        }
        let mut overflow = [0u8; 16];
        overflow[0] = 0x20;
        overflow[1] = 0xFF;
        assert!(!fib.add_route(route6(overflow, 32, any16(1), 0, 0)));
        assert!(fib.route_count() == MAX_ROUTES6);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_fib6_rejects_bad_prefix_or_vrf() {
        let mut fib = Fib6::new();
        // Prefix 129 is out of range.
        assert!(!fib.add_route(route6([0; 16], 129, any16(1), 0, 0)));
        // VRF outside 0..MAX_VRFS is not installable.
        assert!(!fib.add_route(route6([0; 16], 0, any16(1), 0, MAX_VRFS as u8)));
        assert!(!fib.add_route(route6([0; 16], 0, any16(1), 0, 255)));
        assert!(fib.route_count() == 0);
        // Boundary values are accepted.
        assert!(fib.add_route(route6([0; 16], 0, any16(1), 0, (MAX_VRFS - 1) as u8)));
        assert!(fib.route_count() == 1);
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_remove_route6_deletes_exact_prefix() {
        let mut fib = Fib6::new();
        assert!(fib.add_route(route6(any16(0x20), 16, any16(1), 1, 0)));
        assert!(fib.add_route(route6(any16(0x30), 16, any16(2), 2, 0)));

        assert!(fib.remove_route(&any16(0x20), 16, 0));
        assert!(fib.route_count() == 1);
        let hit = fib.lookup(&any16(0x30), 0).unwrap();
        assert!(hit.0 == any16(2) && hit.1 == 2);
        assert!(fib.lookup(&any16(0x20), 0).is_none());
        // Removing again is a no-op.
        assert!(!fib.remove_route(&any16(0x20), 16, 0));
    }

    #[kani::proof]
    #[kani::unwind(20)]
    fn verify_fib6_vrf_isolation() {
        let mut fib = Fib6::new();
        assert!(fib.add_route(route6([0; 16], 0, any16(1), 0, 0)));
        assert!(fib.add_route(route6([0; 16], 0, any16(2), 1, 1)));

        let ip: [u8; 16] = [
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
            kani::any(),
        ];
        let hit0 = fib.lookup(&ip, 0).unwrap();
        assert!(hit0.0 == any16(1) && hit0.1 == 0);
        let hit1 = fib.lookup(&ip, 1).unwrap();
        assert!(hit1.0 == any16(2) && hit1.1 == 1);
        // Deleting in one VRF leaves the other intact.
        assert!(fib.remove_route(&[0; 16], 0, 0));
        assert!(fib.lookup(&ip, 0).is_none());
        assert!(fib.lookup(&ip, 1).is_some());
    }
}
