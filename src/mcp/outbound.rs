use ipnet::IpNet;
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::LazyLock,
};
use url::{Host, Url};

/// Destination rules shared by browser connections and direct HTTP downloads.
#[derive(Clone, Default)]
pub struct OutboundPolicy {
    allowed: HashSet<(String, u16)>,
    denied: Vec<IpNet>,
    allowlist_only: bool,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Destination blocked by outbound policy",
    )
}

fn canonical_name(name: &str) -> &str {
    name.strip_suffix('.').unwrap_or(name)
}

impl OutboundPolicy {
    pub fn new(
        entries: &[String],
        denied: Vec<IpNet>,
        allowlist_only: bool,
    ) -> anyhow::Result<Self> {
        let mut allowed = HashSet::new();
        for entry in entries {
            let (name, port) = match entry.split_once(':') {
                Some((name, port)) => (name, Some(port.parse::<u16>()?)),
                None => (entry.as_str(), None),
            };
            let Host::Domain(domain) = Host::parse(name)? else {
                anyhow::bail!("Expected a hostname in --allow-private-host");
            };
            let domain = canonical_name(&domain);
            anyhow::ensure!(
                domain.len() <= 253
                    && domain.split('.').all(|label| !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                    && !name.contains('%')
                    && port != Some(0),
                "Invalid allowlisted hostname or port"
            );
            let ports: &[u16] = match &port {
                Some(port) => std::slice::from_ref(port),
                None => &[80, 443],
            };
            for &port in ports {
                allowed.insert((domain.to_owned(), port));
            }
        }
        Ok(Self {
            allowed,
            denied,
            allowlist_only,
        })
    }

    pub(super) fn resolve_url(&self, url: &Url) -> io::Result<Vec<SocketAddr>> {
        self.resolve(
            url.host_str().ok_or_else(denied)?,
            url.port_or_known_default().ok_or_else(denied)?,
        )
    }

    pub(super) fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        let host = Host::parse(host).map_err(|_| denied())?;
        let listed = matches!(&host, Host::Domain(name) if self.allowed.contains(&(canonical_name(name).to_owned(), port)));
        if self.allowlist_only && !listed {
            return Err(denied());
        }
        let addresses = match host {
            Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Domain(name) => (name.as_str(), port).to_socket_addrs()?.collect(),
        };
        self.check_addresses(&addresses, listed)?;
        Ok(addresses)
    }

    fn check_addresses(&self, addresses: &[SocketAddr], listed: bool) -> io::Result<()> {
        if addresses.is_empty()
            || addresses.iter().any(|addr| {
                let ip = addr.ip().to_canonical();
                self.denied
                    .iter()
                    .any(|range| range.contains(&ip) || range.contains(&addr.ip()))
                    || (!listed && !public(ip))
            })
        {
            return Err(denied());
        }
        Ok(())
    }
}

pub(super) fn validate_url(url: &Url) -> anyhow::Result<()> {
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "Expected an absolute HTTP(S) URL without credentials"
    );
    Ok(())
}

// IANA IPv4/IPv6 special-purpose registries. Reject transition ranges conservatively.
fn public(ip: IpAddr) -> bool {
    static SPECIAL: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
        [
            "0.0.0.0/8",
            "10.0.0.0/8",
            "100.64.0.0/10",
            "127.0.0.0/8",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.0.0.0/24",
            "192.0.2.0/24",
            "192.88.99.0/24",
            "192.52.193.0/24",
            "192.168.0.0/16",
            "198.18.0.0/15",
            "198.51.100.0/24",
            "203.0.113.0/24",
            "224.0.0.0/4",
            "240.0.0.0/4",
            "2001::/23",
            "2001:db8::/32",
            "2002::/16",
            "3fff::/20",
        ]
        .map(|cidr| cidr.parse().unwrap())
        .into()
    });
    if let IpAddr::V6(v6) = ip {
        if v6.segments()[0] >> 13 != 1 {
            return false;
        }
    }
    // Globally reachable assignments inside the broader special-purpose blocks.
    static EXCEPTIONS: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
        [
            "192.0.0.9/32",
            "192.0.0.10/32",
            "2001:1::1/128",
            "2001:1::2/128",
            "2001:1::3/128",
            "2001:4:112::/48",
            "2001:20::/28",
            "2001:30::/28",
        ]
        .map(|cidr| cidr.parse().unwrap())
        .into()
    });
    !SPECIAL.iter().any(|range| range.contains(&ip))
        || EXCEPTIONS.iter().any(|range| range.contains(&ip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_only_by_default() {
        let policy = OutboundPolicy::default();
        for host in [
            "8.8.8.8",
            "[2606:4700:4700::1111]",
            "192.0.0.9",
            "[::ffff:8.8.8.8]",
        ] {
            assert!(policy.resolve(host, 443).is_ok(), "{host}");
        }
        for host in [
            "127.1",
            "localhost",
            "10.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "[::1]",
            "[fd00::1]",
            "[fe80::1]",
            "[::ffff:127.0.0.1]",
            "[2002::1]",
            "[3fff::1]",
        ] {
            assert!(policy.resolve(host, 443).is_err(), "{host}");
        }
        let mixed = ["1.1.1.1:443".parse().unwrap(), "[::1]:443".parse().unwrap()];
        assert!(policy.check_addresses(&mixed, false).is_err());
        assert!(policy.check_addresses(&[], true).is_err());
    }

    #[test]
    fn allowlist_only_requires_exact_host_and_port() {
        let policy = OutboundPolicy::new(&["LOCALHOST.:8080".into()], vec![], true).unwrap();
        assert!(policy.resolve("localhost", 8080).is_ok());
        for (host, port) in [
            ("localhost", 80),
            ("other.localhost", 8080),
            ("127.0.0.1", 8080),
            ("8.8.8.8", 443),
        ] {
            assert!(policy.resolve(host, port).is_err());
        }
        let strict = OutboundPolicy::new(&[], vec![], true).unwrap();
        assert!(strict.resolve("8.8.8.8", 443).is_err());
    }

    #[test]
    fn exceptions_are_additive_and_cidr_denials_take_priority() {
        let policy = OutboundPolicy::new(
            &["localhost".into()],
            vec!["8.8.8.0/24".parse().unwrap()],
            false,
        )
        .unwrap();
        assert!(policy.resolve("localhost", 443).is_ok());
        assert!(policy.resolve("localhost", 8443).is_err());
        assert!(policy.resolve("1.1.1.1", 443).is_ok());
        assert!(policy.resolve("[::ffff:8.8.8.8]", 443).is_err());
        assert!(
            policy
                .check_addresses(&["8.8.8.8:443".parse().unwrap()], true)
                .is_err()
        );
    }

    #[test]
    fn rejects_invalid_entries() {
        for entry in [
            "*.internal",
            "127.0.0.1",
            "127.1",
            "[::1]",
            "service/path",
            "example.com:0",
            "",
        ] {
            assert!(
                OutboundPolicy::new(&[entry.into()], vec![], false).is_err(),
                "{entry}"
            );
        }
    }
}
