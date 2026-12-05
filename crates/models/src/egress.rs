//! Egress through a proxy for a tenant's own model URL (spec 0076).
//!
//! The preferred design (CONNECT to the checked address, TLS to the host name inside the
//! tunnel) is not possible with `reqwest` 0.12.28 without `unsafe` or a fork: with a proxy the
//! client puts the URL's host NAME in `CONNECT`, and `resolve_to_addrs` only affects names the
//! client resolves itself (the proxy's own, when it is a name). The test
//! `the_proxy_receives_the_host_name_not_the_checked_address` records what a proxy receives.
//! So a proxied call is NOT pinned: the proxy resolves the name again. The caller checks the
//! address before the call, and the proxy must itself refuse private and link-local
//! destinations.

use std::net::IpAddr;

/// An explicit egress proxy and the `NO_PROXY` list that goes with it.
#[derive(Clone, PartialEq, Eq)]
pub struct EgressProxy {
    url: String,
    no_proxy: String,
}

impl std::fmt::Debug for EgressProxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The URL may carry credentials.
        f.debug_struct("EgressProxy")
            .field("url", &"<redacted>")
            .field("no_proxy", &self.no_proxy)
            .finish()
    }
}

impl EgressProxy {
    pub fn new(url: impl Into<String>, no_proxy: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            no_proxy: no_proxy.into(),
        }
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// False when `NO_PROXY` names this host: such a call does not use the proxy. Entries are
    /// comma separated: `*`, a host name (it and its subdomains, a leading `.` or `*.` allowed),
    /// an address, or an IPv4/IPv6 CIDR block. A port in an entry is ignored.
    pub fn applies_to(&self, host: &str) -> bool {
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        let ip: Option<IpAddr> = host.parse().ok();
        for raw in self.no_proxy.split(',') {
            let entry = raw.trim().to_ascii_lowercase();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                return false;
            }
            let entry = strip_port(&entry);
            if let Some((net, bits)) = entry.split_once('/') {
                if let (Ok(net), Some(ip), Ok(bits)) =
                    (net.parse::<IpAddr>(), ip, bits.parse::<u32>())
                    && in_block(ip, net, bits)
                {
                    return false;
                }
                continue;
            }
            let entry = entry.trim_start_matches("*.").trim_start_matches('.');
            if entry.is_empty() {
                continue;
            }
            if host == entry || (ip.is_none() && host.ends_with(&format!(".{entry}"))) {
                return false;
            }
        }
        true
    }
}

fn strip_port(entry: &str) -> &str {
    if entry.starts_with('[') {
        return entry
            .split_once(']')
            .map(|(h, _)| h.trim_start_matches('['))
            .unwrap_or(entry);
    }
    match entry.split_once(':') {
        Some((h, p)) if !p.contains(':') && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => entry,
    }
}

fn in_block(ip: IpAddr, net: IpAddr, bits: u32) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(n)) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_proxy_matches_names_suffixes_addresses_and_blocks() {
        let p = EgressProxy::new(
            "http://p:3128",
            "localhost, .internal.example, 10.0.0.0/8, fd00::/8, models.example:8443",
        );
        for direct in [
            "localhost",
            "a.internal.example",
            "internal.example",
            "10.4.5.6",
            "fd00::1",
            "[fd00::1]",
            "models.example",
        ] {
            assert!(!p.applies_to(direct), "{direct}");
        }
        for proxied in ["example.com", "xinternal.example", "11.0.0.1", "fe80::1"] {
            assert!(p.applies_to(proxied), "{proxied}");
        }
        assert!(!EgressProxy::new("http://p", "*").applies_to("anything"));
        assert!(EgressProxy::new("http://p", "").applies_to("anything"));
    }
}
