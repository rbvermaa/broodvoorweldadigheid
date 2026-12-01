#![forbid(unsafe_code)]

pub mod customer;
pub mod identity;
pub mod login;
pub mod oidc;
pub mod passkey;
pub mod role;
pub mod staff;
pub mod staff_link;
mod token;
pub mod webauthn;

pub use identity::Identity;
pub use login::LoginId;
pub use role::{Permission, Role, UnknownRole};
pub use staff::{BootstrapOwner, NewStaff, StaffUser};
