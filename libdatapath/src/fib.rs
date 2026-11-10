//! Forwarding information base — longest-prefix match over a fixed table.
//!
//! The pure equivalent of grout's per-VRF FIB (single VRF in the MVP;
//! VRFs are a documented extension). Lookup is a linear scan choosing
//! the most specific matching route — simple, allocation-free, and
//! fully Kani-verifiable. Scaling to hash/trie structures is a later,
//! separately verified optimization behind the same interface.

#[cfg(not(kani))]
pub(crate) const MAX_ROUTES: usize = 16;
#[cfg(kani)]
pub(crate) const MAX_ROUTES: usize = 4;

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
        let mask: u8 = if bits == 8 {
            0xFF
        } else {
            !(0xFFu8 >> bits)
        };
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

    /// Add a route. Fails (returns false) when the table is full.
    pub fn add_route(&mut self, route: Route) -> bool {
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

    /// Remove the first route with exactly this destination prefix.
    ///
    /// Deletion is by `network`/`prefix_len` (the control-plane
    /// convention: `ip route del DEST/PREFIX`); the next hop and port
    /// of the removed entry are irrelevant to the match. Returns false
    /// when no such route is present.
    pub fn remove_route(&mut self, network: &[u8; 4], prefix_len: u8) -> bool {
        let mut i = 0;
        while i < MAX_ROUTES {
            match self.routes[i] {
                Some(route)
                    if route.network == *network && route.prefix_len == prefix_len =>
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

    /// Longest-prefix match. Returns the next hop and output port of
    /// the most specific route covering `ip`, or None if no route
    /// matches (a /0 route matches everything).
    pub fn lookup(&self, ip: &[u8; 4]) -> Option<([u8; 4], u8)> {
        let mut best: Option<Route> = None;
        let mut i = 0;
        while i < MAX_ROUTES {
            if let Some(route) = self.routes[i] {
                if prefix_matches(&route.network, ip, route.prefix_len) {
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
        }));
        assert!(fib.add_route(Route {
            network: [10, 1, 0, 0],
            prefix_len: 16,
            next_hop: [2, 2, 2, 2],
            port: 2,
        }));
        // 10.1.x.x → the /16 route
        let hit = fib.lookup(&[10, 1, 5, 5]).unwrap();
        assert!(hit.0 == [2, 2, 2, 2] && hit.1 == 2);
        // 10.2.x.x → the /8 route
        let hit = fib.lookup(&[10, 2, 5, 5]).unwrap();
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
        }));
        let ip: [u8; 4] = [kani::any(), kani::any(), kani::any(), kani::any()];
        let hit = fib.lookup(&ip).unwrap();
        assert!(hit.0 == [10, 0, 2, 2] && hit.1 == 0);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_no_route_misses() {
        let fib = Fib::new();
        assert!(fib.lookup(&[10, 0, 0, 1]).is_none());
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
            }));
            i += 1;
        }
        assert!(!fib.add_route(Route {
            network: [10, 9, 9, 0],
            prefix_len: 24,
            next_hop: [1, 1, 1, 1],
            port: 0,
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
        }));
        assert!(fib.add_route(Route {
            network: [10, 1, 0, 0],
            prefix_len: 16,
            next_hop: [2, 2, 2, 2],
            port: 2,
        }));

        assert!(fib.remove_route(&[10, 0, 0, 0], 8));
        assert!(fib.route_count() == 1);
        // The /16 route survives and still wins for 10.1.x.x.
        let hit = fib.lookup(&[10, 1, 5, 5]).unwrap();
        assert!(hit.0 == [2, 2, 2, 2] && hit.1 == 2);
        // The removed /8 no longer covers 10.2.x.x.
        assert!(fib.lookup(&[10, 2, 5, 5]).is_none());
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
        }));
        // Same network, different prefix length: no deletion.
        assert!(!fib.remove_route(&[10, 0, 0, 0], 16));
        // Different network, same prefix length: no deletion.
        assert!(!fib.remove_route(&[10, 1, 0, 0], 8));
        assert!(fib.route_count() == 1);
        assert!(fib.lookup(&[10, 2, 3, 4]).is_some());
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_remove_missing_route_is_noop() {
        let mut fib = Fib::new();
        let network: [u8; 4] = kani::any();
        let prefix_len: u8 = kani::any();
        kani::assume(prefix_len <= 32);
        assert!(!fib.remove_route(&network, prefix_len));
        assert!(fib.route_count() == 0);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn verify_equal_prefix_first_wins_stably() {
        // Two identical prefixes: lookup must return one of them,
        // deterministically the first inserted (>= keeps existing best).
        let mut fib = Fib::new();
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [1, 1, 1, 1],
            port: 1,
        }));
        assert!(fib.add_route(Route {
            network: [10, 0, 0, 0],
            prefix_len: 8,
            next_hop: [2, 2, 2, 2],
            port: 2,
        }));
        let hit = fib.lookup(&[10, 5, 5, 5]).unwrap();
        assert!(hit.0 == [1, 1, 1, 1] && hit.1 == 1);
    }
}
