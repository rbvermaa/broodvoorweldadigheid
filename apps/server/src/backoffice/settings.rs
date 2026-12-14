//! Company settings for the owner: the switch for the public donation page (F11d) and the
//! address printed on labels (F18, F18a), the margin that counts as healthy (F16a) and who
//! reads recipe photos unless the baker picks another (F20), and the switch for the shop's own
//! drop alerts with the link to the newsletter (F9a, ADR 0065), and the texts a model is
//! asked with for an Instagram post (ADR 0066).
//! Each field saves on its own (ADR 0056).

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use catalog::company::{self, InstagramText, MAX_ADDRESS_CHARS, MarginThreshold, NewsletterUrl};
use domain::{AiProvider, DoughLoss, DoughTarget, Friction};
use sqlx::PgConnection;
use tower_sessions::Session;

use super::form::{Errors, Fields};
use super::{
    Outcome, Rejection, Step, fail, is_htmx, layout, not_found, redirect, require, t, t_with,
};
use crate::components::SelectOption;
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page))
        .route("/staff/settings/veld/{field}", post(save_field))
}

pub const PATH: &str = "/staff/settings";

/// One field of the settings page, with its own form and route (ADR 0056).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    PublicDonations,
    Address,
    Kvk,
    Margin,
    DoughLoss,
    DoughTarget,
    Friction,
    ImportProvider,
    DropAlerts,
    PickupChanges,
    Waitlist,
    NewsletterUrl,
    Instagram(InstagramText),
}

impl Field {
    const ALL: [Self; 15] = [
        Self::PublicDonations,
        Self::Address,
        Self::Kvk,
        Self::Margin,
        Self::DoughLoss,
        Self::DoughTarget,
        Self::Friction,
        Self::ImportProvider,
        Self::DropAlerts,
        Self::PickupChanges,
        Self::Waitlist,
        Self::NewsletterUrl,
        Self::Instagram(InstagramText::Instructions),
        Self::Instagram(InstagramText::Style),
        Self::Instagram(InstagramText::Examples),
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::PublicDonations => "public_donations",
            Self::Address => "address",
            Self::Kvk => "kvk",
            Self::Margin => "margin_threshold",
            Self::DoughLoss => "dough_loss",
            Self::DoughTarget => "dough_target",
            Self::Friction => "mixing_friction",
            Self::ImportProvider => "import_provider",
            Self::DropAlerts => "drop_alerts",
            Self::PickupChanges => "pickup_changes",
            Self::Waitlist => "waitlist_enabled",
            Self::NewsletterUrl => "newsletter_url",
            Self::Instagram(InstagramText::Instructions) => "instagram_instructions",
            Self::Instagram(InstagramText::Style) => "instagram_style",
            Self::Instagram(InstagramText::Examples) => "instagram_examples",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::PublicDonations => "settings-public-donations",
            Self::Address => "settings-address",
            Self::Kvk => "settings-kvk",
            Self::Margin => "settings-margin",
            Self::DoughLoss => "settings-dough-loss",
            Self::DoughTarget => "settings-dough-target",
            Self::Friction => "settings-friction",
            Self::ImportProvider => "settings-import-provider",
            Self::DropAlerts => "settings-drop-alerts",
            Self::PickupChanges => "settings-pickup-changes",
            Self::Waitlist => "settings-waitlist",
            Self::NewsletterUrl => "settings-newsletter-url",
            Self::Instagram(InstagramText::Instructions) => "settings-instagram-instructions",
            Self::Instagram(InstagramText::Style) => "settings-instagram-style",
            Self::Instagram(InstagramText::Examples) => "settings-instagram-examples",
        }
    }
}

/// What the field macros in templates/staff/settings_fields.html read: the settings as
/// stored, or a field as typed.
pub struct FieldsView {
    path: &'static str,
    pub public_donations: bool,
    pub address: String,
    pub kvk: String,
    pub margin: String,
    pub dough_loss: String,
    pub dough_target: String,
    pub mixing_friction: String,
    pub import_provider: AiProvider,
    pub drop_alerts: bool,
    pub pickup_changes: bool,
    pub waitlist_enabled: bool,
    pub newsletter_url: String,
    /// The built-in text where the owner wrote none.
    pub instagram_instructions: String,
    pub instagram_style: String,
    pub instagram_examples: String,
    /// The providers set up on this server; the others show as not set up.
    set_up: Vec<AiProvider>,
    pub errors: Errors,
}

impl FieldsView {
    async fn stored(state: &AppState, conn: &mut PgConnection) -> Step<Self> {
        let contact = company::contact(conn).await.map_err(|e| fail(state, &e))?;
        let instagram = company::instagram_texts(conn)
            .await
            .map_err(|e| fail(state, &e))?;
        Ok(Self {
            path: PATH,
            instagram_instructions: instagram.instructions,
            instagram_style: instagram.style,
            instagram_examples: instagram.examples,
            public_donations: company::public_donations(conn)
                .await
                .map_err(|e| fail(state, &e))?,
            address: contact.address.unwrap_or_default(),
            kvk: contact.kvk.unwrap_or_default(),
            pickup_changes: company::pickup_changes(conn)
                .await
                .map_err(|e| fail(state, &e))?,
            waitlist_enabled: company::waitlist_enabled(conn)
                .await
                .map_err(|e| fail(state, &e))?,
            margin: company::margin_threshold(conn)
                .await
                .map_err(|e| fail(state, &e))?
                .percent()
                .to_string(),
            dough_loss: company::dough_loss(conn)
                .await
                .map_err(|e| fail(state, &e))?
                .to_string(),
            dough_target: company::dough_target(conn)
                .await
                .map_err(|e| fail(state, &e))?
                .to_string(),
            mixing_friction: company::mixing_friction(conn)
                .await
                .map_err(|e| fail(state, &e))?
                .to_string(),
            import_provider: company::import_provider(conn)
                .await
                .map_err(|e| fail(state, &e))?,
            drop_alerts: company::drop_alerts(conn)
                .await
                .map_err(|e| fail(state, &e))?,
            newsletter_url: company::newsletter_url(conn)
                .await
                .map_err(|e| fail(state, &e))?
                .unwrap_or_default(),
            set_up: set_up(state),
            errors: Errors::default(),
        })
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }

    /// Every provider, the ones not set up marked: the import page offers only the others.
    pub fn import_providers(&self, layout: &Layout<'_>) -> askama::Result<Vec<SelectOption>> {
        AiProvider::ALL
            .into_iter()
            .map(|provider| {
                Ok(SelectOption {
                    value: provider.slug().to_owned(),
                    label: if self.set_up.contains(&provider) {
                        layout.t(provider_label(provider))?
                    } else {
                        format!(
                            "{} {}",
                            layout.t(provider_label(provider))?,
                            layout.t("settings-import-provider-not-set-up")?
                        )
                    },
                    selected: provider == self.import_provider,
                })
            })
            .collect()
    }
}

#[cfg(feature = "ai")]
fn set_up(state: &AppState) -> Vec<AiProvider> {
    state
        .ai
        .as_deref()
        .map(|reader| {
            reader
                .configured()
                .into_iter()
                .map(|c| c.provider)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(not(feature = "ai"))]
fn set_up(_: &AppState) -> Vec<AiProvider> {
    Vec::new()
}

pub(super) const fn provider_label(provider: AiProvider) -> &'static str {
    match provider {
        AiProvider::Local => "settings-import-provider-local",
        AiProvider::Local2 => "settings-import-provider-local2",
        AiProvider::Claude => "settings-import-provider-claude",
        AiProvider::Gemini => "settings-import-provider-gemini",
    }
}

#[derive(Template)]
#[template(path = "staff/settings.html")]
struct SettingsPage<'a> {
    layout: Layout<'a>,
    v: FieldsView,
}

/// One field after a save: the field; after a refusal the field as typed with its error
/// and a toast.
#[derive(Template)]
#[template(path = "staff/settings_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    toast: String,
    toast_id: String,
    toast_href: String,
}

async fn render(state: &AppState, session: &Session, status: StatusCode, v: FieldsView) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &SettingsPage {
            layout: layout(state, session).await?,
            v,
        },
    ))
}

pub async fn page(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    let run = async {
        require(&state, &staff, Permission::Settings)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let v = FieldsView::stored(&state, &mut conn).await?;
        drop(conn);
        render(&state, &session, StatusCode::OK, v).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The shop pages of this server show a change at once.
fn remember_alerts(state: &AppState, v: &FieldsView) {
    state.drop_alerts.remember(crate::alerts::Shown {
        on: v.drop_alerts,
        newsletter: v.newsletter_url.clone(),
    });
}

/// Stores `field` from `fields` and puts what the field shows into `v`; a refusal goes
/// into `v.errors`.
async fn store(
    state: &AppState,
    staff: &Staff,
    conn: &mut PgConnection,
    field: Field,
    fields: &Fields,
    v: &mut FieldsView,
) -> Step<()> {
    match field {
        Field::PublicDonations => {
            let on = fields.checked("public_donations");
            company::set_public_donations(conn, on)
                .await
                .map_err(|e| fail(state, &e))?;
            state.public_donations.remember(on);
            tracing::info!(
                staff = staff.0.id.get(),
                on,
                "public donation page switched"
            );
            v.public_donations = on;
        }
        Field::Address => {
            let typed = fields.raw("address");
            let address = typed.trim();
            if address.chars().count() > MAX_ADDRESS_CHARS {
                v.errors.add(
                    "address",
                    t_with(
                        state,
                        "settings-address-too-long",
                        &[("max", MAX_ADDRESS_CHARS.to_string())],
                    ),
                );
            } else {
                company::set_address(conn, address)
                    .await
                    .map_err(|e| fail(state, &e))?;
                tracing::info!(staff = staff.0.id.get(), "company address saved");
            }
            typed.clone_into(&mut v.address);
        }
        Field::Kvk => {
            let value = fields.raw("kvk").trim();
            match company::set_kvk(conn, value).await {
                Ok(()) => tracing::info!(staff = staff.0.id.get(), "company KvK saved"),
                Err(catalog::Error::Invalid(_)) => {
                    v.errors.add("kvk", t(state, "settings-kvk-invalid"))
                }
                Err(e) => return Err(fail(state, &e).into()),
            }
            value.clone_into(&mut v.kvk);
        }
        Field::Margin => {
            let typed = fields.raw("margin_threshold");
            match typed
                .trim()
                .parse::<i64>()
                .ok()
                .and_then(MarginThreshold::new)
            {
                Some(threshold) => {
                    company::set_margin_threshold(conn, threshold)
                        .await
                        .map_err(|e| fail(state, &e))?;
                    tracing::info!(
                        staff = staff.0.id.get(),
                        percent = threshold.percent(),
                        "margin threshold saved"
                    );
                    v.margin = threshold.percent().to_string();
                }
                None => {
                    v.errors
                        .add("margin_threshold", t(state, "settings-margin-error"));
                    typed.clone_into(&mut v.margin);
                }
            }
        }
        Field::DoughLoss => {
            let typed = fields.raw("dough_loss");
            match DoughLoss::parse(typed) {
                Some(loss) => {
                    company::set_dough_loss(conn, loss)
                        .await
                        .map_err(|e| fail(state, &e))?;
                    tracing::info!(
                        staff = staff.0.id.get(),
                        thousandths = loss.thousandths(),
                        "dough loss saved"
                    );
                    v.dough_loss = loss.to_string();
                }
                None => {
                    v.errors
                        .add("dough_loss", t(state, "settings-dough-loss-error"));
                    typed.clone_into(&mut v.dough_loss);
                }
            }
        }
        Field::DoughTarget => {
            let typed = fields.raw("dough_target");
            match DoughTarget::parse(typed) {
                Some(target) => {
                    company::set_dough_target(conn, target)
                        .await
                        .map_err(|e| fail(state, &e))?;
                    tracing::info!(
                        staff = staff.0.id.get(),
                        tenths = target.tenths(),
                        "dough target saved"
                    );
                    v.dough_target = target.to_string();
                }
                None => {
                    v.errors
                        .add("dough_target", t(state, "settings-dough-target-error"));
                    typed.clone_into(&mut v.dough_target);
                }
            }
        }
        Field::Friction => {
            let typed = fields.raw("mixing_friction");
            match Friction::parse(typed) {
                Some(friction) => {
                    company::set_mixing_friction(conn, friction)
                        .await
                        .map_err(|e| fail(state, &e))?;
                    tracing::info!(
                        staff = staff.0.id.get(),
                        tenths = friction.tenths(),
                        "mixing friction saved"
                    );
                    v.mixing_friction = friction.to_string();
                }
                None => {
                    v.errors
                        .add("mixing_friction", t(state, "settings-friction-error"));
                    typed.clone_into(&mut v.mixing_friction);
                }
            }
        }
        Field::ImportProvider => {
            match AiProvider::from_slug(fields.raw("import_provider").trim()) {
                Ok(provider) => {
                    company::set_import_provider(conn, provider)
                        .await
                        .map_err(|e| fail(state, &e))?;
                    tracing::info!(
                        staff = staff.0.id.get(),
                        provider = provider.slug(),
                        "recipe import provider saved"
                    );
                    v.import_provider = provider;
                }
                Err(_) => v.errors.add(
                    "import_provider",
                    t(state, "settings-import-provider-error"),
                ),
            }
        }
        Field::PickupChanges => {
            let on = fields.checked("pickup_changes");
            company::set_pickup_changes(conn, on)
                .await
                .map_err(|e| fail(state, &e))?;
            v.pickup_changes = on;
        }
        Field::Waitlist => {
            let on = fields.checked("waitlist_enabled");
            company::set_waitlist_enabled(conn, on)
                .await
                .map_err(|e| fail(state, &e))?;
            v.waitlist_enabled = on;
        }
        Field::DropAlerts => {
            let on = fields.checked("drop_alerts");
            jobs::drop_alerts::switch(conn, state.clock.as_ref(), on)
                .await
                .map_err(|e| fail(state, &e))?;
            tracing::info!(staff = staff.0.id.get(), on, "drop alerts switched");
            v.drop_alerts = on;
            remember_alerts(state, v);
        }
        Field::NewsletterUrl => {
            let typed = fields.raw("newsletter_url");
            match NewsletterUrl::parse(typed) {
                Ok(url) => {
                    company::set_newsletter_url(conn, url.as_ref())
                        .await
                        .map_err(|e| fail(state, &e))?;
                    tracing::info!(
                        staff = staff.0.id.get(),
                        set = url.is_some(),
                        "newsletter link saved"
                    );
                    v.newsletter_url = url.map(|u| u.as_str().to_owned()).unwrap_or_default();
                    remember_alerts(state, v);
                }
                Err(_) => {
                    v.errors
                        .add("newsletter_url", t(state, "settings-newsletter-url-error"));
                    typed.clone_into(&mut v.newsletter_url);
                }
            }
        }
        Field::Instagram(which) => {
            let typed = fields.raw(field.slug());
            let length = typed.replace("\r\n", "\n").trim().chars().count();
            if length > which.max_chars() {
                v.errors.add(
                    field.slug(),
                    t_with(
                        state,
                        "settings-instagram-too-long",
                        &[("max", which.max_chars().to_string())],
                    ),
                );
            } else {
                company::set_instagram_text(conn, which, typed)
                    .await
                    .map_err(|e| fail(state, &e))?;
                tracing::info!(
                    staff = staff.0.id.get(),
                    text = field.slug(),
                    "instagram text saved"
                );
            }
            // As typed, also when empty: the built-in text shows on the next visit, not
            // under the owner's hands.
            let shown = match which {
                InstagramText::Instructions => &mut v.instagram_instructions,
                InstagramText::Style => &mut v.instagram_style,
                InstagramText::Examples => &mut v.instagram_examples,
            };
            typed.clone_into(shown);
        }
    }
    Ok(())
}

/// One field of the settings page (ADR 0056), stored on its own. htmx gets the field back,
/// 200 or 422 with a toast; a plain post goes back to the page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(field): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Settings)?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let mut v = FieldsView::stored(&state, &mut conn).await?;
        store(&state, &staff, &mut conn, field, &fields, &mut v).await?;
        drop(conn);
        let refused = !v.errors.is_empty();
        match (refused, is_htmx(&headers)) {
            (false, false) => Ok(redirect(&headers, PATH.to_owned())),
            (true, false) => render(&state, &session, StatusCode::UNPROCESSABLE_ENTITY, v).await,
            (false, true) => {
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v,
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (true, true) => {
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: t_with(
                        &state,
                        "toast-not-saved",
                        &[
                            ("field", t(&state, field.label())),
                            ("error", v.errors.get(field.slug()).to_owned()),
                        ],
                    ),
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
