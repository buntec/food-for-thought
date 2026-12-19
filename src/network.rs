//! Which addresses on this machine and its networks fft may reach. A site must not
//! be able to send fft to a router, a database or another service that trusts local
//! requests. See docs/ingestion.md.
use crate::http::{HttpClient, HttpError};
use reqwest::{
    Url,
    dns::{Addrs, Name, Resolve, Resolving},
};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};

/// Names that can't belong to a site on the internet. Their owner can't point them
/// at someone else's machine later, so subscribing to one is enough to trust it.
const LOCAL_DOMAINS: [&str; 7] = [
    "localhost",
    "local",
    "lan",
    "home",
    "home.arpa",
    "internal",
    // Tailscale assigns these addresses.
    "ts.net",
];

fn host_key(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// An address as it is spelled in URLs.
pub(crate) fn ip(host: &str) -> Option<IpAddr> {
    host.trim_matches(['[', ']']).parse().ok()
}

/// Whether the host is local by its spelling alone, without asking DNS.
pub(crate) fn is_local_host(host: &str) -> bool {
    if let Some(ip) = ip(host) {
        return is_local(ip);
    }
    let host = host_key(host);
    !host.contains('.')
        || LOCAL_DOMAINS.iter().any(|domain| {
            host.strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.'))
        })
}

/// Everything that isn't a public unicast address. 198.18.0.0/15 counts as public,
/// as some VPN and proxy apps answer every DNS query with an address from there.
pub(crate) fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            matches!(
                (a, b, c),
                (0 | 10 | 127, ..)
                    | (100, 64..=127, _)
                    | (169, 254, _)
                    | (172, 16..=31, _)
                    | (192, 168, _)
                    | (192, 0, 0)
                    | (224.., ..)
            )
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let embedded = |high: u16, low: u16| {
                let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
                is_local(Ipv4Addr::new(a, b, c, d).into())
            };
            match s {
                // Compatible, which includes :: and ::1, then mapped and translated.
                [0, 0, 0, 0, 0, 0 | 0xffff, high, low] | [0, 0, 0, 0, 0xffff, 0, high, low] => {
                    embedded(high, low)
                }
                // NAT64, where an IPv6-only network reaches IPv4 sites.
                [0x64, 0xff9b, 0, 0, 0, 0, high, low] => embedded(high, low),
                [0x64, 0xff9b, 1, ..] => true,
                // 6to4
                [0x2002, high, low, ..] => embedded(high, low),
                // Only 2000::/3 is public. This leaves out unique local, link-local
                // and multicast addresses.
                _ => s[0] & 0xe000 != 0x2000,
            }
        }
    }
}

/// The `[network]` section of the configuration.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    /// Hosts that fft may reach at a local address, whatever leads there.
    #[serde(deserialize_with = "hosts")]
    pub local_hosts: Vec<String>,
}

impl NetworkConfig {
    pub fn client(&self) -> Result<HttpClient, HttpError> {
        HttpClient::with_local_hosts(&self.local_hosts)
    }
}

fn hosts<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<String>, D::Error> {
    let hosts: Vec<String> = serde::Deserialize::deserialize(input)?;
    let parse = |host: &str| {
        let spelled = match host.trim_matches(['[', ']']).parse::<Ipv6Addr>() {
            Ok(address) => format!("[{address}]"),
            // A port, for example, would silently count for nothing.
            Err(_) if host.contains([':', '/', '\\', '?', '#', '@']) => return None,
            Err(_) => host.to_owned(),
        };
        // Spell it like the URLs it is compared to.
        let url = Url::parse(&format!("http://{spelled}/")).ok()?;
        Some(host_key(url.host_str()?))
    };
    hosts
        .iter()
        .map(|host| {
            parse(host).ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "expected a host name or address without scheme, port or path, got {host:?}"
                ))
            })
        })
        .collect()
}

/// Hosts that fft may reach at a local address.
#[derive(Debug, Clone, Default)]
pub(crate) struct Trust {
    /// From the configuration, for every request.
    configured: Arc<[String]>,
    /// For requests on behalf of one subscription or plugin.
    named: Arc<[String]>,
}

impl Trust {
    pub fn new(hosts: &[String]) -> Self {
        Self {
            configured: hosts.iter().map(|host| host_key(host)).collect(),
            named: Arc::default(),
        }
    }

    /// Also trust hosts that the user chose, as far as their names are local.
    /// Others could be sites whose DNS suddenly points here.
    pub fn with<'a>(&self, hosts: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            configured: self.configured.clone(),
            named: hosts
                .into_iter()
                .filter(|host| is_local_host(host))
                .map(host_key)
                .collect(),
        }
    }

    pub fn allows(&self, host: &str) -> bool {
        let host = host_key(host);
        self.configured.contains(&host) || self.named.contains(&host)
    }
}

/// The host was at a local address only.
#[derive(Debug, thiserror::Error)]
#[error("local address")]
pub(crate) struct LocalAddress;

/// Leaves out local addresses at the moment of connecting, so that a name can't
/// change between a check and the connection.
pub(crate) struct PublicDns;

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses = public(tokio::net::lookup_host((name.as_str(), 0)).await?)?;
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

fn public(found: impl Iterator<Item = SocketAddr>) -> Result<Vec<SocketAddr>, LocalAddress> {
    let mut is_hidden = false;
    let addresses: Vec<_> = found
        .filter(|address| {
            let local = is_local(address.ip());
            is_hidden |= local;
            !local
        })
        .collect();
    if addresses.is_empty() && is_hidden {
        return Err(LocalAddress);
    }
    Ok(addresses)
}

/// Whether a proxy would be sent to a local address, as far as we can tell. It
/// resolves the name by itself, maybe with another result or where we have none.
pub(crate) async fn resolves_locally(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    match tokio::net::lookup_host((host, 0)).await {
        Ok(found) => public(found).is_err(),
        Err(_) => is_local_host(host),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses() {
        for (address, expected) in [
            ("0.0.0.0", true),
            ("10.1.2.3", true),
            ("100.64.0.1", true),
            ("100.63.0.1", false),
            ("100.128.0.1", false),
            ("127.0.0.1", true),
            ("127.9.9.9", true),
            ("169.254.169.254", true),
            ("172.15.0.1", false),
            ("172.16.0.1", true),
            ("172.31.255.255", true),
            ("172.32.0.1", false),
            ("192.0.0.1", true),
            ("192.168.1.1", true),
            ("198.18.0.1", false),
            ("224.0.0.1", true),
            ("255.255.255.255", true),
            ("1.1.1.1", false),
            ("93.184.215.14", false),
            ("::", true),
            ("::1", true),
            ("::7f00:1", true),
            ("::ffff:127.0.0.1", true),
            ("::ffff:192.168.1.1", true),
            ("::ffff:1.1.1.1", false),
            ("::ffff:0:10.0.0.1", true),
            ("64:ff9b::10.0.0.1", true),
            ("64:ff9b::1.1.1.1", false),
            ("64:ff9b:1::1.1.1.1", true),
            ("2002:7f00:1::", true),
            ("2002:101:101::", false),
            ("fc00::1", true),
            ("fd7a:115c:a1e0::1", true),
            ("fe80::1", true),
            ("fec0::1", true),
            ("ff02::1", true),
            ("2606:4700:4700::1111", false),
        ] {
            assert_eq!(is_local(address.parse().unwrap()), expected, "{address}");
        }
    }

    #[test]
    fn local_names() {
        for host in [
            "localhost",
            "LOCALHOST.",
            "app.localhost",
            "nas",
            "nas.local",
            "nas.lan",
            "nas.home.arpa",
            "nas.tail1234.ts.net",
            "192.168.1.5",
            "[::1]",
            "[fd00::1]",
        ] {
            assert!(is_local_host(host), "{host}");
        }
        for host in [
            "example.org",
            "local.example.org",
            "notlocal.example",
            "evil-ts.net",
            "ts.net.example.org",
            "fritz.box",
            "1.1.1.1",
            "[2606:4700:4700::1111]",
        ] {
            assert!(!is_local_host(host), "{host}");
        }
    }

    #[test]
    fn only_local_names_are_trusted_by_subscribing() {
        let trust = Trust::new(&["Feeds.Example.com".into()]);
        assert!(trust.allows("feeds.example.com") && !trust.allows("nas.local"));
        let trust = trust.with(["nas.local", "rebound.example.org"]);
        assert!(trust.allows("NAS.local") && trust.allows("feeds.example.com"));
        assert!(!trust.allows("rebound.example.org") && !trust.allows("127.0.0.1"));
    }

    #[test]
    fn configured_hosts() {
        let load = |list: &str| toml::from_str::<NetworkConfig>(&format!("local_hosts = {list}"));
        let hosts = load(
            r#"["Feeds.Example.com", "192.168.1.5", "fd00::1", "[fd00::2]", "bücher.example"]"#,
        );
        assert_eq!(
            hosts.unwrap().local_hosts,
            [
                "feeds.example.com",
                "192.168.1.5",
                "[fd00::1]",
                "[fd00::2]",
                "xn--bcher-kva.example"
            ]
        );
        for wrong in [
            "http://nas",
            "nas:8080",
            "nas/feed",
            "",
            "a@nas",
            "[fd00::1]:80",
        ] {
            let error = load(&format!("[{wrong:?}]")).unwrap_err().to_string();
            assert!(error.contains("without scheme, port or path"), "{error}");
        }
    }

    #[test]
    fn mixed_answers_keep_public_addresses() {
        let addresses = |list: &[&str]| {
            let list: Vec<SocketAddr> = list.iter().map(|s| s.parse().unwrap()).collect();
            public(list.into_iter())
        };
        assert!(addresses(&["127.0.0.1:0", "[::1]:0"]).is_err());
        assert_eq!(addresses(&["10.0.0.1:0", "1.1.1.1:0"]).unwrap().len(), 1);
        assert!(addresses(&[]).unwrap().is_empty());
    }
}
