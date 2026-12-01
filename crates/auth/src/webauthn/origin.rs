/// Our side of the ceremony: the RP ID (a host name) and the one origin we accept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelyingParty {
    id: String,
    origin: String,
    name: String,
}

impl RelyingParty {
    /// From the site's public URL. `None` when its host cannot be an RP ID: an IP address
    /// (LAN mode), or plain http on anything but `localhost`, where browsers have no
    /// WebAuthn.
    #[must_use]
    pub fn from_public_url(url: &str, name: &str) -> Option<Self> {
        let (scheme, rest) = url.split_once("://")?;
        let scheme = scheme.to_ascii_lowercase();
        let authority = rest.split(['/', '?', '#']).next()?;
        if authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
                (host, Some(port.parse::<u16>().ok().filter(|p| *p != 0)?))
            }
            Some(_) => return None,
            None => (authority, None),
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let label_ok = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        };
        let is_ip = host.parse::<std::net::Ipv4Addr>().is_ok() || host.starts_with('[');
        let last_is_numeric = host.rsplit('.').next().is_some_and(|label| {
            label.bytes().all(|b| b.is_ascii_digit())
                || label
                    .strip_prefix("0x")
                    .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
        });
        if is_ip || last_is_numeric || host.len() > 253 || !host.split('.').all(label_ok) {
            return None;
        }
        let localhost = host == "localhost" || host.ends_with(".localhost");
        let default_port = match scheme.as_str() {
            "https" => 443,
            "http" if localhost => 80,
            _ => return None,
        };
        let origin = match port {
            Some(port) if port != default_port => format!("{scheme}://{host}:{port}"),
            _ => format!("{scheme}://{host}"),
        };
        Some(Self {
            id: host,
            origin,
            name: name.to_string(),
        })
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rp(url: &str) -> Option<(String, String)> {
        RelyingParty::from_public_url(url, "Bakery").map(|rp| (rp.id, rp.origin))
    }

    fn pair(id: &str, origin: &str) -> Option<(String, String)> {
        Some((id.to_string(), origin.to_string()))
    }

    #[test]
    fn the_host_is_the_rp_id_and_the_origin_drops_path_and_default_port() {
        assert_eq!(
            rp("https://broodvoorweldadigheid.nl/"),
            pair(
                "broodvoorweldadigheid.nl",
                "https://broodvoorweldadigheid.nl"
            )
        );
        assert_eq!(
            rp("https://Shop.Example.org:443/staff?x#y"),
            pair("shop.example.org", "https://shop.example.org")
        );
        assert_eq!(
            rp("https://shop.example.org:8443"),
            pair("shop.example.org", "https://shop.example.org:8443")
        );
        assert_eq!(
            rp("https://shop.example.org."),
            pair("shop.example.org", "https://shop.example.org")
        );
    }

    #[test]
    fn plain_http_only_on_localhost() {
        assert_eq!(
            rp("http://localhost:8080"),
            pair("localhost", "http://localhost:8080")
        );
        assert_eq!(
            rp("http://localhost:80"),
            pair("localhost", "http://localhost")
        );
        assert_eq!(
            rp("http://bvw.localhost:8080"),
            pair("bvw.localhost", "http://bvw.localhost:8080")
        );
        assert_eq!(rp("http://shop.example.org"), None);
        assert_eq!(rp("ftp://localhost"), None);
    }

    #[test]
    fn ip_addresses_cannot_be_an_rp_id() {
        for url in [
            "https://192.168.1.20:8443",
            "http://127.0.0.1:8080",
            "https://[::1]:8443",
            "https://[fe80::1]",
            "https://10.0.0.1",
            "https://0x7f000001",
            "https://shop.0x7f",
        ] {
            assert_eq!(rp(url), None, "{url}");
        }
    }

    #[test]
    fn junk_is_refused() {
        for url in [
            "",
            "localhost",
            "https://",
            "https://user@shop.example.org",
            "https://shop.example.org:",
            "https://shop.example.org:99999",
            "https://shop.example.org:x",
            "https://shop.example.org:0",
            "https://shop..example.org",
            "https://-shop.example.org",
            "https://shop_1.example.org",
        ] {
            assert_eq!(rp(url), None, "{url:?}");
        }
    }

    #[test]
    fn keeps_the_name() {
        let rp = RelyingParty::from_public_url("https://a.example", "Bakery").expect("rp");
        assert_eq!(rp.name(), "Bakery");
        assert_eq!(rp.id(), "a.example");
        assert_eq!(rp.origin(), "https://a.example");
    }
}
