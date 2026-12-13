//! Business customers (F11a): their accounts, staff orders on account, and the overview of
//! on-account orders to invoice by hand, with its CSV and PDF and the form that records an
//! invoice. An account's page saves each field on its own (ADR 0056); recording an invoice
//! and placing an order stay explicit buttons on their own pages.

use std::collections::BTreeMap;

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::{days, pickup, range};
use domain::{BakeDayId, BusinessAccountId, OrderId, PickupSlotId, ProductId, VatRate};
use jobs::order_emails;
use orders::audit::Actor;
use orders::{Cart, CartError, CustomerInput};
use reports::invoice_pdf;
use reports::invoices::{
    self, AccountDetails, BusinessAccount, Contact, InvoiceOverview, NewInvoice,
};
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields, parse_count, parse_date, parse_money};
use super::lists::pdf_response;
use super::orders::{order_path, queue_email};
use super::products::one_newline;
use super::reports::{Chosen, PeriodForm, PeriodQuery, choose, csv_response, money, report_error};
use super::{
    Flash, Outcome, Rejection, SavedRow, Search, SearchBox, Step, fail, invalid_status, is_htmx,
    layout, not_found, path_id, redirect, require, saved, t, t_with,
};
use crate::components::{Cell, InlineDelete, Pill, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/staff/business-accounts", get(list))
        .route("/staff/business-accounts/new", get(new_form).post(create))
        .route("/staff/business-accounts/{id}", get(show))
        .route(
            "/staff/business-accounts/{id}/veld/{field}",
            post(save_field),
        )
        .route("/staff/business-accounts/{id}/verwijderen", post(delete))
        .route("/staff/business-accounts/{id}/invoice", get(invoice_page))
        .route(
            "/staff/business-accounts/{id}/invoice.csv",
            get(invoice_csv),
        )
        .route(
            "/staff/business-accounts/{id}/invoice.pdf",
            get(invoice_pdf),
        )
        .route(
            "/staff/business-accounts/{id}/invoices",
            post(mark_invoiced),
        )
        .route("/staff/business-accounts/{id}/payments", post(settle))
        .route(
            "/staff/business-accounts/{id}/order",
            get(order_form).post(place_order),
        )
}

const LIST: &str = "/staff/business-accounts";
/// How far ahead the order form offers bake days.
const DAYS_AHEAD: i64 = 90;

pub(super) fn account_path(id: BusinessAccountId) -> String {
    format!("{LIST}/{}", id.get())
}

async fn load(state: &AppState, raw_id: &str) -> Step<BusinessAccount> {
    let id = BusinessAccountId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    invoices::account_by_id(&mut conn, id)
        .await
        .map_err(|e| match e {
            reports::Error::NotFound => not_found(state).into(),
            other => report_error(state, &other),
        })
}

fn yes_no(state: &AppState, yes: bool) -> String {
    t(state, if yes { "b2b-yes" } else { "b2b-no" })
}

#[derive(Template)]
#[template(path = "staff/business_accounts.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    search: SearchBox,
    saved: SavedRow,
    /// The viewer may open and change accounts.
    invoicing: bool,
    table: Table,
}

/// `?verwijderd=1` after an inline delete.
#[derive(Debug, Default, Deserialize)]
pub struct ListFlash {
    verwijderd: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    staff: Staff,
    Query(flash): Query<Flash>,
    Query(deleted): Query<ListFlash>,
    Query(search): Query<Search>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditOrders)?;
        let invoicing = staff.0.role.can(Permission::Invoicing);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = invoices::list_accounts(&mut conn)
            .await
            .map_err(|e| report_error(&state, &e))?;
        drop(conn);
        let rows = all
            .iter()
            .filter(|a| search.matches(&[&a.company_name, &a.kvk, &a.invoice_email]))
            .map(|a| {
                let path = account_path(a.id);
                let mut row = vec![
                    if invoicing {
                        Cell::link(a.company_name.clone(), path.clone())
                    } else {
                        Cell::text(a.company_name.clone())
                    },
                    Cell::text(a.kvk.clone()),
                    Cell::text(a.invoice_email.clone()),
                    Cell::text(yes_no(&state, a.on_account_allowed)),
                ];
                if a.on_account_allowed {
                    row.push(Cell::link(
                        t(&state, "b2b-links-order"),
                        format!("{path}/order"),
                    ));
                } else {
                    row.push(Cell::text(String::new()));
                }
                if invoicing {
                    row.push(Cell::link(
                        t(&state, "b2b-links-invoice"),
                        format!("{path}/invoice"),
                    ));
                }
                row
            })
            .collect();
        let mut head = vec![
            Cell::text(t(&state, "b2b-col-company")),
            Cell::text(t(&state, "b2b-col-kvk")),
            Cell::text(t(&state, "b2b-col-invoice-email")),
            Cell::text(t(&state, "b2b-col-on-account")),
            Cell::text(t(&state, "b2b-links-order")),
        ];
        if invoicing {
            head.push(Cell::text(t(&state, "b2b-links-invoice")));
        }
        let table = Table {
            id: "zakelijke-klanten".to_owned(),
            caption: t(&state, "b2b-title"),
            head,
            rows,
        };
        let saved = if deleted.verwijderd.is_some() {
            SavedRow {
                text: t(&state, "b2b-deleted"),
                href: String::new(),
            }
        } else {
            flash.row(&state, &table, |id| {
                account_path(BusinessAccountId::new(id))
            })
        };
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &ListPage {
                layout: Layout::new(&state),
                saved,
                search: search.view(&state, LIST, table.rows.len()),
                invoicing,
                table,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// One field of an account's page, with its own form and route (ADR 0056). The contact is
/// not a field: it is the customer the account belongs to, fixed when it is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    CompanyName,
    Kvk,
    BtwId,
    InvoiceAddress,
    InvoiceEmail,
    OnAccount,
}

impl Field {
    const ALL: [Self; 6] = [
        Self::CompanyName,
        Self::Kvk,
        Self::BtwId,
        Self::InvoiceAddress,
        Self::InvoiceEmail,
        Self::OnAccount,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::CompanyName => "company_name",
            Self::Kvk => "kvk",
            Self::BtwId => "btw_id",
            Self::InvoiceAddress => "invoice_address",
            Self::InvoiceEmail => "invoice_email",
            Self::OnAccount => "on_account_allowed",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::CompanyName => "b2b-company",
            Self::Kvk => "b2b-kvk",
            Self::BtwId => "b2b-btw-id",
            Self::InvoiceAddress => "b2b-invoice-address",
            Self::InvoiceEmail => "b2b-invoice-email",
            Self::OnAccount => "b2b-on-account",
        }
    }
}

/// What a valid field changes on the account as stored.
enum Change {
    CompanyName(String),
    Kvk(String),
    BtwId(Option<String>),
    InvoiceAddress(String),
    InvoiceEmail(String),
    OnAccount(bool),
}

impl Change {
    fn apply(self, current: &BusinessAccount) -> AccountDetails {
        let mut details = current.details();
        match self {
            Self::CompanyName(name) => details.company_name = name,
            Self::Kvk(kvk) => details.kvk = kvk,
            Self::BtwId(id) => details.btw_id = id,
            Self::InvoiceAddress(address) => details.invoice_address = address,
            Self::InvoiceEmail(email) => details.invoice_email = email,
            Self::OnAccount(on) => details.on_account_allowed = on,
        }
        details
    }
}

/// What the account's fields show, as stored or as typed.
pub struct AccountForm {
    pub contact_email: String,
    pub contact_name: String,
    pub company_name: String,
    pub kvk: String,
    pub btw_id: String,
    pub invoice_address: String,
    pub invoice_email: String,
    pub on_account_allowed: bool,
}

fn plausible_email(email: &str) -> bool {
    !email.contains(char::is_whitespace)
        && email
            .split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
}

/// The errors a store refusal means; anything else is a 404 or 500.
fn refused(state: &AppState, error: reports::Error) -> Step<Errors> {
    let (field, id) = match error {
        reports::Error::Invalid("customer already has a business account") => {
            ("contact_email", "b2b-error-exists")
        }
        reports::Error::Invalid("contact email") => ("contact_email", "b2b-error-email"),
        reports::Error::Invalid("contact name") => ("contact_name", "b2b-error-text"),
        reports::Error::Invalid("company name") => ("company_name", "b2b-error-text"),
        reports::Error::Invalid("KvK number") => ("kvk", "b2b-error-kvk"),
        reports::Error::Invalid("invoice address") => ("invoice_address", "b2b-error-required"),
        reports::Error::Invalid("invoice email") => ("invoice_email", "b2b-error-email"),
        reports::Error::NotFound => return Err(not_found(state).into()),
        other => return Err(report_error(state, &other)),
    };
    let mut errors = Errors::default();
    errors.add(field, t(state, id));
    Ok(errors)
}

fn check_required(state: &AppState, errors: &mut Errors, field: &str, value: &str) -> bool {
    if value.trim().is_empty() {
        errors.add(field, t(state, "b2b-error-required"));
        false
    } else {
        true
    }
}

fn check_kvk(state: &AppState, errors: &mut Errors, kvk: &str) {
    if check_required(state, errors, "kvk", kvk)
        && (kvk.len() != 8 || !kvk.bytes().all(|b| b.is_ascii_digit()))
    {
        errors.add("kvk", t(state, "b2b-error-kvk"));
    }
}

fn check_email(state: &AppState, errors: &mut Errors, field: &str, email: &str) {
    if check_required(state, errors, field, email) && !plausible_email(email) {
        errors.add(field, t(state, "b2b-error-email"));
    }
}

impl AccountForm {
    fn empty() -> Self {
        Self {
            contact_email: String::new(),
            contact_name: String::new(),
            company_name: String::new(),
            kvk: String::new(),
            btw_id: String::new(),
            invoice_address: String::new(),
            invoice_email: String::new(),
            on_account_allowed: true,
        }
    }

    fn of(account: &BusinessAccount) -> Self {
        Self {
            contact_email: account.contact_email.clone(),
            contact_name: String::new(),
            company_name: account.company_name.clone(),
            kvk: account.kvk.clone(),
            btw_id: account.btw_id.clone().unwrap_or_default(),
            invoice_address: account.invoice_address.clone(),
            invoice_email: account.invoice_email.clone(),
            on_account_allowed: account.on_account_allowed,
        }
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::CompanyName => self.company_name = fields.text("company_name").to_owned(),
            Field::Kvk => self.kvk = fields.text("kvk").replace(' ', ""),
            Field::BtwId => self.btw_id = fields.text("btw_id").to_owned(),
            Field::InvoiceAddress => {
                self.invoice_address = one_newline(fields.raw("invoice_address"));
            }
            Field::InvoiceEmail => self.invoice_email = fields.text("invoice_email").to_owned(),
            Field::OnAccount => self.on_account_allowed = fields.checked("on_account_allowed"),
        }
    }

    /// Nieuw: the contact, who is fixed from then on, and the details the store needs.
    fn posted_new(fields: &Fields) -> Self {
        let mut form = Self::empty();
        form.contact_email = fields.text("contact_email").to_owned();
        form.contact_name = fields.text("contact_name").to_owned();
        for field in [
            Field::CompanyName,
            Field::Kvk,
            Field::InvoiceAddress,
            Field::InvoiceEmail,
        ] {
            form.take(field, fields);
        }
        form
    }

    /// `field` checked, as the change it makes.
    fn change(&self, field: Field, state: &AppState) -> Result<Change, Errors> {
        let mut errors = Errors::default();
        let change = match field {
            Field::CompanyName => {
                check_required(state, &mut errors, "company_name", &self.company_name);
                Change::CompanyName(self.company_name.clone())
            }
            Field::Kvk => {
                check_kvk(state, &mut errors, &self.kvk);
                Change::Kvk(self.kvk.clone())
            }
            Field::BtwId => Change::BtwId((!self.btw_id.is_empty()).then(|| self.btw_id.clone())),
            Field::InvoiceAddress => {
                let address = self.invoice_address.trim();
                check_required(state, &mut errors, "invoice_address", address);
                Change::InvoiceAddress(address.to_owned())
            }
            Field::InvoiceEmail => {
                check_email(state, &mut errors, "invoice_email", &self.invoice_email);
                Change::InvoiceEmail(self.invoice_email.clone())
            }
            Field::OnAccount => Change::OnAccount(self.on_account_allowed),
        };
        if errors.is_empty() {
            Ok(change)
        } else {
            Err(errors)
        }
    }

    fn validate_new(&self, state: &AppState) -> Result<(Contact, AccountDetails), Errors> {
        let mut errors = Errors::default();
        check_email(state, &mut errors, "contact_email", &self.contact_email);
        check_required(state, &mut errors, "contact_name", &self.contact_name);
        check_required(state, &mut errors, "company_name", &self.company_name);
        check_kvk(state, &mut errors, &self.kvk);
        check_required(state, &mut errors, "invoice_address", &self.invoice_address);
        check_email(state, &mut errors, "invoice_email", &self.invoice_email);
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok((
            Contact {
                email: self.contact_email.clone(),
                name: self.contact_name.clone(),
            },
            AccountDetails {
                company_name: self.company_name.clone(),
                kvk: self.kvk.clone(),
                btw_id: None,
                invoice_address: self.invoice_address.trim().to_owned(),
                invoice_email: self.invoice_email.clone(),
                on_account_allowed: self.on_account_allowed,
            },
        ))
    }

    /// The id of the input that gets `autofocus` after Nieuw: the VAT ID, the one detail
    /// Nieuw does not ask, while it is empty.
    fn first_empty(&self) -> String {
        if self.btw_id.is_empty() {
            "btw_id".to_owned()
        } else {
            String::new()
        }
    }
}

/// What the field macros in templates/staff/business_account_fields.html read.
pub struct FieldsView {
    path: String,
    pub form: AccountForm,
    pub errors: Errors,
    /// The id of the input that gets `autofocus`, or empty.
    pub focus: String,
}

impl FieldsView {
    fn new(id: BusinessAccountId, form: AccountForm, errors: Errors) -> Self {
        Self {
            path: account_path(id),
            form,
            errors,
            focus: String::new(),
        }
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

/// The header of the detail page.
pub struct Head {
    pub title: String,
    pub subtitle: String,
    pub chips: Vec<Pill>,
}

/// The aside: the contact, and the links to invoicing and ordering on account.
pub struct Aside {
    pub contact: String,
    pub invoice_href: String,
    /// Empty while the account may not order on account.
    pub order_href: String,
}

#[derive(Template)]
#[template(path = "staff/business_account_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    form: AccountForm,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/business_account.html")]
struct DetailPage<'a> {
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    aside: Aside,
    delete: InlineDelete,
}

/// One field after a save: the field, and on success the header and the aside out of
/// band; on a refusal the field as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/business_account_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    saved: Option<(Head, Aside)>,
    toast: String,
    toast_id: String,
    toast_href: String,
}

fn head(state: &AppState, account: &BusinessAccount) -> Head {
    let chip = if account.on_account_allowed {
        Pill {
            text: t(state, "b2b-chip-on-account"),
            tone: "ok",
        }
    } else {
        Pill {
            text: t(state, "b2b-chip-no-account"),
            tone: "",
        }
    };
    Head {
        title: account.company_name.clone(),
        subtitle: t_with(state, "b2b-subtitle-kvk", &[("kvk", account.kvk.clone())]),
        chips: vec![chip],
    }
}

fn aside(account: &BusinessAccount) -> Aside {
    let path = account_path(account.id);
    Aside {
        contact: account.contact_email.clone(),
        invoice_href: format!("{path}/invoice"),
        order_href: if account.on_account_allowed {
            format!("{path}/order")
        } else {
            String::new()
        },
    }
}

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    form: AccountForm,
    errors: Errors,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &NewPage {
            layout: layout(state, session).await?,
            form,
            errors,
        },
    ))
}

pub async fn new_form(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        render_new(
            &state,
            &session,
            StatusCode::OK,
            AccountForm::empty(),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Nieuw: opens the account and its page, which focuses the VAT ID.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let form = AccountForm::posted_new(&fields);
        let status = invalid_status(&headers);
        let (contact, details) = match form.validate_new(&state) {
            Ok(valid) => valid,
            Err(errors) => return render_new(&state, &session, status, form, errors).await,
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result = invoices::open_account(
            &mut conn,
            state.clock.as_ref(),
            Actor::Staff(staff.0.id),
            &contact,
            &details,
        )
        .await;
        drop(conn);
        match result {
            Ok(account) => Ok(redirect(
                &headers,
                format!("{}?nieuw=1", account_path(account.id)),
            )),
            Err(error) => {
                let errors = refused(&state, error)?;
                render_new(&state, &session, status, form, errors).await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn in_use(state: &AppState, id: BusinessAccountId) -> Step<bool> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    invoices::account_in_use(&mut conn, id)
        .await
        .map_err(|e| report_error(state, &e))
}

/// `?nieuw=1` after Nieuw, `?verwijderen=1` with the delete question open.
#[derive(Debug, Default, Deserialize)]
pub struct DetailQuery {
    nieuw: Option<String>,
    verwijderen: Option<String>,
}

/// The detail page; `v` holds what the fields show (as stored, or as typed with errors).
async fn render_detail(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    account: &BusinessAccount,
    v: FieldsView,
    query: &DetailQuery,
) -> Outcome {
    let path = account_path(account.id);
    let refused = if in_use(state, account.id).await? {
        vec![t(state, "b2b-delete-in-use")]
    } else {
        Vec::new()
    };
    Ok(pages::render(
        state,
        status,
        &DetailPage {
            layout: layout(state, session).await?,
            head: head(state, account),
            aside: aside(account),
            delete: InlineDelete {
                label: t(state, "b2b-delete"),
                action: format!("{path}/verwijderen"),
                ask_href: format!("{path}?verwijderen=1"),
                cancel_href: path,
                confirming: query.verwijderen.is_some(),
                refused,
            },
            v,
        },
    ))
}

pub async fn show(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let mut v = FieldsView::new(account.id, AccountForm::of(&account), Errors::default());
        if query.nieuw.is_some() {
            v.focus = v.form.first_empty();
        }
        render_detail(&state, &session, StatusCode::OK, &account, v, &query).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// One field of an account's page (ADR 0056): checked, then stored on its own with an
/// audit entry. htmx gets the field back, 200 or 422 with a toast; a plain post goes back
/// to the page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let before = load(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut form = AccountForm::of(&before);
        form.take(field, &fields);
        let outcome = match form.change(field, &state) {
            Err(errors) => Err(errors),
            Ok(change) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                let changed = invoices::change_account(
                    &mut conn,
                    state.clock.as_ref(),
                    Actor::Staff(staff.0.id),
                    before.id,
                    |current| change.apply(current),
                )
                .await;
                match changed {
                    Ok(saved) => Ok(saved),
                    Err(error) => Err(refused(&state, error)?),
                }
            }
        };
        match (outcome, is_htmx(&headers)) {
            (Ok(after), false) => Ok(redirect(&headers, account_path(after.id))),
            (Ok(after), true) => {
                let mut shown = AccountForm::of(&after);
                // The address saves while you type: answer with it as typed, so a space or
                // line break at the end is not taken away mid-word. It is stored trimmed.
                if field == Field::InvoiceAddress {
                    shown.invoice_address = form.invoice_address;
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::new(after.id, shown, Errors::default()),
                    saved: Some((head(&state, &after), aside(&after))),
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(errors), true) => {
                let error = match errors.get(field.slug()) {
                    "" => t(&state, "form-has-errors"),
                    own => own.to_owned(),
                };
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: t_with(
                        &state,
                        "toast-not-saved",
                        &[("field", t(&state, field.label())), ("error", error)],
                    ),
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v: FieldsView::new(before.id, form, errors),
                    saved: None,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView::new(before.id, form, errors);
                render_detail(
                    &state,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &before,
                    v,
                    &DetailQuery::default(),
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Ja" of the inline delete: only an account without orders on account or invoices;
/// otherwise the page with the reason (409). The customer stays.
pub async fn delete(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let deleted = invoices::delete_account(
            &mut conn,
            state.clock.as_ref(),
            Actor::Staff(staff.0.id),
            account.id,
        )
        .await;
        drop(conn);
        match deleted {
            Ok(()) => Ok(redirect(&headers, format!("{LIST}?verwijderd=1"))),
            Err(reports::Error::InUse) => {
                let v = FieldsView::new(account.id, AccountForm::of(&account), Errors::default());
                render_detail(
                    &state,
                    &session,
                    StatusCode::CONFLICT,
                    &account,
                    v,
                    &DetailQuery::default(),
                )
                .await
            }
            Err(reports::Error::NotFound) => Err(not_found(&state).into()),
            Err(other) => Err(report_error(&state, &other)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub struct InvoiceForm {
    pub action: String,
    pub from: String,
    pub to: String,
    pub orders: Vec<i64>,
    pub invoice_number: String,
    pub invoice_date: String,
    pub errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/business_invoice.html")]
struct InvoicePage<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    period: PeriodForm,
    saved: bool,
    problem: String,
    csv: String,
    pdf: String,
    lines: Table,
    totals: Table,
    form: Option<InvoiceForm>,
    invoices: Table,
    payments: Vec<SelectOption>,
    gifts: Vec<Gift>,
    today: String,
}

struct Gift {
    order: i64,
    description: String,
    status: String,
    dialog: String,
    refund: String,
}

fn gift(state: &AppState, row: &invoices::CharityOrder) -> Gift {
    let order = row.number.to_string();
    let amount = money(row.amount);
    let status = match (row.paid_on, row.refunded) {
        (_, true) => t(state, "b2b-charity-refunded"),
        (Some(date), false) => format!(
            "{} · {}",
            t(state, "b2b-charity-received"),
            state.staff_i18n.compact_date(date)
        ),
        (None, false) => t(state, "b2b-charity-pending"),
    };
    Gift {
        order: row.id.get(),
        description: format!("{order} · {} · {amount}", row.charity),
        status,
        dialog: format!("refund-invoice-{}", row.id.get()),
        refund: if row.paid_on.is_some() && !row.refunded {
            t_with(
                state,
                "b2b-charity-refund-explain",
                &[("amount", amount), ("order", order)],
            )
        } else {
            String::new()
        },
    }
}

fn rate_text(rate: VatRate) -> String {
    format!("{}%", rate.percent())
}

fn line_rows(state: &AppState, overview: &InvoiceOverview) -> Vec<Vec<Cell>> {
    overview
        .orders
        .iter()
        .flat_map(|order| {
            order.lines.iter().map(move |line| {
                vec![
                    Cell::link(order.number.to_string(), order_path(order.id)),
                    Cell::date(state.staff_i18n.compact_date(order.drop_date)),
                    Cell::text(line.product_name.clone()),
                    Cell::number(line.qty.to_string()),
                    Cell::number(money(line.unit_price_excl)),
                    Cell::number(rate_text(line.vat_rate)),
                    Cell::number(money(line.net)),
                    Cell::number(money(line.vat)),
                    Cell::number(money(line.gross)),
                ]
            })
        })
        .collect()
}

fn total_rows(state: &AppState, overview: &InvoiceOverview) -> Step<Vec<Vec<Cell>>> {
    let mut rows: Vec<Vec<Cell>> = VatRate::ALL
        .into_iter()
        .map(|rate| {
            let sum = overview.totals.rate(rate);
            vec![
                Cell::text(rate_text(rate)),
                Cell::number(money(sum.net())),
                Cell::number(money(sum.vat())),
                Cell::number(money(sum.gross())),
            ]
        })
        .collect();
    let net = overview
        .totals
        .rate(VatRate::Nine)
        .net()
        .checked_add(overview.totals.rate(VatRate::TwentyOne).net())
        .map_err(|e| fail(state, &e))?;
    let vat = overview
        .totals
        .rate(VatRate::Nine)
        .vat()
        .checked_add(overview.totals.rate(VatRate::TwentyOne).vat())
        .map_err(|e| fail(state, &e))?;
    let gross = overview.totals.gross().map_err(|e| fail(state, &e))?;
    rows.push(vec![
        Cell::text(t(state, "report-total")),
        Cell::number(money(net)),
        Cell::number(money(vat)),
        Cell::number(money(gross)),
    ]);
    Ok(rows)
}

struct Answer {
    saved: bool,
    problem: String,
    posted: Option<InvoiceForm>,
}

async fn overview(
    state: &AppState,
    account: &BusinessAccount,
    chosen: &Chosen,
) -> Step<InvoiceOverview> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    invoices::uninvoiced(&mut conn, account.customer_id, chosen.period)
        .await
        .map_err(|e| report_error(state, &e))
}

async fn render_invoice(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    account: &BusinessAccount,
    chosen: Chosen,
    answer: Answer,
) -> Outcome {
    let overview = overview(state, account, &chosen).await?;
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let made = invoices::invoices_of(&mut conn, account.customer_id)
        .await
        .map_err(|e| report_error(state, &e))?;
    let charity_orders = invoices::charity_orders(&mut conn, account.customer_id)
        .await
        .map_err(|e| report_error(state, &e))?;
    drop(conn);
    let path = account_path(account.id);
    let form = if overview.orders.is_empty() {
        None
    } else {
        let orders = overview.orders.iter().map(|o| o.id.get()).collect();
        Some(match answer.posted {
            Some(posted) => InvoiceForm { orders, ..posted },
            None => InvoiceForm {
                action: format!("{path}/invoices"),
                from: chosen.form.from.clone(),
                to: chosen.form.to.clone(),
                orders,
                invoice_number: String::new(),
                invoice_date: state.clock.now_in_bakery().date().to_string(),
                errors: Errors::default(),
            },
        })
    };
    let caption = |id: &str| t(state, id);
    Ok(pages::render(
        state,
        status,
        &InvoicePage {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "b2b-invoice-heading",
                &[("company", account.company_name.clone())],
            ),
            back: path.clone(),
            csv: format!("{path}/invoice.csv?{}", chosen.query()),
            pdf: format!("{path}/invoice.pdf?{}", chosen.query()),
            period: chosen.form,
            saved: answer.saved,
            problem: answer.problem,
            lines: Table {
                id: "te-factureren".to_owned(),
                caption: caption("b2b-invoice-orders"),
                head: vec![
                    Cell::text(t(state, "report-col-order")),
                    Cell::text(t(state, "report-col-drop-date")),
                    Cell::text(t(state, "report-col-product")),
                    Cell::number(t(state, "report-col-pieces")),
                    Cell::number(t(state, "report-col-unit-price-excl")),
                    Cell::number(t(state, "report-col-vat-rate")),
                    Cell::number(t(state, "report-col-net")),
                    Cell::number(t(state, "report-col-vat")),
                    Cell::number(t(state, "report-col-gross")),
                ],
                rows: line_rows(state, &overview),
            },
            totals: Table {
                id: "totalen".to_owned(),
                caption: caption("b2b-invoice-totals"),
                head: vec![
                    Cell::text(t(state, "report-col-vat-rate")),
                    Cell::number(t(state, "report-col-net")),
                    Cell::number(t(state, "report-col-vat")),
                    Cell::number(t(state, "report-col-gross")),
                ],
                rows: total_rows(state, &overview)?,
            },
            form,
            gifts: charity_orders.iter().map(|c| gift(state, c)).collect(),
            payments: made
                .iter()
                .filter(|invoice| {
                    charity_orders
                        .iter()
                        .any(|o| o.invoice == Some(invoice.id) && o.paid_on.is_none())
                })
                .map(|invoice| SelectOption {
                    value: invoice.id.to_string(),
                    label: format!("{} · {}", invoice.invoice_number, money(invoice.total)),
                    selected: false,
                })
                .collect(),
            today: state.clock.now_in_bakery().date().to_string(),
            invoices: Table {
                id: "facturen".to_owned(),
                caption: caption("b2b-invoices"),
                head: vec![
                    Cell::text(t(state, "b2b-invoice-number")),
                    Cell::text(t(state, "b2b-invoice-date")),
                    Cell::text(t(state, "b2b-col-period")),
                    Cell::number(t(state, "b2b-col-orders")),
                    Cell::number(t(state, "report-col-gross")),
                ],
                rows: made
                    .iter()
                    .map(|i| {
                        vec![
                            Cell::text(i.invoice_number.clone()),
                            Cell::date(state.staff_i18n.compact_date(i.invoice_date)),
                            Cell::text(t_with(
                                state,
                                "b2b-period",
                                &[
                                    ("from", state.staff_i18n.compact_date(i.period.from())),
                                    ("to", state.staff_i18n.compact_date(i.period.to())),
                                ],
                            )),
                            Cell::number(i.orders.to_string()),
                            Cell::number(money(i.total)),
                        ]
                    })
                    .collect(),
            },
        },
    ))
}

pub async fn settle(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let path = format!("{}/invoice", account_path(account.id));
        let actor = Actor::Staff(staff.0.id);
        let clock = state.clock.as_ref();
        let result = if let Ok(id) = fields.text("refund").parse::<i64>() {
            let order = OrderId::new(id);
            let mut tx = state.pool.begin().await.map_err(|e| fail(&state, &e))?;
            let result =
                invoices::record_refund(&mut tx, clock, actor, account.customer_id, order).await;
            if result.is_ok() {
                order_emails::withdraw_on_cancel(&mut tx, order)
                    .await
                    .map_err(|e| fail(&state, &e))?;
                tx.commit().await.map_err(|e| fail(&state, &e))?;
            }
            result
        } else if let (Ok(invoice), Some(amount), Some(paid_on)) = (
            fields.text("invoice").parse::<i64>(),
            parse_money(fields.text("amount")),
            parse_date(fields.text("paid_on")),
        ) {
            let mut tx = state.pool.begin().await.map_err(|e| fail(&state, &e))?;
            let result = invoices::receive(
                &mut tx,
                clock,
                actor,
                &invoices::Receipt {
                    customer: account.customer_id,
                    invoice,
                    paid_on,
                    amount: domain::Money::from_cents(amount),
                },
            )
            .await;
            if let Ok(orders) = &result {
                for &order in orders {
                    order_emails::refresh_confirmation(
                        &mut tx,
                        clock,
                        &state.order_emails,
                        order,
                        orders::PaymentMode::OnAccount,
                    )
                    .await
                    .map_err(|e| fail(&state, &e))?;
                }
                tx.commit().await.map_err(|e| fail(&state, &e))?;
            }
            result.map(drop)
        } else {
            Err(reports::Error::Invalid("receipt"))
        };
        match result {
            Ok(()) => Ok(saved(&headers, &path)),
            Err(reports::Error::Invalid(_)) if is_htmx(&headers) => Ok(redirect(&headers, path)),
            Err(reports::Error::Invalid(_)) => {
                let chosen = choose(&state, &PeriodQuery::default(), &path, false)?;
                let answer = Answer {
                    saved: false,
                    posted: None,
                    problem: t(&state, "b2b-charity-error"),
                };
                render_invoice(
                    &state,
                    &session,
                    invalid_status(&headers),
                    &account,
                    chosen,
                    answer,
                )
                .await
            }
            Err(e) => Err(report_error(&state, &e)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn invoice_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<PeriodQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let action = format!("{}/invoice", account_path(account.id));
        let chosen = choose(&state, &query, &action, false)?;
        let answer = Answer {
            saved: query.saved(),
            problem: String::new(),
            posted: None,
        };
        render_invoice(&state, &session, StatusCode::OK, &account, chosen, answer).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn invoice_csv(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
    Query(query): Query<PeriodQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let chosen = choose(&state, &query, "", false)?;
        if !chosen.form.errors.is_empty() {
            return Ok(pages::error(&state, StatusCode::BAD_REQUEST));
        }
        let overview = overview(&state, &account, &chosen).await?;
        let body = invoices::csv(&overview, &state.i18n).map_err(|e| report_error(&state, &e))?;
        let file = format!(
            "factuuroverzicht-{}-{}-{}.csv",
            account.id.get(),
            chosen.period.from(),
            chosen.period.to()
        );
        Ok(csv_response(&file, body))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn invoice_pdf(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
    Query(query): Query<PeriodQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let chosen = choose(&state, &query, "", false)?;
        if !chosen.form.errors.is_empty() {
            return Ok(pages::error(&state, StatusCode::BAD_REQUEST));
        }
        let overview = overview(&state, &account, &chosen).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let seller = invoice_pdf::seller(&mut conn)
            .await
            .map_err(|e| report_error(&state, &e))?;
        drop(conn);
        let file = format!(
            "factuuroverzicht-{}-{}-{}.pdf",
            account.id.get(),
            chosen.period.from(),
            chosen.period.to()
        );
        pdf_response(
            &state,
            &state.i18n,
            (overview, seller),
            file,
            |(overview, seller), t| invoice_pdf::pdf(overview, seller, t),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Links the posted orders, those the owner saw in the overview, to the invoice.
pub async fn mark_invoiced(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Invoicing)?;
        let account = load(&state, &id).await?;
        let path = account_path(account.id);
        let query = PeriodQuery::between(fields.text("van"), fields.text("tot"));
        let chosen = choose(&state, &query, &format!("{path}/invoice"), false)?;
        let status = invalid_status(&headers);
        if !chosen.form.errors.is_empty()
            || fields.text("van").is_empty()
            || fields.text("tot").is_empty()
        {
            let answer = Answer {
                saved: false,
                problem: t(&state, "reports-error-period"),
                posted: None,
            };
            return render_invoice(&state, &session, status, &account, chosen, answer).await;
        }
        let mut posted = InvoiceForm {
            action: format!("{path}/invoices"),
            from: chosen.form.from.clone(),
            to: chosen.form.to.clone(),
            orders: Vec::new(),
            invoice_number: fields.text("invoice_number").to_owned(),
            invoice_date: fields.text("invoice_date").to_owned(),
            errors: Errors::default(),
        };
        if posted.invoice_number.is_empty() {
            posted
                .errors
                .add("invoice_number", t(&state, "b2b-error-number"));
        }
        let invoice_date = parse_date(&posted.invoice_date);
        if invoice_date.is_none() {
            posted
                .errors
                .add("invoice_date", t(&state, "reports-error-date"));
        }
        let orders: Option<Vec<OrderId>> = fields
            .all("order")
            .map(|raw| raw.trim().parse().ok().map(OrderId::new))
            .collect();
        let changed = |posted: Option<InvoiceForm>| Answer {
            saved: false,
            problem: t(&state, "b2b-error-changed"),
            posted,
        };
        let Some(orders) = orders.filter(|o| !o.is_empty()) else {
            return render_invoice(&state, &session, status, &account, chosen, changed(None)).await;
        };
        let Some(invoice_date) = invoice_date.filter(|_| posted.errors.is_empty()) else {
            let answer = Answer {
                saved: false,
                problem: String::new(),
                posted: Some(posted),
            };
            return render_invoice(&state, &session, status, &account, chosen, answer).await;
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result = invoices::mark_invoiced(
            &mut conn,
            state.clock.as_ref(),
            Actor::Staff(staff.0.id),
            &NewInvoice {
                customer_id: account.customer_id,
                orders,
                invoice_number: posted.invoice_number.clone(),
                invoice_date,
                period: chosen.period,
            },
        )
        .await;
        drop(conn);
        match result {
            Ok(_) => Ok(saved(
                &headers,
                &format!("{path}/invoice?{}", chosen.query()),
            )),
            Err(reports::Error::DuplicateInvoiceNumber) => {
                posted
                    .errors
                    .add("invoice_number", t(&state, "b2b-error-number-used"));
                let answer = Answer {
                    saved: false,
                    problem: String::new(),
                    posted: Some(posted),
                };
                render_invoice(&state, &session, status, &account, chosen, answer).await
            }
            Err(
                reports::Error::AlreadyInvoiced(_)
                | reports::Error::NotInvoiceable(_)
                | reports::Error::Invalid(_),
            ) => {
                render_invoice(
                    &state,
                    &session,
                    status,
                    &account,
                    chosen,
                    changed(Some(posted)),
                )
                .await
            }
            Err(error) => Err(report_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// `?dag=12` picks the bake day of the order form.
#[derive(Debug, Default, Deserialize)]
pub struct DayQuery {
    dag: Option<String>,
}

pub struct PieceField {
    pub product: i64,
    pub name: String,
    pub label: String,
    pub value: String,
}

pub struct OrderForm {
    pub action: String,
    pub day: String,
    pub pieces: Vec<PieceField>,
    pub errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/business_order.html")]
struct OrderPage<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    choose_action: String,
    days: Vec<SelectOption>,
    /// The pickup slots of the chosen day; outside `form`, so the select can take them.
    slots: Vec<SelectOption>,
    problem: String,
    form: Option<OrderForm>,
}

/// Bake days from today on that take staff orders.
async fn order_days(state: &AppState) -> Step<Vec<bakedays::BakeDay>> {
    let today = state.clock.now_in_bakery().date();
    let to = today.saturating_add(jiff::Span::new().days(DAYS_AHEAD));
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    Ok(days::list_between(&mut conn, today, to)
        .await
        .map_err(|e| fail(state, &e))?
        .into_iter()
        .filter(|d| d.online_ordering && !d.status.is_final())
        .collect())
}

/// The products on the day's range that can be sold online, by id, with their names.
async fn day_products(state: &AppState, day: BakeDayId) -> Step<Vec<(ProductId, String)>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let on_range = range::list_products(&mut conn, day)
        .await
        .map_err(|e| fail(state, &e))?;
    let mut products = Vec::with_capacity(on_range.len());
    for entry in on_range {
        match catalog::products::get(&mut conn, entry.product_id).await {
            Ok(p) if p.active && p.sold_online => products.push((p.id, p.name_nl)),
            Ok(_) | Err(catalog::Error::NotFound) => {}
            Err(other) => return Err(fail(state, &other).into()),
        }
    }
    Ok(products)
}

fn pieces_name(product: ProductId) -> String {
    format!("qty_{}", product.get())
}

/// What a posted order form gets back: the fields as typed and why it was refused.
#[derive(Default)]
struct OrderAnswer<'f> {
    posted: Option<&'f Fields>,
    problem: String,
    errors: Errors,
}

async fn render_order(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    account: &BusinessAccount,
    chosen_day: Option<BakeDayId>,
    answer: OrderAnswer<'_>,
) -> Outcome {
    let OrderAnswer {
        posted,
        problem,
        errors,
    } = answer;
    let path = account_path(account.id);
    let days = order_days(state).await?;
    let day = chosen_day.and_then(|id| days.iter().find(|d| d.id == id));
    let (form, slots) = match day {
        None => (None, Vec::new()),
        Some(day) => {
            let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
            let slots = days::list_slots(&mut conn, day.id)
                .await
                .map_err(|e| fail(state, &e))?;
            let locations: BTreeMap<_, _> = pickup::list_locations(&mut conn)
                .await
                .map_err(|e| fail(state, &e))?
                .into_iter()
                .map(|l| (l.id, l.name))
                .collect();
            drop(conn);
            let amsterdam = i18n::Amsterdam::new();
            let chosen_slot = posted.map_or("", |f| f.text("slot"));
            let slots = slots
                .iter()
                .map(|s| SelectOption {
                    value: s.id.get().to_string(),
                    label: format!(
                        "{} {}, {}",
                        state.staff_i18n.long_date(amsterdam.date(s.starts_at)),
                        amsterdam
                            .time_range(s.starts_at, s.ends_at)
                            .unwrap_or_default(),
                        locations.get(&s.location_id).cloned().unwrap_or_default()
                    ),
                    selected: s.id.get().to_string() == chosen_slot,
                })
                .collect();
            let pieces = day_products(state, day.id)
                .await?
                .into_iter()
                .map(|(id, name)| {
                    let field = pieces_name(id);
                    PieceField {
                        product: id.get(),
                        value: posted.map_or("", |f| f.text(&field)).to_owned(),
                        label: t_with(state, "b2b-order-pieces", &[("product", name)]),
                        name: field,
                    }
                })
                .collect();
            (
                Some(OrderForm {
                    action: format!("{path}/order"),
                    day: day.id.get().to_string(),
                    pieces,
                    errors,
                }),
                slots,
            )
        }
    };
    let days = days
        .iter()
        .map(|d| SelectOption {
            value: d.id.get().to_string(),
            label: state.staff_i18n.long_date(d.date),
            selected: Some(d.id) == chosen_day,
        })
        .collect();
    Ok(pages::render(
        state,
        status,
        &OrderPage {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "b2b-order-heading",
                &[("company", account.company_name.clone())],
            ),
            back: LIST.to_owned(),
            choose_action: format!("{path}/order"),
            days,
            slots,
            problem,
            form,
        },
    ))
}

fn day_id(raw: &str) -> Option<BakeDayId> {
    raw.trim().parse().ok().map(BakeDayId::new)
}

pub async fn order_form(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<DayQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditOrders)?;
        let account = load(&state, &id).await?;
        let day = query.dag.as_deref().and_then(day_id);
        render_order(
            &state,
            &session,
            StatusCode::OK,
            &account,
            day,
            OrderAnswer::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The Dutch text for a refused order on account; `None` for errors that are ours (500).
fn order_problem(
    state: &AppState,
    error: &orders::Error,
    names: &[(ProductId, String)],
) -> Option<String> {
    let id = match error {
        orders::Error::NotOnAccount => "b2b-error-not-on-account",
        orders::Error::CapacityExceeded {
            product_id,
            remaining,
        } => {
            let product = names
                .iter()
                .find(|(id, _)| id == product_id)
                .map(|(_, name)| name.clone())
                .unwrap_or_default();
            return Some(t_with(
                state,
                "b2b-error-capacity",
                &[("product", product), ("n", remaining.to_string())],
            ));
        }
        orders::Error::SlotNotOnDay => "b2b-error-slot",
        orders::Error::SlotFull => "b2b-error-slot-full",
        orders::Error::ProductionOnly
        | orders::Error::DayFinal
        | orders::Error::NotOpen
        | orders::Error::PastDeadline => "b2b-error-day",
        orders::Error::Cart(CartError::Empty) => "b2b-error-empty",
        orders::Error::Cart(CartError::KitchenAllergensNotApproved) => "b2b-error-kitchen",
        orders::Error::Cart(_) | orders::Error::FreeOrder => "b2b-error-product",
        orders::Error::Invalid(_) => "b2b-error-details",
        _ => return None,
    };
    Some(t(state, id))
}

pub async fn place_order(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditOrders)?;
        let account = load(&state, &id).await?;
        let status = invalid_status(&headers);
        let Some(day) = day_id(fields.text("dag")) else {
            let problem = t(&state, "b2b-error-day");
            return render_order(
                &state,
                &session,
                status,
                &account,
                None,
                OrderAnswer {
                    problem,
                    ..OrderAnswer::default()
                },
            )
            .await;
        };
        let refuse = |problem: String, errors: Errors| {
            render_order(
                &state,
                &session,
                status,
                &account,
                Some(day),
                OrderAnswer {
                    posted: Some(&fields),
                    problem,
                    errors,
                },
            )
        };
        let products = day_products(&state, day).await?;
        let mut cart = Cart::new(day);
        let mut errors = Errors::default();
        let posted: Option<Vec<ProductId>> = fields
            .all("product")
            .map(|raw| raw.trim().parse().ok().map(ProductId::new))
            .collect();
        let Some(posted) = posted else {
            return refuse(t(&state, "b2b-error-product"), errors).await;
        };
        for product in posted {
            let field = pieces_name(product);
            let raw = fields.text(&field);
            if raw.is_empty() {
                continue;
            }
            match parse_count(raw).map(|qty| cart.set(product, qty, None)) {
                Some(Ok(())) => {}
                Some(Err(_)) | None => errors.add(&field, t(&state, "b2b-error-pieces")),
            }
        }
        if !errors.is_empty() {
            return refuse(String::new(), errors).await;
        }
        if cart.is_empty() {
            return refuse(t(&state, "b2b-error-empty"), errors).await;
        }
        let Ok(slot) = fields.text("slot").parse::<i64>().map(PickupSlotId::new) else {
            return refuse(t(&state, "b2b-error-slot"), errors).await;
        };
        let clock = state.clock.as_ref();
        let mut tx = state.pool.begin().await.map_err(|e| fail(&state, &e))?;
        let result = orders::checkout_on_account(
            &mut tx,
            clock,
            &cart,
            &CustomerInput {
                email: account.contact_email.clone(),
                name: account.company_name.clone(),
                phone: None,
                marketing_opt_in: false,
            },
            slot,
            staff.0.id,
        )
        .await;
        let order = match result {
            Ok(order) => order,
            Err(error) => {
                drop(tx);
                return match error {
                    orders::Error::NotFound => Err(not_found(&state).into()),
                    error => match order_problem(&state, &error, &products) {
                        Some(problem) => refuse(problem, errors).await,
                        None => Err(fail(&state, &error).into()),
                    },
                };
            }
        };
        queue_email(&state, &mut tx, order.id, async |conn| {
            order_emails::enqueue_on_account_confirmation(
                conn,
                clock,
                &state.order_emails,
                order.id,
            )
            .await
        })
        .await?;
        tx.commit().await.map_err(|e| fail(&state, &e))?;
        Ok(saved(&headers, &order_path(order.id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
