#![forbid(unsafe_code)]

mod clock;
#[cfg(feature = "email")]
mod email;
mod payments;
pub mod webauthn;
mod webauthn_keys;

pub use clock::FakeClock;
#[cfg(feature = "email")]
pub use email::FakeEmailSender;
pub use payments::FakePaymentProvider;
pub use webauthn::FakeAuthenticator;
