use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use auth::BootstrapOwner;
use jiff::civil::Time;

pub const DEFAULT_BIND_ADDR: &str = "0.0.0.0:8080";
pub const DEFAULT_PUBLIC_URL: &str = "https://broodvoorweldadigheid.nl";

#[derive(PartialEq, Eq)]
pub struct Config {
    pub bind_addr: SocketAddr,
    pub database_url: String,
    /// Off only for local runs over plain http; browsers drop Secure cookies there.
    pub cookie_secure: bool,
    /// The reverse proxy whose X-Forwarded-For is believed for rate limiting.
    pub trusted_proxy: Option<IpAddr>,
    /// Serves the component gallery at `/gallery`. Off unless `GALLERY=true`.
    pub gallery: bool,
    /// Lets anyone sign in as any staff member at `/staff/dev-login`. Off unless
    /// `DEV_STAFF_LOGIN=true`, and only allowed with a loopback `BIND_ADDR` and no
    /// `TRUSTED_PROXY`.
    pub dev_staff_login: bool,
    /// Where customers reach the shop, without a trailing slash. Mollie sends customers
    /// back and posts webhooks here, links in emails use it, and the iCal UIDs use its host.
    pub public_url: String,
    /// Without it a local shop shows drops but cannot take payments; a live one does not start.
    pub mollie_api_key_file: Option<PathBuf>,
    /// Mollie's API base URL; tests point it at a local mock.
    pub mollie_api_url: Option<String>,
    /// Local time on the day before pickup when pickup reminders go out (F9).
    pub pickup_reminder_at: Time,
    /// Where the contact form (F4f) sends messages. Without it the form shows the 500 page.
    pub contact_email: Option<String>,
    pub bootstrap_owner: BootstrapOwner,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("DATABASE_URL is not set")]
    MissingDatabaseUrl,
    #[error("DATABASE_URL must start with postgres:// or postgresql://")]
    NotPostgres,
    #[error("BIND_ADDR {0:?} is not a socket address like 0.0.0.0:8080")]
    InvalidBindAddr(String),
    #[error("COOKIE_SECURE {0:?} must be true or false")]
    InvalidCookieSecure(String),
    #[error("TRUSTED_PROXY {0:?} is not an IP address like 10.89.0.10")]
    InvalidTrustedProxy(String),
    #[error("GALLERY {0:?} must be true or false")]
    InvalidGallery(String),
    #[error("DEV_STAFF_LOGIN {0:?} must be true or false")]
    InvalidDevStaffLogin(String),
    #[error("DEV_STAFF_LOGIN=true needs a loopback BIND_ADDR like 127.0.0.1:8080, not {0}")]
    DevStaffLoginNotLocal(SocketAddr),
    #[error("DEV_STAFF_LOGIN=true cannot be combined with TRUSTED_PROXY")]
    DevStaffLoginBehindProxy,
    #[error(
        "PUBLIC_URL {0:?} must be an https URL without path, like https://broodvoorweldadigheid.nl; http only for localhost or 127.0.0.1"
    )]
    InvalidPublicUrl(String),
    #[error("PICKUP_REMINDER_AT {0:?} must be a time like 18:00")]
    InvalidPickupReminderAt(String),
    #[error("BAKERY_CONTACT_EMAIL {0:?} is not an email address")]
    InvalidContactEmail(String),
    #[error(
        "SMTP_HOST is mailpit, the local mail catcher, but PUBLIC_URL {0} is not a local address; set SMTP_HOST to the real relay"
    )]
    MailpitOnLiveSite(String),
    #[error(
        "BAKERY_CONTACT_EMAIL {address} is a placeholder, but PUBLIC_URL {public_url} is not a local address; set it to the mailbox that receives replies"
    )]
    PlaceholderContactEmail { address: String, public_url: String },
    #[error(
        "MOLLIE_API_KEY_FILE holds a test_ key, but PUBLIC_URL {0} is not a local address; use the live_ key"
    )]
    MollieTestKeyOnLiveSite(String),
    #[error(
        "MOLLIE_API_KEY_FILE is not set, but PUBLIC_URL {0} is not a local address; it must name a file holding the live_ key"
    )]
    NoMollieKeyOnLiveSite(String),
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("bind_addr", &self.bind_addr)
            .field("database_url", &"<redacted>")
            .field("cookie_secure", &self.cookie_secure)
            .field("trusted_proxy", &self.trusted_proxy)
            .field("gallery", &self.gallery)
            .field("dev_staff_login", &self.dev_staff_login)
            .field("bootstrap_owner", &self.bootstrap_owner)
            .field("public_url", &self.public_url)
            .field("mollie_api_key_file", &self.mollie_api_key_file)
            .field("mollie_api_url", &self.mollie_api_url)
            .field("pickup_reminder_at", &self.pickup_reminder_at)
            .field("contact_email", &self.contact_email)
            .finish()
    }
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let raw_bind_addr = lookup("BIND_ADDR").unwrap_or_else(|| DEFAULT_BIND_ADDR.to_string());
        let bind_addr: SocketAddr = raw_bind_addr
            .parse()
            .map_err(|_| ConfigError::InvalidBindAddr(raw_bind_addr))?;
        let database_url = lookup("DATABASE_URL")
            .filter(|url| !url.is_empty())
            .ok_or(ConfigError::MissingDatabaseUrl)?;
        if !(database_url.starts_with("postgres://") || database_url.starts_with("postgresql://")) {
            return Err(ConfigError::NotPostgres);
        }
        let cookie_secure = match lookup("COOKIE_SECURE").as_deref() {
            None | Some("true") => true,
            Some("false") => false,
            Some(other) => return Err(ConfigError::InvalidCookieSecure(other.to_string())),
        };
        let trusted_proxy = lookup("TRUSTED_PROXY")
            .filter(|raw| !raw.is_empty())
            .map(|raw| {
                raw.parse()
                    .map_err(|_| ConfigError::InvalidTrustedProxy(raw))
            })
            .transpose()?;
        let gallery = match lookup("GALLERY").as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(other) => return Err(ConfigError::InvalidGallery(other.to_string())),
        };
        let dev_staff_login = match lookup("DEV_STAFF_LOGIN").as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(other) => return Err(ConfigError::InvalidDevStaffLogin(other.to_string())),
        };
        if dev_staff_login && !bind_addr.ip().is_loopback() {
            return Err(ConfigError::DevStaffLoginNotLocal(bind_addr));
        }
        if dev_staff_login && trusted_proxy.is_some() {
            return Err(ConfigError::DevStaffLoginBehindProxy);
        }
        let bootstrap_owner = BootstrapOwner {
            email: non_empty(&lookup, "BVW_BOOTSTRAP_OWNER_EMAIL"),
        };
        let public_url = lookup("PUBLIC_URL").unwrap_or_else(|| DEFAULT_PUBLIC_URL.to_string());
        if !is_origin(&public_url) {
            return Err(ConfigError::InvalidPublicUrl(public_url));
        }
        let mollie_api_key_file = lookup("MOLLIE_API_KEY_FILE")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from);
        let mollie_api_url = lookup("MOLLIE_API_URL").filter(|url| !url.is_empty());
        let pickup_reminder_at = match lookup("PICKUP_REMINDER_AT").filter(|raw| !raw.is_empty()) {
            None => jobs::order_emails::DEFAULT_REMINDER_AT,
            Some(raw) => parse_hh_mm(&raw).ok_or(ConfigError::InvalidPickupReminderAt(raw))?,
        };
        let contact_email = lookup("BAKERY_CONTACT_EMAIL")
            .filter(|raw| !raw.is_empty())
            .map(|raw| {
                if notify::is_address(&raw) {
                    Ok(raw)
                } else {
                    Err(ConfigError::InvalidContactEmail(raw))
                }
            })
            .transpose()?;
        if !is_private_host(host_of(&public_url)) {
            if lookup("SMTP_HOST").is_some_and(|host| host.trim().eq_ignore_ascii_case("mailpit")) {
                return Err(ConfigError::MailpitOnLiveSite(public_url));
            }
            if let Some(address) = contact_email.as_deref().filter(|raw| is_placeholder(raw)) {
                return Err(ConfigError::PlaceholderContactEmail {
                    address: address.to_string(),
                    public_url,
                });
            }
        }
        Ok(Self {
            bind_addr,
            database_url,
            cookie_secure,
            trusted_proxy,
            gallery,
            dev_staff_login,
            bootstrap_owner,
            public_url,
            mollie_api_key_file,
            mollie_api_url,
            pickup_reminder_at,
            contact_email,
        })
    }

    /// The host of [`Config::public_url`], such as `broodvoorweldadigheid.nl`.
    pub fn public_host(&self) -> &str {
        host_of(&self.public_url)
    }

    /// False for the addresses a local, LAN or test stack uses: `localhost`, names under
    /// `.localhost` and `.test`, and loopback, private and link-local IPv4 addresses.
    /// Everything else can be reached by customers.
    pub fn is_live(&self) -> bool {
        !is_private_host(self.public_host())
    }

    /// # Errors
    /// [`ConfigError::MollieTestKeyOnLiveSite`] for a `test_` key on a live site.
    pub fn check_mollie_mode(&self, test_key: bool) -> Result<(), ConfigError> {
        if test_key && self.is_live() {
            return Err(ConfigError::MollieTestKeyOnLiveSite(
                self.public_url.clone(),
            ));
        }
        Ok(())
    }

    /// # Errors
    /// [`ConfigError::NoMollieKeyOnLiveSite`] for a live site without `MOLLIE_API_KEY_FILE`.
    pub fn check_mollie_key_set(&self) -> Result<(), ConfigError> {
        if self.mollie_api_key_file.is_none() && self.is_live() {
            return Err(ConfigError::NoMollieKeyOnLiveSite(self.public_url.clone()));
        }
        Ok(())
    }
}

/// `HH:MM`, 24-hour.
fn parse_hh_mm(raw: &str) -> Option<Time> {
    let (hour, minute) = raw.split_once(':')?;
    let digits = |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour) || !digits(minute) {
        return None;
    }
    Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

/// `https://`, a host of letters, digits, dots and dashes, an optional port, and nothing
/// after it. `http://` only for `localhost` and `127.0.0.1`: email links must be https
/// (ADR 0014).
fn is_origin(url: &str) -> bool {
    let (rest, plain) = match url.strip_prefix("https://") {
        Some(rest) => (rest, false),
        None => match url.strip_prefix("http://") {
            Some(rest) => (rest, true),
            None => return false,
        },
    };
    let (host, port) = rest.split_once(':').unwrap_or((rest, ""));
    !(plain && host != "localhost" && host != "127.0.0.1")
        && !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && (port.is_empty() || port.parse::<u16>().is_ok())
        && !(port.is_empty() && rest.ends_with(':'))
}

fn non_empty(lookup: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    lookup(key).filter(|value| !value.is_empty())
}

fn host_of(origin: &str) -> &str {
    let rest = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    rest.split([':', '/']).next().unwrap_or(rest)
}

fn is_private_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return ip.is_loopback() || ip.is_private() || ip.is_link_local();
    }
    host == "localhost" || host.ends_with(".localhost") || host.ends_with(".test")
}

/// An address at one of the reserved example domains, like the Compose default.
fn is_placeholder(address: &str) -> bool {
    let domain = address
        .rsplit_once('@')
        .map_or("", |(_, domain)| domain)
        .to_ascii_lowercase();
    ["example.org", "example.com", "example.net"]
        .iter()
        .any(|reserved| domain == *reserved || domain.ends_with(&format!(".{reserved}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_string())
        }
    }

    #[test]
    fn bind_addr_defaults_to_port_8080_on_all_interfaces() {
        let config = Config::from_lookup(lookup(&[("DATABASE_URL", "postgres://db/bakery")]))
            .expect("config");
        assert_eq!(config.bind_addr, "0.0.0.0:8080".parse().expect("addr"));
        assert_eq!(config.database_url, "postgres://db/bakery");
        assert!(config.cookie_secure);
        assert_eq!(config.trusted_proxy, None);
        assert!(!config.gallery);
        assert!(!config.dev_staff_login);
    }

    #[test]
    fn bind_addr_is_read_from_the_environment() {
        let config = Config::from_lookup(lookup(&[
            ("BIND_ADDR", "127.0.0.1:9000"),
            ("DATABASE_URL", "postgres://db/bakery"),
        ]))
        .expect("config");
        assert_eq!(config.bind_addr, "127.0.0.1:9000".parse().expect("addr"));
    }

    #[test]
    fn missing_database_url_is_an_error() {
        assert_eq!(
            Config::from_lookup(lookup(&[])),
            Err(ConfigError::MissingDatabaseUrl)
        );
        assert_eq!(
            Config::from_lookup(lookup(&[("DATABASE_URL", "")])),
            Err(ConfigError::MissingDatabaseUrl)
        );
    }

    #[test]
    fn non_postgres_database_url_is_an_error() {
        assert_eq!(
            Config::from_lookup(lookup(&[("DATABASE_URL", "mysql://db/bakery")])),
            Err(ConfigError::NotPostgres)
        );
        assert!(Config::from_lookup(lookup(&[("DATABASE_URL", "postgresql://db/bakery")])).is_ok());
    }

    #[test]
    fn pickup_reminders_default_to_six_in_the_evening() {
        let db = ("DATABASE_URL", "postgres://db/bakery");
        let config = Config::from_lookup(lookup(&[db])).expect("config");
        assert_eq!(config.pickup_reminder_at, jiff::civil::time(18, 0, 0, 0));
        let config =
            Config::from_lookup(lookup(&[db, ("PICKUP_REMINDER_AT", "07:30")])).expect("config");
        assert_eq!(config.pickup_reminder_at, jiff::civil::time(7, 30, 0, 0));
        for bad in ["18", "24:00", "7:30", "+1:00", "18:00:00"] {
            assert_eq!(
                Config::from_lookup(lookup(&[db, ("PICKUP_REMINDER_AT", bad)])),
                Err(ConfigError::InvalidPickupReminderAt(bad.to_owned())),
                "{bad}"
            );
        }
    }

    #[test]
    fn public_url_must_be_an_origin() {
        let config = Config::from_lookup(lookup(&[("DATABASE_URL", "postgres://db/bakery")]))
            .expect("config");
        assert_eq!(config.public_url, "https://broodvoorweldadigheid.nl");
        let local = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("PUBLIC_URL", "https://localhost:8443"),
        ]))
        .expect("config");
        assert_eq!(local.public_url, "https://localhost:8443");
        for loopback in ["http://localhost:8080", "http://127.0.0.1:8080"] {
            let config = Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("PUBLIC_URL", loopback),
            ]))
            .expect(loopback);
            assert_eq!(config.public_url, loopback);
        }
        for bad in [
            "broodvoorweldadigheid.nl",
            "https://broodvoorweldadigheid.nl/",
            "https://broodvoorweldadigheid.nl/shop",
            "https://user@host",
            "https://host:",
            "https://host:99999",
            "ftp://host",
            "http://broodvoorweldadigheid.nl",
            "http://localhost.example.nl",
            "http://10.0.0.5:8080",
        ] {
            assert_eq!(
                Config::from_lookup(lookup(&[
                    ("DATABASE_URL", "postgres://db/bakery"),
                    ("PUBLIC_URL", bad),
                ])),
                Err(ConfigError::InvalidPublicUrl(bad.to_string())),
                "{bad}"
            );
        }
    }

    #[test]
    fn debug_output_hides_the_database_url() {
        let config = Config::from_lookup(lookup(&[(
            "DATABASE_URL",
            "postgres://bakery:s3cret@db/bakery",
        )]))
        .expect("config");
        let debug = format!("{config:?}");
        assert!(!debug.contains("s3cret"), "{debug}");
        assert!(debug.contains("0.0.0.0:8080"), "{debug}");
    }

    #[test]
    fn invalid_bind_addr_is_an_error() {
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("BIND_ADDR", "localhost"),
                ("DATABASE_URL", "postgres://db/bakery"),
            ])),
            Err(ConfigError::InvalidBindAddr("localhost".to_string()))
        );
    }

    #[test]
    fn cookie_secure_can_be_turned_off_for_local_http() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("COOKIE_SECURE", "false"),
        ]))
        .expect("config");
        assert!(!config.cookie_secure);
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("COOKIE_SECURE", "nee"),
            ])),
            Err(ConfigError::InvalidCookieSecure("nee".to_string()))
        );
    }

    #[test]
    fn trusted_proxy_is_an_ip_address() {
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("TRUSTED_PROXY", "10.89.0.10"),
        ]))
        .expect("config");
        assert_eq!(
            config.trusted_proxy,
            Some("10.89.0.10".parse().expect("ip"))
        );
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("TRUSTED_PROXY", "caddy"),
            ])),
            Err(ConfigError::InvalidTrustedProxy("caddy".to_string()))
        );
    }

    #[test]
    fn contact_email_is_optional_and_must_be_an_address() {
        let none = Config::from_lookup(lookup(&[("DATABASE_URL", "postgres://db/bakery")]))
            .expect("config");
        assert_eq!(none.contact_email, None);
        let set = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("PUBLIC_URL", "https://localhost:8443"),
            ("BAKERY_CONTACT_EMAIL", "bakker@example.org"),
        ]))
        .expect("config");
        assert_eq!(set.contact_email.as_deref(), Some("bakker@example.org"));
        for bad in ["bakker", "bakker@example.org\r\nBcc: x@example.org"] {
            assert_eq!(
                Config::from_lookup(lookup(&[
                    ("DATABASE_URL", "postgres://db/bakery"),
                    ("BAKERY_CONTACT_EMAIL", bad),
                ])),
                Err(ConfigError::InvalidContactEmail(bad.to_string()))
            );
        }
    }

    #[test]
    fn gallery_is_off_unless_turned_on() {
        let on = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("GALLERY", "true"),
        ]))
        .expect("config");
        assert!(on.gallery);
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("GALLERY", "ja"),
            ])),
            Err(ConfigError::InvalidGallery("ja".to_string()))
        );
    }

    #[test]
    fn dev_staff_login_needs_a_loopback_bind_addr() {
        let local = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("BIND_ADDR", "127.0.0.1:8080"),
            ("DEV_STAFF_LOGIN", "true"),
        ]))
        .expect("config");
        assert!(local.dev_staff_login);
        assert!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("BIND_ADDR", "[::1]:8080"),
                ("DEV_STAFF_LOGIN", "true"),
            ]))
            .is_ok()
        );
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("DEV_STAFF_LOGIN", "true"),
            ])),
            Err(ConfigError::DevStaffLoginNotLocal(
                DEFAULT_BIND_ADDR.parse().expect("addr")
            ))
        );
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("BIND_ADDR", "127.0.0.1:8080"),
                ("DEV_STAFF_LOGIN", "ja"),
            ])),
            Err(ConfigError::InvalidDevStaffLogin("ja".to_string()))
        );
        assert_eq!(
            Config::from_lookup(lookup(&[
                ("DATABASE_URL", "postgres://db/bakery"),
                ("BIND_ADDR", "127.0.0.1:8080"),
                ("TRUSTED_PROXY", "127.0.0.1"),
                ("DEV_STAFF_LOGIN", "true"),
            ])),
            Err(ConfigError::DevStaffLoginBehindProxy)
        );
    }

    /// The server image sets no `BIND_ADDR` (so 0.0.0.0) and compose adds the proxy; dev
    /// login must not start there, whatever else is set.
    #[test]
    fn the_image_config_refuses_dev_login() {
        let image = [
            ("DATABASE_URL", "postgres://db/bakery"),
            ("TRUSTED_PROXY", "10.89.0.10"),
            ("DEV_STAFF_LOGIN", "true"),
        ];
        assert_eq!(
            Config::from_lookup(lookup(&image)),
            Err(ConfigError::DevStaffLoginNotLocal(
                DEFAULT_BIND_ADDR.parse().expect("addr")
            ))
        );
        let mut loopback = image.to_vec();
        loopback.push(("BIND_ADDR", "127.0.0.1:8080"));
        assert_eq!(
            Config::from_lookup(lookup(&loopback)),
            Err(ConfigError::DevStaffLoginBehindProxy)
        );
    }

    #[test]
    fn the_bootstrap_owner_is_an_email_address() {
        let none = Config::from_lookup(lookup(&[("DATABASE_URL", "postgres://db/bakery")]))
            .expect("config");
        assert_eq!(none.bootstrap_owner, BootstrapOwner::default());
        let config = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("BVW_BOOTSTRAP_OWNER_EMAIL", "eigenaar@example.org"),
        ]))
        .expect("config");
        assert_eq!(
            config.bootstrap_owner,
            BootstrapOwner {
                email: Some("eigenaar@example.org".to_string()),
            }
        );
    }

    #[test]
    fn public_url_is_an_origin_and_gives_the_host() {
        let config = Config::from_lookup(lookup(&[("DATABASE_URL", "postgres://db/bakery")]))
            .expect("config");
        assert_eq!(config.public_url, "https://broodvoorweldadigheid.nl");
        assert_eq!(config.public_host(), "broodvoorweldadigheid.nl");
        assert_eq!(config.mollie_api_key_file, None);
        let local = Config::from_lookup(lookup(&[
            ("DATABASE_URL", "postgres://db/bakery"),
            ("PUBLIC_URL", "https://localhost:8443"),
            ("MOLLIE_API_KEY_FILE", "/run/secrets/mollie"),
        ]))
        .expect("config");
        assert_eq!(local.public_host(), "localhost");
        assert_eq!(
            local.mollie_api_key_file,
            Some(PathBuf::from("/run/secrets/mollie"))
        );
        for bad in [
            "broodvoorweldadigheid.nl",
            "https://broodvoorweldadigheid.nl/",
            "https://broodvoorweldadigheid.nl/shop",
            "https://user@host",
            "https://host:",
            "https://host:99999",
            "ftp://host",
        ] {
            assert_eq!(
                Config::from_lookup(lookup(&[
                    ("DATABASE_URL", "postgres://db/bakery"),
                    ("PUBLIC_URL", bad),
                ])),
                Err(ConfigError::InvalidPublicUrl(bad.to_string())),
                "{bad}"
            );
        }
    }

    const LIVE: (&str, &str) = ("PUBLIC_URL", "https://broodvoorweldadigheid.nl");
    const DB: (&str, &str) = ("DATABASE_URL", "postgres://db/bakery");
    const LOCAL_URLS: [&str; 9] = [
        "https://localhost:8443",
        "http://127.0.0.1:8080",
        "https://shop.localhost:8443",
        "https://broodvoorweldadigheid.test",
        "https://10.0.0.18:8443",
        "https://172.16.4.2",
        "https://172.31.255.255:8443",
        "https://192.168.1.20:8443",
        "https://169.254.10.10",
    ];
    const LIVE_URLS: [&str; 7] = [
        "https://broodvoorweldadigheid.nl",
        "https://shop.example.org:8443",
        "https://notlocalhost",
        "https://localhost.example.nl",
        "https://test",
        "https://172.32.0.1",
        "https://8.8.8.8:8443",
    ];

    #[test]
    fn only_localhost_test_names_and_private_addresses_are_local() {
        for url in LOCAL_URLS {
            let config = Config::from_lookup(lookup(&[DB, ("PUBLIC_URL", url)])).expect(url);
            assert!(!config.is_live(), "{url}");
        }
        for url in LIVE_URLS {
            let config = Config::from_lookup(lookup(&[DB, ("PUBLIC_URL", url)])).expect(url);
            assert!(config.is_live(), "{url}");
        }
        assert!(
            Config::from_lookup(lookup(&[DB]))
                .expect("config")
                .is_live()
        );
    }

    #[test]
    fn a_live_site_refuses_mailpit_as_the_relay() {
        for host in ["mailpit", "Mailpit", " mailpit "] {
            for url in LIVE_URLS {
                assert_eq!(
                    Config::from_lookup(lookup(&[DB, ("PUBLIC_URL", url), ("SMTP_HOST", host)])),
                    Err(ConfigError::MailpitOnLiveSite(url.to_string())),
                    "{host} {url}"
                );
            }
        }
        assert_eq!(
            Config::from_lookup(lookup(&[DB, ("SMTP_HOST", "mailpit")])),
            Err(ConfigError::MailpitOnLiveSite(
                DEFAULT_PUBLIC_URL.to_string()
            ))
        );
        for url in LOCAL_URLS {
            assert!(
                Config::from_lookup(lookup(&[DB, ("PUBLIC_URL", url), ("SMTP_HOST", "mailpit")]))
                    .is_ok(),
                "{url}"
            );
        }
        for host in ["smtp.lettermint.co", "mailpit.example.nl", ""] {
            assert!(
                Config::from_lookup(lookup(&[DB, LIVE, ("SMTP_HOST", host)])).is_ok(),
                "{host}"
            );
        }
        assert!(Config::from_lookup(lookup(&[DB, LIVE])).is_ok());
    }

    #[test]
    fn a_live_site_refuses_the_placeholder_contact_address() {
        for address in [
            "bakkerij@example.org",
            "bakkerij@EXAMPLE.ORG",
            "bakkerij@mail.example.org",
            "bakkerij@example.com",
            "bakkerij@example.net",
        ] {
            assert_eq!(
                Config::from_lookup(lookup(&[DB, LIVE, ("BAKERY_CONTACT_EMAIL", address)])),
                Err(ConfigError::PlaceholderContactEmail {
                    address: address.to_string(),
                    public_url: LIVE.1.to_string(),
                }),
                "{address}"
            );
        }
        for url in LOCAL_URLS {
            let config = Config::from_lookup(lookup(&[
                DB,
                ("PUBLIC_URL", url),
                ("BAKERY_CONTACT_EMAIL", "bakkerij@example.org"),
            ]))
            .expect(url);
            assert_eq!(
                config.contact_email.as_deref(),
                Some("bakkerij@example.org")
            );
        }
        for address in [
            "winkel@broodvoorweldadigheid.test",
            "winkel@notexample.org",
            "winkel@example.org.test",
        ] {
            assert!(
                Config::from_lookup(lookup(&[DB, LIVE, ("BAKERY_CONTACT_EMAIL", address)])).is_ok(),
                "{address}"
            );
        }
    }

    #[test]
    fn a_live_site_refuses_a_mollie_test_key() {
        let live = Config::from_lookup(lookup(&[DB, LIVE])).expect("config");
        assert_eq!(
            live.check_mollie_mode(true),
            Err(ConfigError::MollieTestKeyOnLiveSite(LIVE.1.to_string()))
        );
        assert_eq!(live.check_mollie_mode(false), Ok(()));
        for url in LOCAL_URLS {
            let local = Config::from_lookup(lookup(&[DB, ("PUBLIC_URL", url)])).expect(url);
            assert_eq!(local.check_mollie_mode(true), Ok(()), "{url}");
            assert_eq!(local.check_mollie_mode(false), Ok(()), "{url}");
        }
    }

    #[test]
    fn a_live_site_refuses_to_start_without_a_mollie_key() {
        const KEY: (&str, &str) = ("MOLLIE_API_KEY_FILE", "/run/secrets/mollie_api_key");
        let check = |vars: &[(&str, &str)]| {
            Config::from_lookup(lookup(vars))
                .expect("config")
                .check_mollie_key_set()
        };
        assert_eq!(
            check(&[DB, LIVE]),
            Err(ConfigError::NoMollieKeyOnLiveSite(LIVE.1.to_string()))
        );
        assert_eq!(
            check(&[DB, LIVE, ("MOLLIE_API_KEY_FILE", "")]),
            Err(ConfigError::NoMollieKeyOnLiveSite(LIVE.1.to_string()))
        );
        assert_eq!(
            check(&[DB]),
            Err(ConfigError::NoMollieKeyOnLiveSite(
                DEFAULT_PUBLIC_URL.to_string()
            ))
        );
        assert_eq!(check(&[DB, LIVE, KEY]), Ok(()));
        for url in LOCAL_URLS {
            assert_eq!(check(&[DB, ("PUBLIC_URL", url)]), Ok(()), "{url}");
            assert_eq!(check(&[DB, ("PUBLIC_URL", url), KEY]), Ok(()), "{url}");
        }
    }
}
