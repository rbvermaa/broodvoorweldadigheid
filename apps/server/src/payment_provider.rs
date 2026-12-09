use std::sync::Arc;

use domain::{
    CreatedPayment, CreatedRefund, FeeCursor, FeePage, NewPayment, PaymentError, PaymentProvider,
    PaymentSnapshot, ProviderFuture, ProviderPaymentId, RefundRequest,
};
use payments::{ApiKey, MollieClient, MollieOptions, SetupError};

use crate::config::{Config, ConfigError};

/// Stands in when no Mollie key is configured, so the shop still shows drops.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unconfigured;

fn not_configured<'a, T: Send + 'a>() -> ProviderFuture<'a, T> {
    Box::pin(async {
        Err(PaymentError::NotConfigured(
            "MOLLIE_API_KEY_FILE is not set".to_string(),
        ))
    })
}

impl PaymentProvider for Unconfigured {
    fn create_payment<'a>(&'a self, _: &'a NewPayment) -> ProviderFuture<'a, CreatedPayment> {
        not_configured()
    }

    fn get_payment<'a>(&'a self, _: &'a ProviderPaymentId) -> ProviderFuture<'a, PaymentSnapshot> {
        not_configured()
    }

    fn refund<'a>(&'a self, _: &'a RefundRequest) -> ProviderFuture<'a, CreatedRefund> {
        not_configured()
    }

    fn list_payment_fees<'a>(&'a self, _: Option<&'a FeeCursor>) -> ProviderFuture<'a, FeePage> {
        not_configured()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// The Mollie client when `MOLLIE_API_KEY_FILE` is set, else [`Unconfigured`] on a local
/// site.
///
/// # Errors
/// [`ProviderError::Setup`] for an unreadable key, a bad base URL or missing root
/// certificates; [`ProviderError::Config`] for a live site without a key or with a `test_` key.
pub fn from_config(config: &Config) -> Result<Arc<dyn PaymentProvider>, ProviderError> {
    config.check_mollie_key_set()?;
    let Some(api_key_file) = &config.mollie_api_key_file else {
        tracing::warn!("MOLLIE_API_KEY_FILE is not set; checkout cannot take payments");
        return Ok(Arc::new(Unconfigured));
    };
    let api_key = ApiKey::from_file(api_key_file).map_err(SetupError::from)?;
    config.check_mollie_mode(api_key.is_test())?;
    let mut options = MollieOptions::default();
    if let Some(url) = &config.mollie_api_url {
        options.base_url.clone_from(url);
    }
    Ok(Arc::new(MollieClient::new(api_key, None, options)?))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn key_file(name: &str, key: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "bvw-payment-provider-{}-{name}",
            std::process::id()
        ));
        std::fs::write(&path, key).expect("write key");
        path
    }

    fn config(public_url: &str, key_file: Option<&PathBuf>) -> Config {
        Config::from_lookup(|key| match key {
            "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
            "PUBLIC_URL" => Some(public_url.to_owned()),
            "MOLLIE_API_KEY_FILE" => key_file.map(|path| path.display().to_string()),
            "MOLLIE_API_URL" => Some("http://127.0.0.1:9/v2/".to_owned()),
            _ => None,
        })
        .expect("config")
    }

    const LIVE: &str = "https://broodvoorweldadigheid.nl";

    #[test]
    fn a_live_site_refuses_a_test_key() {
        let path = key_file("live-test", "test_abc123\n");
        let error = from_config(&config(LIVE, Some(&path)))
            .err()
            .expect("refused");
        assert!(
            matches!(
                &error,
                ProviderError::Config(ConfigError::MollieTestKeyOnLiveSite(url)) if url == LIVE
            ),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "MOLLIE_API_KEY_FILE holds a test_ key, but PUBLIC_URL https://broodvoorweldadigheid.nl is not a local address; use the live_ key"
        );
    }

    #[test]
    fn a_live_site_takes_a_live_key_and_a_local_site_takes_both() {
        let live_key = key_file("live", "live_abc123\n");
        let test_key = key_file("test", "test_abc123\n");
        assert!(from_config(&config(LIVE, Some(&live_key))).is_ok());
        for local in [
            "https://localhost:8443",
            "https://192.168.1.20:8443",
            "https://broodvoorweldadigheid.test",
        ] {
            assert!(
                from_config(&config(local, Some(&test_key))).is_ok(),
                "{local}"
            );
            assert!(
                from_config(&config(local, Some(&live_key))).is_ok(),
                "{local}"
            );
        }
    }

    #[test]
    fn without_a_key_file_a_local_site_starts_without_payments_and_a_live_one_is_refused() {
        for local in [
            "https://localhost:8443",
            "https://broodvoorweldadigheid.test",
        ] {
            assert!(from_config(&config(local, None)).is_ok(), "{local}");
        }
        let error = from_config(&config(LIVE, None)).err().expect("refused");
        assert!(
            matches!(
                &error,
                ProviderError::Config(ConfigError::NoMollieKeyOnLiveSite(url)) if url == LIVE
            ),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "MOLLIE_API_KEY_FILE is not set, but PUBLIC_URL https://broodvoorweldadigheid.nl is not a local address; it must name a file holding the live_ key"
        );
    }

    #[test]
    fn a_bad_key_file_is_refused() {
        let missing = std::env::temp_dir().join("bvw-payment-provider-no-such-file");
        assert!(matches!(
            from_config(&config(LIVE, Some(&missing))),
            Err(ProviderError::Setup(SetupError::Secret(_)))
        ));
    }
}
