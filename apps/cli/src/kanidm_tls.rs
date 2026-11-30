//! Keeps Kanidm's self-signed TLS certificate valid. `kanidmd cert-generate` makes a CA
//! valid for 30 days and a server certificate valid for 5 days, and never renews either
//! (ADR 0010, "TLS certificate renewal").

use std::fmt;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine;
use jiff::{SignedDuration, Timestamp};

/// Renew the server certificate when it has less than this left; it lives 5 days.
pub const LEAF_MARGIN: SignedDuration = SignedDuration::from_hours(2 * 24);
/// Renew the CA when it has less than this left; it lives 30 days. Larger than the
/// certificate's 5 days, so a certificate never outlives the CA that signed it.
pub const CA_MARGIN: SignedDuration = SignedDuration::from_hours(7 * 24);
pub const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
pub const KANIDMD: &str = "kanidmd";

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const VERSION: u8 = 0xa0;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;

/// The files `kanidmd cert-generate` writes: `chain` and `key` from the configuration,
/// the rest next to `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KanidmTls {
    pub chain: PathBuf,
    pub key: PathBuf,
}

impl KanidmTls {
    fn dir(&self) -> &Path {
        self.key.parent().unwrap_or(Path::new("/"))
    }

    pub fn ca(&self) -> PathBuf {
        self.dir().join("ca.pem")
    }

    pub fn ca_key(&self) -> PathBuf {
        self.dir().join("cakey.pem")
    }

    pub fn cert(&self) -> PathBuf {
        self.dir().join("cert.pem")
    }

    /// Exists while kanidmd may still serve a certificate that was replaced on disk.
    pub fn reload_marker(&self) -> PathBuf {
        self.dir().join(".bvw-reload-due")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Missing,
    Unreadable,
    ValidUntil(Timestamp),
    OtherCa,
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("missing"),
            Self::Unreadable => f.write_str("unreadable"),
            Self::ValidUntil(end) => write!(f, "valid until {end}"),
            Self::OtherCa => f.write_str("signed by another CA"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renewal {
    Keep,
    Leaf(Reason),
    /// A new CA, and so also a new server certificate.
    Ca(Reason),
}

impl Renewal {
    /// Removed so that `kanidmd cert-generate`, which skips files that exist, writes them again.
    pub fn stale_files(&self, tls: &KanidmTls) -> Vec<PathBuf> {
        let leaf = [tls.chain.clone(), tls.key.clone(), tls.cert()];
        match self {
            Self::Keep => Vec::new(),
            Self::Leaf(_) => leaf.to_vec(),
            Self::Ca(_) => leaf.into_iter().chain([tls.ca(), tls.ca_key()]).collect(),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Keep => "Kanidm's TLS certificate is valid".to_string(),
            Self::Leaf(reason) => format!("renewing Kanidm's TLS certificate ({reason})"),
            Self::Ca(reason) => format!(
                "RENEWING KANIDM'S CA ({reason}) and its TLS certificate; the server must trust \
                 the new CA (BVW_KANIDM_CA_EXPORT)"
            ),
        }
    }
}

pub fn renewal(tls: &KanidmTls, now: Timestamp) -> Renewal {
    let ca = match first_certificate(&tls.ca()) {
        _ if !tls.ca_key().is_file() => return Renewal::Ca(Reason::Missing),
        Err(reason) => return Renewal::Ca(reason),
        Ok(ca) => ca,
    };
    match valid_until(&ca) {
        None => return Renewal::Ca(Reason::Unreadable),
        Some(end) if end.duration_since(now) < CA_MARGIN => {
            return Renewal::Ca(Reason::ValidUntil(end));
        }
        Some(_) => {}
    }
    if !tls.key.is_file() {
        return Renewal::Leaf(Reason::Missing);
    }
    let chain = match read_certificates(&tls.chain) {
        Ok(chain) => chain,
        Err(reason) => return Renewal::Leaf(reason),
    };
    match chain.first().map(|leaf| valid_until(leaf)) {
        Some(None) => return Renewal::Leaf(Reason::Unreadable),
        Some(Some(end)) if end.duration_since(now) < LEAF_MARGIN => {
            return Renewal::Leaf(Reason::ValidUntil(end));
        }
        _ => {}
    }
    if chain.len() < 2 || chain.last() != Some(&ca) {
        return Renewal::Leaf(Reason::OtherCa);
    }
    Renewal::Keep
}

/// Removes the stale files and runs `kanidmd cert-generate`.
///
/// # Errors
/// When a file cannot be removed or cert-generate fails.
pub fn renew(tls: &KanidmTls, renewal: Renewal, kanidmd: &str) -> Result<(), String> {
    remove_files(&renewal.stale_files(tls))?;
    run(kanidmd, &["cert-generate"])
}

/// # Errors
/// When a file exists but cannot be removed.
pub fn remove_files(paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot remove {}: {error}", path.display())),
        }
    }
    Ok(())
}

/// Copies the CA certificate to `target` (mode 0644) for the server's OIDC_CA_FILE, unless
/// it already holds the same bytes.
///
/// # Errors
/// When the CA cannot be read or the copy cannot be written.
pub fn export_ca(tls: &KanidmTls, target: &Path) -> Result<(), String> {
    let ca = tls.ca();
    let pem =
        std::fs::read(&ca).map_err(|error| format!("cannot read {}: {error}", ca.display()))?;
    if std::fs::read(target).is_ok_and(|current| current == pem) {
        return Ok(());
    }
    let file_name = target
        .file_name()
        .ok_or_else(|| format!("{} is not a file path", target.display()))?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(".tmp");
    let temp = target.with_file_name(temp_name);
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&temp)
        .and_then(|mut file| {
            file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            file.write_all(&pem)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temp, target));
    written.map_err(|error| {
        format!(
            "cannot write {}: {error}. If its directory belongs to root, the volume was first \
             mounted by another container: stop the stack and remove the kanidm_ca volume",
            target.display()
        )
    })
}

/// Started by `entrypoint kanidm` next to kanidmd: checks every hour and renews before
/// expiry. `kanidmd scripting reload` makes the running server read the new files.
pub fn renew_forever(tls: &KanidmTls, export: Option<&Path>) -> ! {
    loop {
        std::thread::sleep(CHECK_EVERY);
        if let Err(error) = renew_once(tls, export, Timestamp::now(), KANIDMD) {
            eprintln!("kanidm-renew: {error}; trying again in an hour");
        }
    }
}

/// One check: renew if due, copy the CA (every time, so a failed copy is retried), and
/// reload kanidmd while the reload marker exists. The marker is written before renewing
/// and removed after a reload, so a failure is retried by any later check.
///
/// # Errors
/// When renewing, copying or reloading fails.
pub fn renew_once(
    tls: &KanidmTls,
    export: Option<&Path>,
    now: Timestamp,
    kanidmd: &str,
) -> Result<(), String> {
    let renewal = renewal(tls, now);
    let marker = tls.reload_marker();
    if renewal != Renewal::Keep {
        eprintln!("kanidm-renew: {}", renewal.describe());
        std::fs::write(&marker, "")
            .map_err(|error| format!("cannot write {}: {error}", marker.display()))?;
        renew(tls, renewal, kanidmd)?;
    }
    if let Some(target) = export {
        export_ca(tls, target)?;
    }
    if marker.exists() {
        reload(kanidmd)?;
        remove_files(std::slice::from_ref(&marker))?;
        eprintln!("kanidm-renew: kanidmd uses the new certificate");
    }
    Ok(())
}

/// `kanidmd scripting reload` exits 0 even when it fails; only its JSON output tells.
fn reload(kanidmd: &str) -> Result<(), String> {
    let output = Command::new(kanidmd)
        .args(["scripting", "reload"])
        .output()
        .map_err(|error| format!("cannot run {kanidmd}: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && reload_ok(&stdout) {
        Ok(())
    } else {
        Err(format!(
            "kanidmd scripting reload failed ({}): {}",
            output.status,
            stdout.trim()
        ))
    }
}

pub fn reload_ok(stdout: &str) -> bool {
    stdout.lines().any(|line| {
        serde_json::from_str::<serde_json::Value>(line)
            .is_ok_and(|value| value.get("status").and_then(|s| s.as_str()) == Some("ok"))
    })
}

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    match Command::new(program).args(args).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{program} {} failed: {status}", args.join(" "))),
        Err(error) => Err(format!("cannot run {program}: {error}")),
    }
}

fn first_certificate(path: &Path) -> Result<Vec<u8>, Reason> {
    read_certificates(path)?
        .into_iter()
        .next()
        .ok_or(Reason::Unreadable)
}

fn read_certificates(path: &Path) -> Result<Vec<Vec<u8>>, Reason> {
    let pem = match std::fs::read_to_string(path) {
        Ok(pem) => pem,
        Err(error) if error.kind() == ErrorKind::NotFound => return Err(Reason::Missing),
        Err(_) => return Err(Reason::Unreadable),
    };
    let certs = pem_certificates(&pem).ok_or(Reason::Unreadable)?;
    if certs.is_empty() {
        return Err(Reason::Unreadable);
    }
    Ok(certs)
}

/// The DER of every CERTIFICATE block, in order; `None` if a block is not valid base64.
pub fn pem_certificates(pem: &str) -> Option<Vec<Vec<u8>>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut certs = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let body = &rest[start + BEGIN.len()..];
        let end = body.find(END)?;
        let base64: String = body[..end]
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        certs.push(
            base64::engine::general_purpose::STANDARD
                .decode(base64)
                .ok()?,
        );
        rest = &body[end + END.len()..];
    }
    Some(certs)
}

/// The notAfter of an X.509 certificate in DER.
pub fn valid_until(der: &[u8]) -> Option<Timestamp> {
    let (cert, _) = expect(der, SEQUENCE)?;
    let (tbs, _) = expect(cert, SEQUENCE)?;
    let mut rest = tbs;
    if let Some((VERSION, _, after)) = tlv(rest) {
        rest = after;
    }
    for tag in [INTEGER, SEQUENCE, SEQUENCE] {
        rest = expect(rest, tag)?.1;
    }
    let (validity, _) = expect(rest, SEQUENCE)?;
    let (_, _, after_not_before) = tlv(validity)?;
    let (tag, not_after, _) = tlv(after_not_before)?;
    asn1_time(tag, not_after)
}

fn expect(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    match tlv(input)? {
        (found, content, rest) if found == tag => Some((content, rest)),
        _ => None,
    }
}

/// One DER tag-length-value: (tag, content, what follows).
fn tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 || rest.len() < count {
            return None;
        }
        let (bytes, rest) = rest.split_at(count);
        let len = bytes
            .iter()
            .fold(0usize, |len, &byte| (len << 8) | usize::from(byte));
        (len, rest)
    };
    if rest.len() < len {
        return None;
    }
    let (content, rest) = rest.split_at(len);
    Some((tag, content, rest))
}

/// UTCTime `YYMMDDHHMMSSZ` (RFC 5280: years 50–99 are 19xx) or GeneralizedTime
/// `YYYYMMDDHHMMSSZ`.
fn asn1_time(tag: u8, value: &[u8]) -> Option<Timestamp> {
    let digits = std::str::from_utf8(value).ok()?.strip_suffix('Z')?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match (tag, digits.len()) {
        (UTC_TIME, 12) => {
            let short: i16 = digits[..2].parse().ok()?;
            (
                if short < 50 {
                    2000 + short
                } else {
                    1900 + short
                },
                &digits[2..],
            )
        }
        (GENERALIZED_TIME, 14) => (digits[..4].parse().ok()?, &digits[4..]),
        _ => return None,
    };
    let field = |at: usize| rest[at..at + 2].parse::<i8>().ok();
    let datetime = jiff::civil::DateTime::new(
        year,
        field(0)?,
        field(2)?,
        field(4)?,
        field(6)?,
        field(8)?,
        0,
    )
    .ok()?;
    jiff::tz::TimeZone::UTC.to_timestamp(datetime).ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::fs;

    /// A real certificate (from apps/server/src/oidc_http.rs): notAfter 2126-10-31 06:32:06 UTC
    /// as GeneralizedTime.
    const REAL_CERT: &str = "\
-----BEGIN CERTIFICATE-----
MIICqjCCAZICCQDV98p0nDIKnjANBgkqhkiG9w0BAQsFADAWMRQwEgYDVQQDDAti
dncgdGVzdCBDQTAgFw0yNjExMjQwNjMyMDZaGA8yMTI2MTAzMTA2MzIwNlowFjEU
MBIGA1UEAwwLYnZ3IHRlc3QgQ0EwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEK
AoIBAQC5iYsb/B88XGGKWnaEADbIcjcUkFATvVeklXcZYTx6iCt/SQoECO3iy/tp
IyeUjjeCqP/Xug9PlIe9XQW5xjBTJVoG7N100VsTymcFV0UWq0eVQk0mBkJ7fPrV
NPsEGMX5zqYM5i7wPMiem8qMYZd2fBUsVbI4hbxvAJZn357C9EarZeTqmTkOjXvF
ubwKFTe4S8AT+OJXxRBThq8KD1xGZlRUiiKqtwyfvk4Wl622Vp/RjBtLDVlknLdP
eOiYX5bF3ATS2SHw7Wt+dLC8tDA4KudTfaIzdDhNmZi8NESvHuj8g/F/Kygz4bQ1
D+fB0+RZtx51e8FZtTMvA3X0r5tTAgMBAAEwDQYJKoZIhvcNAQELBQADggEBAFIQ
GYpStXcIeaE4gWxS/b+4b0kwHYl4x0ntk4+5DvsQz2tXV6+6+4sTqgqEVx6OfYWG
bPAZQlov/jDHyRaS+1T/XlGJKg6Lua7rbdVR7UtR6UdCQFPUzd5OR/sy4aXtngoO
Eb7UUGpVrn9CccggBE9lQH5k3Q5oBRth2qOd9a9QVFR0NR4upImd3gKw/hPdbcml
jT7A6i+pLTFJtbuSjCbwV8F4oyVi1yma0Lr3SMb94pB5qCddBpv/nYNqz4B/QoOv
ljDxHtekSzEUyfGvB0pA4/AP0XwDD7WVQ9cJMYUudWiX+jNgPv4sdb82VF4AcjOu
udpcPAPQEx5DIy3YTpQ=
-----END CERTIFICATE-----
";

    fn der(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            out.push(u8::try_from(len).expect("short length"));
        } else {
            let bytes = u32::try_from(len).expect("length").to_be_bytes();
            let skip = bytes.iter().take_while(|&&byte| byte == 0).count();
            out.push(0x80 | u8::try_from(4 - skip).expect("count"));
            out.extend_from_slice(&bytes[skip..]);
        }
        out.extend_from_slice(content);
        out
    }

    fn utc_time(at: Timestamp) -> Vec<u8> {
        der(
            UTC_TIME,
            at.strftime("%y%m%d%H%M%SZ").to_string().as_bytes(),
        )
    }

    /// A certificate-shaped DER with the given serial and validity. The signature is not
    /// real: the entrypoint only reads the dates, and kanidmd replaces what it renews.
    pub fn certificate(serial: u8, not_after: Timestamp) -> Vec<u8> {
        let algorithm = der(
            SEQUENCE,
            &der(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03]),
        );
        let name = der(SEQUENCE, &der(0x31, &der(SEQUENCE, &[])));
        let validity = der(
            SEQUENCE,
            &[utc_time(Timestamp::UNIX_EPOCH), utc_time(not_after)].concat(),
        );
        let tbs = der(
            SEQUENCE,
            &[
                der(VERSION, &der(INTEGER, &[2])),
                der(INTEGER, &[serial]),
                algorithm.clone(),
                name.clone(),
                validity,
                name,
                der(SEQUENCE, &[algorithm.clone(), der(0x03, &[0; 98])].concat()),
            ]
            .concat(),
        );
        der(
            SEQUENCE,
            &[tbs, algorithm, der(0x03, &[0, 1, 2, 3])].concat(),
        )
    }

    pub fn pem(certs: &[Vec<u8>]) -> String {
        certs
            .iter()
            .map(|cert| {
                let base64 = base64::engine::general_purpose::STANDARD.encode(cert);
                let lines: Vec<&str> = base64
                    .as_bytes()
                    .chunks(64)
                    .map(|line| std::str::from_utf8(line).expect("ascii"))
                    .collect();
                format!(
                    "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
                    lines.join("\n")
                )
            })
            .collect()
    }

    fn at(text: &str) -> Timestamp {
        text.parse().expect("timestamp")
    }

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("cli-kanidm-tls-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn tls(&self) -> KanidmTls {
            KanidmTls {
                chain: self.0.join("chain.pem"),
                key: self.0.join("key.pem"),
            }
        }

        /// What `kanidmd cert-generate` leaves: CA, key, and a chain of leaf then CA.
        fn generated(&self, ca_until: Timestamp, leaf_until: Timestamp) -> KanidmTls {
            let tls = self.tls();
            let ca = certificate(1, ca_until);
            fs::write(tls.ca(), pem(std::slice::from_ref(&ca))).expect("write ca");
            fs::write(tls.ca_key(), "key").expect("write ca key");
            fs::write(&tls.key, "key").expect("write key");
            fs::write(tls.cert(), pem(&[certificate(2, leaf_until)])).expect("write cert");
            fs::write(&tls.chain, pem(&[certificate(2, leaf_until), ca])).expect("write chain");
            tls
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const NOW: &str = "2026-11-30T12:00:00Z";
    const CA_UNTIL: &str = "2026-12-24T10:00:00Z";

    #[test]
    fn reads_not_after_from_a_real_certificate() {
        let certs = pem_certificates(REAL_CERT).expect("pem");
        assert_eq!(certs.len(), 1);
        assert_eq!(valid_until(&certs[0]), Some(at("2126-10-31T06:32:06Z")));
    }

    #[test]
    fn reads_utc_time_and_long_lengths() {
        let cert = certificate(7, at("2026-12-05T08:09:10Z"));
        assert!(cert.len() > 0x80);
        assert_eq!(valid_until(&cert), Some(at("2026-12-05T08:09:10Z")));
        let old = certificate(7, at("1999-12-31T23:59:59Z"));
        assert_eq!(valid_until(&old), Some(at("1999-12-31T23:59:59Z")));
    }

    #[test]
    fn refuses_what_is_not_a_certificate() {
        assert_eq!(valid_until(b""), None);
        assert_eq!(valid_until(b"x"), None);
        let cert = certificate(7, at("2026-12-05T08:09:10Z"));
        assert_eq!(valid_until(&cert[..cert.len() - 1]), None);
        assert_eq!(asn1_time(UTC_TIME, b"2612050809Z"), None);
        assert_eq!(asn1_time(UTC_TIME, b"261305080910Z"), None);
        assert_eq!(asn1_time(GENERALIZED_TIME, b"261205080910Z"), None);
        assert_eq!(
            pem_certificates("-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----"),
            None
        );
        assert_eq!(pem_certificates("no pem"), Some(vec![]));
    }

    const NO_KANIDMD: &str = "/nonexistent/kanidmd";

    #[test]
    fn a_check_with_nothing_due_still_copies_the_ca() {
        let dir = Dir::new("once-keep");
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        let target = dir.0.join("export.pem");
        renew_once(&tls, Some(&target), at(NOW), NO_KANIDMD).expect("check");
        assert!(!tls.reload_marker().exists());
        assert_eq!(fs::read(&target).ok(), fs::read(tls.ca()).ok());
    }

    #[test]
    fn a_failed_renewal_or_reload_leaves_the_reload_due() {
        let dir = Dir::new("once-fail");
        let tls = dir.generated(at(CA_UNTIL), at("2026-11-29T10:00:00Z"));
        let error = renew_once(&tls, None, at(NOW), NO_KANIDMD).expect_err("no kanidmd");
        assert!(error.contains(NO_KANIDMD), "{error}");
        assert!(tls.reload_marker().exists());
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        let error = renew_once(&tls, None, at(NOW), NO_KANIDMD).expect_err("no kanidmd");
        assert!(error.contains(NO_KANIDMD), "{error}");
        assert!(tls.reload_marker().exists());
    }

    #[test]
    fn reload_needs_an_ok_status() {
        assert!(reload_ok("{\"status\":\"ok\"}\n"));
        assert!(reload_ok("starting\n{\"status\":\"ok\"}"));
        assert!(!reload_ok(
            "{\"status\":\"error\",\"reason\":\"No such file\",\"message\":\"Unable to connect to socket path.\"}"
        ));
        assert!(!reload_ok(""));
        assert!(!reload_ok("status ok"));
    }

    #[test]
    fn keeps_a_valid_certificate_and_ca() {
        let dir = Dir::new("valid");
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Keep);
        assert!(Renewal::Keep.stale_files(&tls).is_empty());
    }

    #[test]
    fn renews_an_expired_certificate_and_keeps_the_ca() {
        let dir = Dir::new("expired");
        let until = at("2026-11-29T10:00:00Z");
        let tls = dir.generated(at(CA_UNTIL), until);
        let plan = renewal(&tls, at(NOW));
        assert_eq!(plan, Renewal::Leaf(Reason::ValidUntil(until)));
        assert_eq!(
            plan.stale_files(&tls),
            vec![tls.chain.clone(), tls.key.clone(), tls.cert()]
        );
    }

    #[test]
    fn renews_a_certificate_two_days_before_expiry() {
        let dir = Dir::new("near");
        let until = at("2026-12-02T11:59:59Z");
        let tls = dir.generated(at(CA_UNTIL), until);
        assert_eq!(
            renewal(&tls, at(NOW)),
            Renewal::Leaf(Reason::ValidUntil(until))
        );
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-02T12:00:00Z"));
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Keep);
    }

    #[test]
    fn renews_a_missing_or_unreadable_certificate() {
        let dir = Dir::new("missing");
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        fs::remove_file(&tls.key).expect("remove key");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Leaf(Reason::Missing));
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        fs::remove_file(&tls.chain).expect("remove chain");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Leaf(Reason::Missing));
        fs::write(&tls.chain, "x").expect("write chain");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Leaf(Reason::Unreadable));
    }

    #[test]
    fn renews_a_certificate_from_another_ca() {
        let dir = Dir::new("other-ca");
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        let leaf = certificate(2, at("2026-12-05T10:00:00Z"));
        fs::write(
            &tls.chain,
            pem(&[leaf.clone(), certificate(9, at(CA_UNTIL))]),
        )
        .expect("write chain");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Leaf(Reason::OtherCa));
        fs::write(&tls.chain, pem(&[leaf])).expect("write chain");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Leaf(Reason::OtherCa));
    }

    #[test]
    fn renews_the_ca_a_week_before_expiry() {
        let dir = Dir::new("ca-near");
        let ca_until = at("2026-12-07T11:59:59Z");
        let tls = dir.generated(ca_until, at("2026-12-05T10:00:00Z"));
        let plan = renewal(&tls, at(NOW));
        assert_eq!(plan, Renewal::Ca(Reason::ValidUntil(ca_until)));
        assert_eq!(
            plan.stale_files(&tls),
            vec![
                tls.chain.clone(),
                tls.key.clone(),
                tls.cert(),
                tls.ca(),
                tls.ca_key()
            ]
        );
        assert!(plan.describe().contains("RENEWING KANIDM'S CA"));
        let tls = dir.generated(at("2026-12-07T12:00:00Z"), at("2026-12-05T10:00:00Z"));
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Keep);
    }

    #[test]
    fn makes_a_ca_when_it_is_missing_or_unreadable() {
        let dir = Dir::new("ca-missing");
        let tls = dir.tls();
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Ca(Reason::Missing));
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        fs::remove_file(tls.ca_key()).expect("remove ca key");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Ca(Reason::Missing));
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        fs::write(tls.ca(), "x").expect("write ca");
        assert_eq!(renewal(&tls, at(NOW)), Renewal::Ca(Reason::Unreadable));
    }

    #[test]
    fn removes_stale_files_that_exist() {
        let dir = Dir::new("remove");
        let tls = dir.generated(at(CA_UNTIL), at("2026-11-29T10:00:00Z"));
        fs::remove_file(tls.cert()).expect("remove cert");
        remove_files(&Renewal::Leaf(Reason::Missing).stale_files(&tls)).expect("remove");
        assert!(!tls.chain.exists() && !tls.key.exists());
        assert!(tls.ca().is_file() && tls.ca_key().is_file());
    }

    #[test]
    fn exports_the_ca_readable_for_the_server() {
        let dir = Dir::new("export");
        let tls = dir.generated(at(CA_UNTIL), at("2026-12-05T10:00:00Z"));
        let target = dir.0.join("export.pem");
        export_ca(&tls, &target).expect("export");
        assert_eq!(fs::read(&target).ok(), fs::read(tls.ca()).ok());
        let mode = fs::metadata(&target)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o644);
        fs::write(tls.ca(), pem(&[certificate(3, at(CA_UNTIL))])).expect("write ca");
        export_ca(&tls, &target).expect("export again");
        assert_eq!(fs::read(&target).ok(), fs::read(tls.ca()).ok());
        assert!(!dir.0.join(".export.pem.tmp").exists());
        assert!(export_ca(&tls, &dir.0.join("no-such-dir/ca.pem")).is_err());
    }
}
