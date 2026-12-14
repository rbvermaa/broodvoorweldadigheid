use std::path::PathBuf;

use domain::OrderId;
use i18n::{FluentArgs, Translator};
use orders::OrderStatus;
use serde_json::Value;
use sqlx::PgPool;
use thirtyfour::prelude::*;

use crate::Error;
use crate::browser::{
    LAPTOP, PHONE, choose, click, fill, firefox, path, set_value, settled_value, wait_for,
    wait_for_text,
};
use crate::model::FakeModel;
use crate::mollie::{CHECKOUT_BASE, MockMollie, Payment, on_server};
use crate::seed::{self, OpenDrop};

const CUSTOMER_NAME: &str = "Test Klant";

/// The WCAG 2.2 AA rule sets of axe-core.
const AXE_TAGS: &str = r#"["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]"#;

/// What every flow needs: the running server and WebDriver, the server's database and
/// the mock Mollie the server talks to.
pub struct Ctx {
    pub server: String,
    pub webdriver: String,
    pub pool: PgPool,
    pub mollie: MockMollie,
    /// The model the server reads recipe photos with (F20).
    pub model: FakeModel,
    pub axe_js: PathBuf,
    pub i18n: Translator,
    /// The back office's texts (ADR 0060).
    pub english: Translator,
}

impl Ctx {
    fn t(&self, id: &str) -> Result<String, Error> {
        Ok(self.i18n.t(id, None)?)
    }

    fn t_with(&self, id: &str, key: &str, value: String) -> Result<String, Error> {
        let mut args = FluentArgs::new();
        args.set(key.to_owned(), value);
        Ok(self.i18n.t(id, Some(&args))?)
    }

    fn staff_t(&self, id: &str) -> Result<String, Error> {
        Ok(self.english.t(id, None)?)
    }

    fn staff_t_with(&self, id: &str, key: &str, value: String) -> Result<String, Error> {
        let mut args = FluentArgs::new();
        args.set(key.to_owned(), value);
        Ok(self.english.t(id, Some(&args))?)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server.trim_end_matches('/'))
    }

    async fn order_status(&self, order: i64) -> Result<OrderStatus, Error> {
        let mut conn = self.pool.acquire().await?;
        Ok(orders::order::get(&mut conn, OrderId::new(order))
            .await?
            .status)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    BuyALoaf,
    PayAgain,
    StaffBakeDay,
    CustomerLogin,
    StaffEmailLogin,
    ChooseCharity,
    SickDayCancel,
    PickupList,
    GalleryAxe,
    RecipeEditor,
    Logboek,
    RecipeFlour,
    IngredientAutosave,
    RecipeImport,
    RecipeImportSections,
    RecipeImportPaste,
    RecipeLineSwap,
    ProductPhoto,
    ProductVariants,
}

impl Flow {
    pub const ALL: [Self; 19] = [
        Self::BuyALoaf,
        Self::PayAgain,
        Self::StaffBakeDay,
        Self::CustomerLogin,
        Self::StaffEmailLogin,
        Self::ChooseCharity,
        Self::SickDayCancel,
        Self::PickupList,
        Self::GalleryAxe,
        Self::RecipeEditor,
        Self::Logboek,
        Self::RecipeFlour,
        Self::IngredientAutosave,
        Self::RecipeImport,
        Self::RecipeImportSections,
        Self::RecipeImportPaste,
        Self::RecipeLineSwap,
        Self::ProductPhoto,
        Self::ProductVariants,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::BuyALoaf => "buy a loaf, pay and get the confirmation (F4, F5, F9)",
            Self::PayAgain => "a failed payment is paid again from the order page (F5)",
            Self::StaffBakeDay => "staff plan a bake day and open it for ordering (F1)",
            Self::CustomerLogin => "a customer signs in with a magic link and out again",
            Self::StaffEmailLogin => {
                "a staff member signs in with an emailed link on a phone (F13)"
            }
            Self::ChooseCharity => "save a donation and choose its charity by link (F4d)",
            Self::SickDayCancel => "a sick-day cancel refunds and emails the customer (F2)",
            Self::PickupList => "tick an order off the pickup list on a phone, and undo (F8)",
            Self::GalleryAxe => "the gallery passes axe-core (WCAG 2.2 AA)",
            Self::RecipeEditor => {
                "edit a recipe line, add one by name and add a step on a phone (F14)"
            }
            Self::Logboek => "open the logboek from Vandaag and add a note on a phone (F26)",
            Self::RecipeFlour => {
                "a flour percentage moves the other flour lines; the flour stays at 100% (F14)"
            }
            Self::IngredientAutosave => {
                "an ingredient saves field by field, shows a refused save, is deleted in place (ADR 0056)"
            }
            Self::RecipeImport => {
                "import a recipe from a photo, change a match and create the draft (F20)"
            }
            Self::RecipeImportSections => {
                "import a page with a starter, dough and fillings as linked draft recipes (F20)"
            }
            Self::RecipeImportPaste => {
                "paste screenshots in order, remove one and upload them byte for byte (F20)"
            }
            Self::RecipeLineSwap => {
                "swap the ingredient of a draft line on a phone; the percentage stays (F14)"
            }
            Self::ProductPhoto => "zoom, upload and reset a product photo (F4, F10)",
            Self::ProductVariants => "choose and add two loaves from one recipe (F3, F4, F10)",
        }
    }

    fn window(self) -> (u32, u32) {
        match self {
            Self::PickupList
            | Self::RecipeEditor
            | Self::Logboek
            | Self::RecipeImportPaste
            | Self::RecipeLineSwap
            | Self::StaffEmailLogin => PHONE,
            _ => LAPTOP,
        }
    }
}

/// Runs `flow` in a fresh browser session, which is closed whatever the outcome.
///
/// # Errors
/// What the flow or the WebDriver reports.
pub async fn run(ctx: &Ctx, flow: Flow) -> Result<(), Error> {
    let driver = firefox(&ctx.webdriver, flow.window()).await?;
    let result = match flow {
        Flow::BuyALoaf => buy_a_loaf(ctx, &driver).await,
        Flow::PayAgain => pay_again(ctx, &driver).await,
        Flow::StaffBakeDay => staff_bake_day(ctx, &driver).await,
        Flow::CustomerLogin => customer_login(ctx, &driver).await,
        Flow::StaffEmailLogin => staff_email_login(ctx, &driver).await,
        Flow::ChooseCharity => choose_charity(ctx, &driver).await,
        Flow::SickDayCancel => sick_day_cancel(ctx, &driver).await,
        Flow::PickupList => pickup_list(ctx, &driver).await,
        Flow::GalleryAxe => gallery_is_accessible(ctx, &driver).await,
        Flow::RecipeEditor => recipe_editor(ctx, &driver).await,
        Flow::Logboek => logboek(ctx, &driver).await,
        Flow::RecipeFlour => recipe_flour(ctx, &driver).await,
        Flow::IngredientAutosave => ingredient_autosave(ctx, &driver).await,
        Flow::RecipeImport => recipe_import(ctx, &driver).await,
        Flow::RecipeImportSections => recipe_import_sections(ctx, &driver).await,
        Flow::RecipeImportPaste => recipe_import_paste(ctx, &driver).await,
        Flow::RecipeLineSwap => recipe_line_swap(ctx, &driver).await,
        Flow::ProductPhoto => product_photo(ctx, &driver).await,
        Flow::ProductVariants => product_variants(ctx, &driver).await,
    };
    let quit = driver.quit().await;
    result?;
    quit?;
    Ok(())
}

/// A paid order, as the webhook left it.
struct Paid {
    order: i64,
    payment: Payment,
}

/// The tile shows the kitchen-wide may-contain list minus what the loaf contains (F10,
/// ADR 0038): the seed approves gluten and nuts and the loaf has gluten, so the only trace
/// is nuts.
async fn kitchen_traces_shown(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    wait_for_text(driver, ".product-tile", &ctx.t("allergen-may-contain")?).await?;
    let traces = driver
        .find_all(By::Css(".product-tile .allergen-badge-may > span"))
        .await?;
    let mut shown = Vec::new();
    for badge in traces {
        shown.push(badge.text().await?);
    }
    if shown != [ctx.t("allergen-nuts")?] {
        return Err(format!("kitchen traces on the tile: {shown:?}").into());
    }
    Ok(())
}

/// Orders two loaves on `drop` as `email` (typed as 3, then one less with the stepper),
/// with `donation` as the donation choice if given, pays in the mock and sends the webhook.
/// With `audit`, it opens the drop from the Bread Drops list, and axe-core checks the home
/// page, that list, the drop and checkout.
async fn order_and_pay(
    ctx: &Ctx,
    driver: &WebDriver,
    drop: &OpenDrop,
    email: &str,
    donation: Option<&str>,
    audit: bool,
) -> Result<Paid, Error> {
    let (order, payment) = to_mollie(ctx, driver, drop, email, donation, audit).await?;
    let id = payment.id.as_str();
    ctx.mollie.pay(id);
    let status = ctx.mollie.notify(id, &ctx.server).await?;
    if status != 200 {
        return Err(format!("the webhook answered {status}").into());
    }
    // Checked before any status page opens: that page asks Mollie itself and would settle
    // the payment even if the webhook did not.
    let after = ctx.order_status(order).await?;
    if after != OrderStatus::Paid {
        return Err(format!("after the webhook the order is {after:?}").into());
    }
    Ok(Paid { order, payment })
}

/// [`order_and_pay`] up to Mollie's checkout: the order and its payment in the mock.
async fn to_mollie(
    ctx: &Ctx,
    driver: &WebDriver,
    drop: &OpenDrop,
    email: &str,
    donation: Option<&str>,
    audit: bool,
) -> Result<(i64, Payment), Error> {
    if audit {
        driver.goto(ctx.url("/")).await?;
        axe(ctx, driver, "home").await?;
        driver.goto(ctx.url("/drops")).await?;
        axe(ctx, driver, "Bread Drops").await?;
        click(
            driver,
            &format!(".drop-rows a[href=\"/drops/{}\"]", drop.day),
        )
        .await?;
    } else {
        driver
            .goto(ctx.url(&format!("/drops/{}", drop.day)))
            .await?;
    }
    wait_for_text(driver, ".product-name", &drop.product_name).await?;
    kitchen_traces_shown(ctx, driver).await?;
    if audit {
        axe(ctx, driver, "drop").await?;
    }
    let qty = format!("#aantal-{}", drop.product);
    fill(driver, &qty, "3").await?;
    click(driver, "form.product-order .stepper-button[data-step=down]").await?;
    let stepped = driver.find(By::Css(&qty)).await?.prop("value").await?;
    if stepped.as_deref() != Some("2") {
        return Err(format!("the stepper went from 3 to {stepped:?}, not 2").into());
    }
    click(driver, "form.product-order button[type=submit]").await?;
    wait_for_text(
        driver,
        &format!("#melding-{}", drop.product),
        &ctx.t("cart-added")?,
    )
    .await?;
    wait_for_text(driver, "#mandje-link .site-nav-count", "2").await?;
    wait_for_text(driver, "#mandje", &drop.product_name).await?;
    click(driver, "#mandje a.button-primary").await?;

    wait_for_text(driver, "h1", &ctx.t("checkout-title")?).await?;
    if audit {
        axe(ctx, driver, "checkout").await?;
    }
    fill(driver, "#naam", CUSTOMER_NAME).await?;
    fill(driver, "#email", email).await?;
    click(driver, "label[for=ophaalmoment-1]").await?;
    if let Some(value) = donation {
        choose(driver, "#donatie", value).await?;
    }
    if audit {
        for count in [1, 2] {
            driver
                .find(By::Css("#mandje summary"))
                .await?
                .send_keys(Key::Enter)
                .await?;
            let button = format!(
                "#mandje button[name=wijzig][value=\"{}:{count}\"]",
                drop.product
            );
            fits_a_phone(driver, "checkout edits").await?;
            driver
                .find(By::Css(&button))
                .await?
                .send_keys(Key::Enter)
                .await?;
            wait_for_text(driver, "#mandje-link .site-nav-count", &count.to_string()).await?;
            let preserved = driver.find(By::Css("#email")).await?.prop("value").await?;
            if preserved.as_deref() != Some(email) {
                return Err("checkout edit lost the email address".into());
            }
        }
    }
    // Firefox cannot load the checkout page, so the click reports an error page; the URL
    // check below decides whether the server sent the customer to Mollie.
    let submitted = driver
        .find(By::Css("button[form=afrekenen]"))
        .await?
        .click()
        .await;
    let checkout = match wait_for("the Mollie checkout", || async {
        let url = driver.current_url().await?;
        Ok(checkout_url(url.as_str()))
    })
    .await
    {
        Ok(url) => url,
        Err(err) => return Err(submitted.err().map_or(err, Into::into)),
    };
    let id = checkout.trim_start_matches(CHECKOUT_BASE);
    let payment = ctx
        .mollie
        .payment(id)
        .ok_or_else(|| format!("the mock has no payment {id}"))?;
    if payment.value != "9.00" {
        return Err(format!("two loaves should cost 9.00, Mollie got {}", payment.value).into());
    }
    let order = payment
        .metadata
        .get("order_id")
        .and_then(Value::as_i64)
        .ok_or("the payment has no order_id")?;
    Ok((order, payment))
}

/// The confirmation email of `order`: recipient, subject and text.
async fn confirmation(ctx: &Ctx, order: i64) -> Result<(String, String, String), Error> {
    wait_for("the confirmation email", || async {
        Ok(sqlx::query_as(
            "SELECT to_address, subject, text_body FROM email_outbox
             WHERE kind = 'order_confirmation' AND dedupe_key = $1",
        )
        .bind(format!("order-confirmation:{order}"))
        .fetch_optional(&ctx.pool)
        .await?)
    })
    .await
}

/// The first link in `text` to `path_prefix` (such as `/inloggen/`), on the test server.
fn link_in(server: &str, text: &str, path_prefix: &str) -> Result<String, Error> {
    let link = text
        .split_whitespace()
        .find(|word| word.starts_with("https://") && word.contains(path_prefix))
        .ok_or_else(|| format!("no {path_prefix} link in:\n{text}"))?;
    let link = link.trim_end_matches(['.', ',', ')', '>', '"']);
    Ok(on_server(link, server)?.to_string())
}

async fn staff_sign_in(ctx: &Ctx, driver: &WebDriver, staff: i64) -> Result<(), Error> {
    driver.goto(ctx.url("/staff/login")).await?;
    wait_for_text(driver, "h2", &ctx.staff_t("staff-dev-login-title")?).await?;
    fill(driver, "#staff_id", &staff.to_string()).await?;
    click(
        driver,
        "form[action=\"/staff/dev-login\"] button[type=submit]",
    )
    .await?;
    wait_for_text(driver, "h1", &ctx.staff_t("vandaag-title")?).await
}

async fn buy_a_loaf(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let drop = seed::open_drop(&ctx.pool).await?;
    let email = seed::customer_email("koop");
    let Paid { order, payment } = order_and_pay(ctx, driver, &drop, &email, None, true).await?;
    let (to, subject, body) = confirmation(ctx, order).await?;
    let mut conn = ctx.pool.acquire().await?;
    let details = orders::details(&mut conn, OrderId::new(order)).await?;
    let zone = i18n::Amsterdam::new();
    let (starts, ends) = (details.pickup.starts, details.pickup.ends);
    let mut args = FluentArgs::new();
    args.set("number", details.order.number.to_string());
    args.set("day", ctx.i18n.short_date(zone.date(starts)));
    args.set("range", zone.time_range(starts, ends)?);
    let checks = [
        (to == email, "is sent to the customer"),
        (
            subject
                == ctx
                    .i18n
                    .t("email-order-confirmation-subject", Some(&args))?,
            "names the order number and the pickup",
        ),
        (
            body.contains(&ctx.t_with("email-greeting", "name", CUSTOMER_NAME.to_owned())?),
            "greets the customer",
        ),
        (
            body.contains(&payment.redirect_url),
            "links to the status page",
        ),
    ];
    for (ok, what) in checks {
        if !ok {
            return Err(format!("the confirmation {what}: {subject}\n{body}").into());
        }
    }
    driver
        .goto(on_server(&payment.redirect_url, &ctx.server)?.as_str())
        .await?;
    wait_for_text(driver, "#bestelstatus", &ctx.t("order-status-paid")?).await?;
    axe(ctx, driver, "order status").await?;
    order_again(ctx, driver, &drop).await
}

/// "Bestel hetzelfde" on the drop the browser just bought from: the basket fills with
/// the paid order.
async fn order_again(ctx: &Ctx, driver: &WebDriver, drop: &OpenDrop) -> Result<(), Error> {
    driver
        .goto(ctx.url(&format!("/drops/{}", drop.day)))
        .await?;
    wait_for_text(driver, "#bestel-hetzelfde", &ctx.t("again-button")?).await?;
    axe(ctx, driver, "order again").await?;
    click(driver, "#bestel-hetzelfde button[type=submit]").await?;
    wait_for_text(driver, "#mandje", &ctx.t("again-filled")?).await?;
    wait_for_text(driver, "#mandje", &drop.product_name).await
}

async fn pay_again(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let drop = seed::open_drop(&ctx.pool).await?;
    let email = seed::customer_email("opnieuw");
    let (order, first) = to_mollie(ctx, driver, &drop, &email, None, false).await?;
    ctx.mollie.fail(&first.id);
    let status = ctx.mollie.notify(&first.id, &ctx.server).await?;
    if status != 200 {
        return Err(format!("the webhook answered {status}").into());
    }
    driver
        .goto(on_server(&first.redirect_url, &ctx.server)?.as_str())
        .await?;
    wait_for_text(driver, "#bestelstatus button", &ctx.t("order-pay-again")?).await?;
    axe(ctx, driver, "failed payment").await?;
    let submitted = driver
        .find(By::Css("#bestelstatus form button[type=submit]"))
        .await?
        .click()
        .await;
    let checkout = match wait_for("the second Mollie checkout", || async {
        let url = driver.current_url().await?;
        Ok(checkout_url(url.as_str()))
    })
    .await
    {
        Ok(url) => url,
        Err(err) => return Err(submitted.err().map_or(err, Into::into)),
    };
    let second = checkout.trim_start_matches(CHECKOUT_BASE);
    if second == first.id {
        return Err("paying again reused the failed payment".into());
    }
    ctx.mollie.pay(second);
    let status = ctx.mollie.notify(second, &ctx.server).await?;
    if status != 200 {
        return Err(format!("the webhook answered {status}").into());
    }
    let after = ctx.order_status(order).await?;
    if after != OrderStatus::Paid {
        return Err(format!("after the second payment the order is {after:?}").into());
    }
    driver
        .goto(on_server(&first.redirect_url, &ctx.server)?.as_str())
        .await?;
    wait_for_text(driver, "#bestelstatus", &ctx.t("order-status-paid")?).await
}

async fn staff_bake_day(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let basics = seed::basics(&ctx.pool).await?;
    staff_sign_in(ctx, driver, basics.owner).await?;
    axe(ctx, driver, "Vandaag").await?;

    driver.goto(ctx.url("/staff/bake-days/new")).await?;
    wait_for_text(driver, "h1", &ctx.staff_t("day-new")?).await?;
    set_value(driver, "#date", &seed::drop_date()?.to_string()).await?;
    choose(driver, "#location_id", &basics.location.to_string()).await?;
    choose(driver, "#charity_id", &basics.charity.to_string()).await?;
    click(
        driver,
        "form[action=\"/staff/bake-days/new\"] button[type=submit]",
    )
    .await?;
    let day: i64 = wait_for("the Bread Drops list naming the new one", || async {
        let url = driver.current_url().await?;
        Ok((url.path() == "/staff/bake-days")
            .then(|| {
                url.query_pairs()
                    .find(|(key, _)| key == "toegevoegd")
                    .and_then(|(_, id)| id.parse().ok())
            })
            .flatten())
    })
    .await?;
    let date = ctx.english.long_date(seed::drop_date()?);
    wait_for_text(driver, ".table-row-saved", &date).await?;
    axe(ctx, driver, "Bread Drops after a save").await?;
    let page = format!("/staff/bake-days/{day}");
    driver.goto(ctx.url(&page)).await?;
    wait_for_text(driver, "main", &ctx.staff_t("day-status-draft")?).await?;
    axe(ctx, driver, "bake day").await?;

    choose(driver, "#product_id", &basics.product.to_string()).await?;
    fill(driver, "#max_qty", "12").await?;
    click(driver, "button[form=\"aanbod-nieuw\"]").await?;
    max_qty_is(ctx, day, basics.product, 12).await?;

    let row = format!("#aanbod-{}", basics.product);
    let limit = format!("#max_qty_{}", basics.product);
    driver.goto(ctx.url(&page)).await?;
    wait_for_text(driver, &row, &basics.product_name).await?;
    set_value(driver, &limit, "15").await?;
    driver
        .find(By::Css(&limit))
        .await?
        .send_keys(Key::Enter)
        .await?;
    max_qty_is(ctx, day, basics.product, 15).await?;
    wait_for_text(driver, "#status", &ctx.staff_t("saved")?).await?;
    axe(ctx, driver, "bake day range").await?;
    fits_a_phone(driver, "the bake day with its range").await?;

    driver.goto(ctx.url(&page)).await?;
    click(driver, "button[data-dialog-open=\"day-open\"]").await?;
    wait_for("the open dialog", || async {
        Ok(driver.find(By::Css("dialog#day-open[open]")).await.ok())
    })
    .await?;
    click(driver, "dialog#day-open button[type=submit]").await?;
    wait_for("the bake day to open", || async {
        let status: String = sqlx::query_scalar("SELECT status FROM bake_day WHERE id = $1")
            .bind(day)
            .fetch_one(&ctx.pool)
            .await?;
        Ok((status == "open").then_some(()))
    })
    .await?;
    driver.goto(ctx.url(&page)).await?;
    wait_for_text(driver, "main", &ctx.staff_t("day-status-open")?).await?;

    driver.goto(ctx.url(&format!("/drops/{day}"))).await?;
    wait_for_text(driver, ".product-name", &basics.product_name).await
}

async fn staff_email_login(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let tag = seed::unique();
    let email = format!("bakker-{tag}@example.org");
    sqlx::query(
        "INSERT INTO staff_user (oidc_sub, name, email, role) VALUES ($1, $2, $3, 'baker')",
    )
    .bind(format!("e2e-email-{tag}"))
    .bind(format!("Bakker {tag}"))
    .bind(&email)
    .execute(&ctx.pool)
    .await?;

    driver.goto(ctx.url("/staff/login")).await?;
    wait_for_text(driver, "h1", &ctx.staff_t("staff-login-title")?).await?;
    axe(ctx, driver, "staff sign-in").await?;
    fill(driver, "#email", &email).await?;
    click(driver, "form[action=\"/staff/login\"] button[type=submit]").await?;
    wait_for_text(driver, "h1", &ctx.staff_t("staff-login-sent-title")?).await?;

    let body: String = wait_for("the staff sign-in email", || async {
        Ok(sqlx::query_scalar(
            "SELECT text_body FROM email_outbox
             WHERE kind = 'staff_login_link' AND to_address = $1",
        )
        .bind(&email)
        .fetch_optional(&ctx.pool)
        .await?)
    })
    .await?;
    driver
        .goto(link_in(&ctx.server, &body, "/staff/login/link/")?)
        .await?;
    wait_for_text(driver, "h1", &ctx.staff_t("staff-login-link-title")?).await?;
    axe(ctx, driver, "staff sign-in link").await?;
    click(driver, "main form button[type=submit]").await?;
    wait_for_text(driver, "h1", &ctx.staff_t("staff-passkeys-title")?).await?;
    axe(ctx, driver, "staff passkeys").await?;
    click(driver, "main a[href=\"/staff\"]").await?;
    wait_for_text(driver, "h1", &ctx.staff_t("vandaag-title")?).await
}

async fn customer_login(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let email = seed::customer_email("login");
    seed::customer(&ctx.pool, &email).await?;

    driver.goto(ctx.url("/inloggen")).await?;
    wait_for_text(driver, "h1", &ctx.t("account-login-title")?).await?;
    fill(driver, "#email", &email).await?;
    click(driver, "form[action=\"/inloggen\"] button[type=submit]").await?;
    wait_for_text(driver, "h1", &ctx.t("account-check-title")?).await?;

    let body: String = wait_for("the login link email", || async {
        Ok(sqlx::query_scalar(
            "SELECT text_body FROM email_outbox WHERE kind = 'login_link' AND to_address = $1",
        )
        .bind(&email)
        .fetch_optional(&ctx.pool)
        .await?)
    })
    .await?;
    driver
        .goto(link_in(&ctx.server, &body, "/inloggen/")?)
        .await?;
    wait_for_text(driver, "h1", &ctx.t("account-link-title")?).await?;
    click(driver, "main form button[type=submit]").await?;

    wait_for_text(driver, "h1", &ctx.t("account-orders-title")?).await?;
    wait_for_text(
        driver,
        "main",
        &ctx.t_with("account-orders-signed-in-as", "email", email.clone())?,
    )
    .await?;
    axe(ctx, driver, "Mijn bestellingen").await?;

    click(driver, "form[action=\"/uitloggen\"] button[type=submit]").await?;
    wait_for("the home page", || async {
        Ok((path(driver).await? == "/").then_some(()))
    })
    .await?;
    driver.goto(ctx.url("/mijn-bestellingen")).await?;
    wait_for_text(driver, "h1", &ctx.t("account-login-title")?).await
}

async fn choose_charity(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let drop = seed::open_drop(&ctx.pool).await?;
    let other = seed::charity(
        &mut *ctx.pool.acquire().await?,
        &format!("Ander doel {}", seed::unique()),
    )
    .await?;
    let email = seed::customer_email("doel");
    let Paid { order, .. } =
        order_and_pay(ctx, driver, &drop, &email, Some("bewaren"), false).await?;
    let (_, _, body) = confirmation(ctx, order).await?;

    driver
        .goto(link_in(&ctx.server, &body, "/donatie/kies/")?)
        .await?;
    wait_for_text(driver, "h1", &ctx.t("donation-choose-title")?).await?;
    choose(driver, "#goed-doel", &other.to_string()).await?;
    click(driver, "main form button[type=submit]").await?;
    wait_for_text(driver, "h1", &ctx.t("donation-chosen-title")?).await?;

    let (charity, status): (Option<i64>, String) =
        sqlx::query_as("SELECT charity_id, status FROM donation_allocation WHERE order_id = $1")
            .bind(order)
            .fetch_one(&ctx.pool)
            .await?;
    if charity != Some(other) || status != "earmarked" {
        return Err(format!(
            "the donation should go to charity {other}, it has {charity:?} ({status})"
        )
        .into());
    }
    Ok(())
}

async fn sick_day_cancel(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let drop = seed::open_drop(&ctx.pool).await?;
    let email = seed::customer_email("ziek");
    let Paid { order, payment } = order_and_pay(ctx, driver, &drop, &email, None, false).await?;

    staff_sign_in(ctx, driver, drop.owner).await?;
    let page = format!("/staff/bake-days/{}/cancel", drop.day);
    driver.goto(ctx.url(&page)).await?;
    fill(driver, "#bericht", "Sorry, de bakker is ziek.").await?;
    click(
        driver,
        &format!("form[action=\"{page}\"] button[type=submit]"),
    )
    .await?;
    wait_for_text(driver, "main", &ctx.staff_t("staff-sick-day-cancelled")?).await?;
    wait_for_text(driver, "main", &ctx.staff_t("staff-sick-day-all-done")?).await?;

    let refunds = ctx
        .mollie
        .payment(&payment.id)
        .map(|p| p.refunds)
        .unwrap_or_default();
    if refunds != ["9.00"] {
        return Err(format!("Mollie should have one refund of 9.00, it has {refunds:?}").into());
    }
    let (to, body): (String, String) = wait_for("the sick-day email", || async {
        Ok(sqlx::query_as(
            "SELECT to_address, text_body FROM email_outbox
             WHERE kind = 'sick_day_cancelled' AND dedupe_key = $1",
        )
        .bind(format!("sick-day:{order}"))
        .fetch_optional(&ctx.pool)
        .await?)
    })
    .await?;
    if to != email || !body.contains("Sorry, de bakker is ziek.") {
        return Err(format!("the sick-day email to {to} lacks the message:\n{body}").into());
    }
    let after = ctx.order_status(order).await?;
    if after != OrderStatus::Refunded && after != OrderStatus::Cancelled {
        return Err(format!("after the cancel the order is {after:?}").into());
    }
    Ok(())
}

async fn pickup_list(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let drop = seed::open_drop(&ctx.pool).await?;
    let email = seed::customer_email("ophalen");
    let Paid { order, .. } = order_and_pay(ctx, driver, &drop, &email, None, false).await?;

    staff_sign_in(ctx, driver, drop.owner).await?;
    axe(ctx, driver, "Vandaag with a Bread Drop").await?;
    driver
        .goto(ctx.url(&format!("/staff/bake-days/{}/pickup-list", drop.day)))
        .await?;
    let card = format!("article#bestelling-{order}");
    wait_for_text(driver, &card, CUSTOMER_NAME).await?;
    axe(ctx, driver, "pickup list").await?;
    click(driver, "#remaining").await?;
    wait_for("the pickup filter to apply", || async {
        Ok(driver
            .current_url()
            .await?
            .as_str()
            .contains("remaining=ja")
            .then_some(()))
    })
    .await?;

    let wait_status = |want: OrderStatus| async move {
        wait_for(&format!("the order to be {want:?}"), || async {
            Ok((ctx.order_status(order).await? == want).then_some(()))
        })
        .await
    };
    click(driver, &format!("{card} form button[type=submit]")).await?;
    wait_status(OrderStatus::PickedUp).await?;
    wait_for_text(driver, &card, &ctx.staff_t("pickup-list-status-picked-up")?).await?;
    wait_for_text(driver, &card, &ctx.staff_t("lists-undo")?).await?;

    click(driver, &format!("{card} form button[type=submit]")).await?;
    wait_status(OrderStatus::Paid).await?;
    wait_for_text(driver, &card, &ctx.staff_t("pickup-list-status-paid")?).await
}

async fn gallery_is_accessible(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    driver.goto(ctx.url("/gallery")).await?;
    wait_for_text(driver, "h1", &ctx.t("gallery-title")?).await?;
    axe(ctx, driver, "gallery").await
}

/// On a phone: Enter saves a percentage and the dough weight follows, Escape puts a cell
/// back, and a line is added by typing its name (F14). axe-core checks both modes.
async fn recipe_editor(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let recipe = seed::recipe(&ctx.pool).await?;
    let stored = async |position: i32| -> Result<i32, Error> {
        Ok(sqlx::query_scalar(
            "SELECT bakers_pct_x1000 FROM recipe_line
             WHERE recipe_version_id = $1 AND position = $2",
        )
        .bind(recipe.version)
        .bind(position)
        .fetch_one(&ctx.pool)
        .await?)
    };
    staff_sign_in(ctx, driver, recipe.owner).await?;
    driver
        .goto(ctx.url(&format!("{}/edit?gewicht=1670", recipe.path)))
        .await?;
    wait_for_text(driver, "#receptuur tfoot", "1,670").await?;
    axe(ctx, driver, "recipe edit").await?;

    // Typing fires change events on its own; a value set by script does not.
    set_value(driver, "#pct-1", "70").await?;
    driver
        .find(By::Css("#pct-1"))
        .await?
        .send_keys(Key::Enter)
        .await?;
    wait_for_text(driver, "#receptuur tfoot", "1,720").await?;
    if stored(1).await? != 70_000 {
        return Err("Enter did not save the water percentage".into());
    }

    let salt = driver.find(By::Css("#pct-2")).await?;
    salt.click().await?;
    salt.send_keys("9").await?;
    salt.send_keys(Key::Escape).await?;
    salt.send_keys(Key::Tab).await?;
    let value = driver.find(By::Css("#pct-2")).await?.prop("value").await?;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    if value.as_deref() != Some("2") || stored(2).await? != 2_000 {
        return Err(format!("Escape left {value:?} in the salt cell").into());
    }

    fill(driver, "#add-q", &recipe.seeds_name).await?;
    let suggestion = format!("#suggesties button[value=\"i{}\"]", recipe.seeds);
    wait_for("the type-ahead suggestion", || async {
        Ok(driver.find(By::Css(&suggestion)).await.ok().map(|_| ()))
    })
    .await?;
    fill(driver, "#add-pct", "5").await?;
    click(driver, &suggestion).await?;
    wait_for_text(driver, "#receptuur tfoot", "1,770").await?;

    click(driver, "#werkwijze input[value=\"steps\"] + button").await?;
    fill(driver, "#stap-nieuw-naam", "Autolyse").await?;
    fill(driver, "#stap-nieuw-duur", "30").await?;
    click(driver, "#werkwijze .method-add button[type=\"submit\"]").await?;
    wait_for("the saved step", || async {
        Ok(driver.find(By::Css("#stap-0-naam")).await.ok().map(|_| ()))
    })
    .await?;
    axe(ctx, driver, "recipe steps edit").await?;

    set_value(driver, "#stap-0-duur", "45").await?;
    driver
        .find(By::Css("#stap-0-duur"))
        .await?
        .send_keys(Key::Enter)
        .await?;
    wait_for("the duration saved from its cell", || async {
        let minutes: Option<i32> = sqlx::query_scalar(
            "SELECT duration_min FROM recipe_step WHERE recipe_version_id = $1 AND position = 0",
        )
        .bind(recipe.version)
        .fetch_one(&ctx.pool)
        .await?;
        Ok((minutes == Some(45)).then_some(()))
    })
    .await?;

    driver
        .goto(ctx.url(&format!("{}?gewicht=1770&start=21:00", recipe.path)))
        .await?;
    wait_for_text(driver, "#receptuur tfoot", "1,770").await?;
    wait_for_text(driver, "#werkwijze .method-end", "21:45").await?;
    axe(ctx, driver, "recipe").await?;
    product_cost(ctx, driver, &recipe).await
}

/// The recipe in use for the basics' product, with a price per ingredient that went up
/// today: the cost page shows its margin, breakdown and history (F16a).
async fn product_cost(ctx: &Ctx, driver: &WebDriver, recipe: &seed::Recipe) -> Result<(), Error> {
    sqlx::query("UPDATE recipe SET current_version_id = $2 WHERE id = $1")
        .bind(recipe.recipe)
        .bind(recipe.version)
        .execute(&ctx.pool)
        .await?;
    sqlx::query("UPDATE product SET recipe_id = $1 WHERE id = $2")
        .bind(recipe.recipe)
        .bind(recipe.product)
        .execute(&ctx.pool)
        .await?;
    recipe_pieces(ctx, driver, recipe).await?;
    sqlx::query(
        "INSERT INTO ingredient_price (ingredient_id, price_per_kg_cents, valid_from, created_at)
         SELECT l.ingredient_id, 100 + p.step * 20, current_date - 7 * (1 - p.step), now()
         FROM recipe_line l, (VALUES (0), (1)) AS p(step)
         WHERE l.recipe_version_id = $1 AND l.ingredient_id IS NOT NULL",
    )
    .bind(recipe.version)
    .execute(&ctx.pool)
    .await?;
    driver
        .goto(ctx.url(&format!("/staff/costing/products/{}", recipe.product)))
        .await?;
    wait_for_text(driver, "#opbouw", &ctx.staff_t("margin-group-flour")?).await?;
    wait_for_text(
        driver,
        "#kostprijsgeschiedenis-caption",
        &ctx.staff_t("margin-history-caption")?,
    )
    .await?;
    axe(ctx, driver, "product cost").await
}

/// Scaling by pieces of the product (900 g of dough each) shows the dough weight it comes to;
/// scaling by weight again empties the pieces. Every form on the page posts the new weight.
async fn recipe_pieces(ctx: &Ctx, driver: &WebDriver, recipe: &seed::Recipe) -> Result<(), Error> {
    driver
        .goto(ctx.url(&format!("{}/edit?gewicht=1770", recipe.path)))
        .await?;
    wait_for_text(driver, "#receptuur tfoot", "1,770").await?;
    fill(driver, "#stuks", "2").await?;
    wait_for_text(driver, "#receptuur tfoot", "1,800").await?;
    weights_in_sync(driver, "1800").await?;
    fill(driver, "#gewicht", "1600").await?;
    wait_for_text(driver, "#receptuur tfoot", "1,600").await?;
    weights_in_sync(driver, "1600").await?;
    let pieces = driver.find(By::Css("#stuks")).await?.prop("value").await?;
    if pieces.as_deref() != Some("") {
        return Err(format!("scaled by weight, the pieces still show {pieces:?}").into());
    }
    Ok(())
}

/// The weight field and the hidden weight of every form show `grams`.
async fn weights_in_sync(driver: &WebDriver, grams: &str) -> Result<(), Error> {
    wait_for(&format!("every dough weight at {grams}"), || async {
        let values = driver
            .execute(
                "return [...document.querySelectorAll('input[name=gewicht]')].map((i) => i.value);",
                Vec::new(),
            )
            .await?
            .json()
            .clone();
        let values: Vec<String> = serde_json::from_value(values)?;
        Ok((values.len() > 1 && values.iter().all(|v| v == grams)).then_some(()))
    })
    .await
}

/// On a laptop: rye from 20% to 30% takes the wheat to 70%, the main flour stays 100%, and
/// "Uitrekenen" is not there with JavaScript on: the table recalculates by itself. Rye typed
/// as 24.75% is saved as 24.8% and leaves the wheat at 75.2%; the inputs fit such values
/// on a laptop and a phone.
async fn recipe_flour(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let recipe = seed::flour_recipe(&ctx.pool).await?;
    staff_sign_in(ctx, driver, recipe.owner).await?;
    driver
        .goto(ctx.url(&format!("{}/edit?gewicht=1700", recipe.path)))
        .await?;
    wait_for_text(driver, "#receptuur tfoot", "1,700").await?;
    if !driver
        .find_all(By::Css(".recipe-scale-submit"))
        .await?
        .is_empty()
    {
        return Err("Uitrekenen shows with JavaScript on".into());
    }
    axe(ctx, driver, "recipe with two flours").await?;

    set_value(driver, "#pct-1", "30").await?;
    driver
        .find(By::Css("#pct-1"))
        .await?
        .send_keys(Key::Enter)
        .await?;
    wait_for("the wheat at 70%", || async {
        let value = settled_value(driver, "#pct-0").await?;
        Ok((value.as_deref() == Some("70")).then_some(()))
    })
    .await?;
    let stored: Vec<i32> = sqlx::query_scalar(
        "SELECT bakers_pct_x1000 FROM recipe_line WHERE recipe_version_id = $1 ORDER BY position",
    )
    .bind(recipe.version)
    .fetch_all(&ctx.pool)
    .await?;
    if stored != [70_000, 30_000, 70_000] {
        return Err(format!("stored {stored:?} after the rye edit").into());
    }
    axe(ctx, driver, "recipe after a flour edit").await?;

    set_value(driver, "#pct-1", "24.75").await?;
    driver
        .find(By::Css("#pct-1"))
        .await?
        .send_keys(Key::Enter)
        .await?;
    wait_for("the wheat at 75.2%", || async {
        let value = settled_value(driver, "#pct-0").await?;
        Ok((value.as_deref() == Some("75.2")).then_some(()))
    })
    .await?;
    inputs_fit(driver, "on a laptop").await?;
    driver.set_window_rect(0, 0, PHONE.0, PHONE.1).await?;
    inputs_fit(driver, "on a phone").await?;
    driver.set_window_rect(0, 0, LAPTOP.0, LAPTOP.1).await?;

    let weight = driver.find(By::Css("#gewicht")).await?;
    weight.clear().await?;
    weight.send_keys("2000").await?;
    weight.send_keys(Key::Enter).await?;
    wait_for_text(driver, "#receptuur tfoot", "2,000").await?;
    weights_in_sync(driver, "2000").await?;

    for page in [
        recipe.path.clone(),
        format!("/staff/recipes/{}", recipe.recipe),
    ] {
        driver.goto(ctx.url(&page)).await?;
        wait_for_text(driver, "#berekend", &ctx.staff_t("recipe-wholegrain")?).await?;
        wait_for_text(driver, "#berekend", "25%").await?;
        fits_a_phone(driver, &format!("{page} with its wholegrain share")).await?;
    }
    Ok(())
}

/// On a phone: the rye line's pencil opens by keyboard, the type-ahead finds the wholemeal
/// rye and choosing it swaps the line in place at the same percentage and grams (F14).
async fn recipe_line_swap(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let recipe = seed::flour_recipe(&ctx.pool).await?;
    let (wholemeal, wholemeal_name) = seed::flour(&ctx.pool, "Roggevolkorenmeel").await?;
    staff_sign_in(ctx, driver, recipe.owner).await?;
    driver
        .goto(ctx.url(&format!("{}/edit?gewicht=1700", recipe.path)))
        .await?;
    wait_for_text(driver, "#receptuur tfoot", "1,700").await?;
    driver
        .find(By::Css("details:has(#wissel-1) > summary"))
        .await?
        .send_keys(Key::Enter)
        .await?;
    fill(driver, "#wissel-1", &wholemeal_name).await?;
    let suggestion = format!("#wissel-1-suggesties button[value=\"i{wholemeal}\"]");
    wait_for("the swap suggestion", || async {
        Ok(driver.find(By::Css(&suggestion)).await.ok().map(|_| ()))
    })
    .await?;
    axe(ctx, driver, "recipe line swap open").await?;
    fits_a_phone(driver, "the recipe edit page with a swap open").await?;
    driver.set_window_rect(0, 0, PHONE.0, PHONE.1).await?;
    click(driver, &suggestion).await?;
    wait_for_text(
        driver,
        "#receptuur tbody:nth-of-type(2) .recipe-name-line",
        &wholemeal_name,
    )
    .await?;
    let stored: Vec<(Option<i64>, i32)> = sqlx::query_as(
        "SELECT ingredient_id, bakers_pct_x1000 FROM recipe_line
         WHERE recipe_version_id = $1 ORDER BY position",
    )
    .bind(recipe.version)
    .fetch_all(&ctx.pool)
    .await?;
    if stored.get(1) != Some(&(Some(wholemeal), 20_000)) {
        return Err(format!("stored {stored:?} after the swap").into());
    }
    let grams = driver.find(By::Css("#gram-1")).await?.prop("value").await?;
    if grams.as_deref() != Some("200") {
        return Err(format!("the swapped line shows {grams:?} g").into());
    }
    wait_for_text(driver, "#receptuur tfoot", "1,700").await?;
    axe(ctx, driver, "recipe after a swap").await
}
/// On a phone the page does not scroll sideways; tables may, inside their wrapper. Headless
/// Firefox keeps its window at least 500px wide, so the page width alone misses a table
/// that only gets too wide at 390px. The second check finds that at any width: an
/// absolutely positioned element in a scroll container must be placed relative to that
/// container, or the container does not clip it and it widens the page.
async fn fits_a_phone(driver: &WebDriver, what: &str) -> Result<(), Error> {
    driver.set_window_rect(0, 0, PHONE.0, PHONE.1).await?;
    let problems = driver
        .execute(
            "const problems = [];
             const page = document.documentElement;
             if (page.scrollWidth > page.clientWidth) problems.push(`page ${page.scrollWidth}`);
             for (const el of document.querySelectorAll('main *')) {
               if (getComputedStyle(el).position !== 'absolute' || !el.offsetParent) continue;
               let box = el.parentElement;
               while (box && box !== document.body && getComputedStyle(box).overflowX === 'visible') {
                 box = box.parentElement;
               }
               if (box && box !== document.body && !box.contains(el.offsetParent)) {
                 problems.push(`${el.tagName} ${el.textContent.trim()} escapes ${box.className}`);
               }
             }
             return problems;",
            Vec::new(),
        )
        .await;
    driver.set_window_rect(0, 0, LAPTOP.0, LAPTOP.1).await?;
    let problems = problems?.json().clone();
    match problems.as_array() {
        Some(problems) if problems.is_empty() => Ok(()),
        _ => Err(format!("{what} scrolls sideways on a phone: {problems}").into()),
    }
}

/// Every recipe input shows its longest value, 100.000% or 99,999 g, whole, and the page does
/// not scroll sideways (the table may, inside its wrapper).
async fn inputs_fit(driver: &WebDriver, size: &str) -> Result<(), Error> {
    let cut = driver
        .execute(
            "const cut = [];
             for (const input of document.querySelectorAll('.recipe-input')) {
               const style = getComputedStyle(input);
               const room = input.getBoundingClientRect().width
                 - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight)
                 - parseFloat(style.borderLeftWidth) - parseFloat(style.borderRightWidth);
               for (const value of [input.value, '100.000', '99,999']) {
                 const probe = document.createElement('span');
                 probe.textContent = value;
                 for (const p of ['fontFamily', 'fontSize', 'fontWeight',
                   'fontVariantNumeric', 'letterSpacing']) probe.style[p] = style[p];
                 probe.style.position = 'absolute';
                 probe.style.whiteSpace = 'pre';
                 input.parentElement.appendChild(probe);
                 const width = probe.getBoundingClientRect().width;
                 probe.remove();
                 if (width > room) cut.push(`${input.id} ${value}: ${width} > ${room}`);
               }
             }
             const page = document.documentElement;
             if (page.scrollWidth > page.clientWidth) cut.push(`page ${page.scrollWidth}`);
             return cut;",
            Vec::new(),
        )
        .await?
        .json()
        .clone();
    match cut.as_array() {
        Some(cut) if cut.is_empty() => Ok(()),
        _ => Err(format!("recipe inputs {size} cut off: {cut}").into()),
    }
}

async fn ingredient_autosave(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let recipe = seed::recipe(&ctx.pool).await?;
    let tag = seed::unique();
    let stored = async |name: String| -> Result<Option<(String, Vec<String>)>, Error> {
        Ok(
            sqlx::query_as("SELECT supplier_name, allergens FROM ingredient WHERE name = $1")
                .bind(name)
                .fetch_optional(&ctx.pool)
                .await?,
        )
    };
    staff_sign_in(ctx, driver, recipe.owner).await?;

    driver.goto(ctx.url("/staff/ingredients")).await?;
    wait_for_text(driver, "h1", &ctx.staff_t("staff-nav-ingredients")?).await?;
    axe(ctx, driver, "ingredients").await?;
    driver.action_chain().send_keys("n").perform().await?;
    wait_for("Nieuw after the n key", || async {
        Ok((path(driver).await? == "/staff/ingredients/new").then_some(()))
    })
    .await?;
    let name = format!("Maanzaad {tag}");
    fill(driver, "#name", &name).await?;
    choose(driver, "#role", "other").await?;
    click(driver, "form.new-form button[type=\"submit\"]").await?;
    wait_for_text(driver, "#detail-titel", &name).await?;
    axe(ctx, driver, "ingredient").await?;

    fill(driver, "#supplier", &format!("Molen {tag}")).await?;
    driver
        .find(By::Css("#supplier"))
        .await?
        .send_keys(Key::Tab)
        .await?;
    wait_for("the supplier saved on leaving the field", || async {
        let row = stored(name.clone()).await?;
        Ok(row
            .filter(|(supplier, _)| *supplier == format!("Molen {tag}"))
            .map(|_| ()))
    })
    .await?;
    click(driver, "#allergen_sesame_seeds").await?;
    wait_for("the allergen saved on a click", || async {
        let row = stored(name.clone()).await?;
        Ok(row
            .filter(|(_, allergens)| allergens == &["sesame_seeds".to_owned()])
            .map(|_| ()))
    })
    .await?;

    // Clearing a field fires its change event, so this already sends the empty name.
    driver.find(By::Css("#name")).await?.clear().await?;
    wait_for_text(driver, "#toasts", &ctx.staff_t("ingredient-error-name")?).await?;
    wait_for_text(
        driver,
        "#veld-name .field-error",
        &ctx.staff_t("ingredient-error-name")?,
    )
    .await?;
    axe(ctx, driver, "ingredient with a refused save").await?;
    if stored(name.clone()).await?.is_none() {
        return Err("a refused name was stored".into());
    }
    let renamed = format!("Blauwmaanzaad {tag}");
    let name_field = driver.find(By::Css("#name")).await?;
    name_field.send_keys(&renamed).await?;
    name_field.send_keys(Key::Tab).await?;
    wait_for_text(driver, "#detail-titel", &renamed).await?;
    if driver.find(By::Css("#toast-veld-name")).await.is_ok() {
        return Err("the toast stayed after the name saved".into());
    }

    click(driver, ".inline-delete-link").await?;
    wait_for_text(
        driver,
        ".inline-delete-ask",
        &ctx.staff_t("inline-delete-ask")?,
    )
    .await?;
    axe(ctx, driver, "ingredient delete question").await?;
    click(driver, ".inline-delete-yes").await?;
    wait_for_text(driver, "#status", &ctx.staff_t("ingredient-deleted")?).await?;
    if stored(renamed).await?.is_some() {
        return Err("the ingredient is still there".into());
    }

    driver
        .action_chain()
        .key_down(Key::Control)
        .send_keys("k")
        .key_up(Key::Control)
        .perform()
        .await?;
    fill(driver, "#zoek-overal-q", &recipe.seeds_name).await?;
    wait_for_text(driver, "#zoek-overal-resultaten", &recipe.seeds_name).await?;
    axe(ctx, driver, "search everywhere").await
}

/// On a phone: Vandaag links to today's logboek page, where a note is added (F26).
async fn logboek(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let basics = seed::basics(&ctx.pool).await?;
    let text = format!("Logboek {}", seed::unique());
    staff_sign_in(ctx, driver, basics.owner).await?;
    click(driver, ".today-notes-title a").await?;
    wait_for_text(driver, "#log-add-title", &ctx.staff_t("logboek-add-title")?).await?;
    if !path(driver).await?.starts_with("/staff/logboek/") {
        return Err("the Vandaag link did not open a logboek day".into());
    }
    axe(ctx, driver, "logboek day").await?;

    fill(driver, "#note", &text).await?;
    fill(driver, "#temp", "21.5").await?;
    click(
        driver,
        "section[aria-labelledby=\"log-add-title\"] button[type=submit]",
    )
    .await?;
    wait_for_text(driver, ".log-lines", &text).await?;
    wait_for_text(driver, "[role=status]", &ctx.staff_t("saved")?).await?;
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM journal_entry WHERE note = $1 AND kitchen_temp_tenths_c = 215",
    )
    .bind(&text)
    .fetch_one(&ctx.pool)
    .await?;
    if stored != 1 {
        return Err(format!("{stored} entries saved for the note").into());
    }
    axe(ctx, driver, "logboek day with a note").await?;

    driver.goto(ctx.url("/staff/logboek")).await?;
    wait_for_text(driver, "h1", &ctx.staff_t("logboek-title")?).await?;
    wait_for("a day in the logboek list", || async {
        Ok(driver
            .find(By::Css(".log-days .log-day"))
            .await
            .ok()
            .map(|_| ()))
    })
    .await?;
    axe(ctx, driver, "logboek").await
}

/// Runs axe-core's WCAG 2.2 AA rules on the current page; any violation fails the flow.
async fn axe(ctx: &Ctx, driver: &WebDriver, page: &str) -> Result<(), Error> {
    let axe = std::fs::read_to_string(&ctx.axe_js)
        .map_err(|err| format!("{}: {err}", ctx.axe_js.display()))?;
    driver.execute(axe, Vec::new()).await?;
    let script = format!(
        "const done = arguments[arguments.length - 1];
         axe.run(document, {{ runOnly: {{ type: 'tag', values: {AXE_TAGS} }} }})
           .then(result => done({{ violations: result.violations.map(v => ({{
               id: v.id, impact: v.impact, help: v.help,
               nodes: v.nodes.map(n => n.target.join(' ')) }})) }}))
           .catch(err => done({{ error: String(err) }}));"
    );
    let result = driver.execute_async(script, Vec::new()).await?;
    let result = result.json();
    if let Some(error) = result.get("error") {
        return Err(format!("axe-core failed on the {page} page: {error}").into());
    }
    let violations = result
        .get("violations")
        .and_then(Value::as_array)
        .ok_or("axe-core returned no violations list")?;
    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} axe-core violations on the {page} page:\n{}",
            violations.len(),
            serde_json::to_string_pretty(violations)?
        )
        .into())
    }
}

/// The Mollie checkout URL the browser tried to open, also from Firefox's error page.
fn checkout_url(current: &str) -> Option<String> {
    let url = reqwest::Url::parse(current).ok()?;
    let target = if url.scheme() == "about" {
        url.query_pairs()
            .find(|(key, _)| key == "u")
            .map(|(_, value)| value.into_owned())?
    } else {
        url.to_string()
    };
    target.starts_with(CHECKOUT_BASE).then_some(target)
}

/// Waits until the range of `day` holds `product` with a maximum of `max`.
async fn max_qty_is(ctx: &Ctx, day: i64, product: i64, max: i32) -> Result<(), Error> {
    wait_for(&format!("a maximum of {max}"), || async {
        Ok(sqlx::query_scalar::<_, Option<i32>>(
            "SELECT max_qty FROM bake_day_product WHERE bake_day_id = $1 AND product_id = $2",
        )
        .bind(day)
        .bind(product)
        .fetch_optional(&ctx.pool)
        .await?
        .flatten()
        .filter(|found| *found == max)
        .map(|_| ()))
    })
    .await
}

async fn product_variants(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let drop = seed::open_drop(&ctx.pool).await?;
    let recipe = seed::recipe(&ctx.pool).await?;
    let (a, b) = (drop.product, recipe.product);
    sqlx::query("UPDATE recipe SET current_version_id = $1 WHERE id = $2")
        .bind(recipe.version)
        .bind(recipe.recipe)
        .execute(&ctx.pool)
        .await?;
    sqlx::query(
        "UPDATE product SET recipe_id = $1,
        dough_g_per_piece = CASE WHEN id = $2 THEN 700 ELSE 1000 END,
        unit_weight_g = CASE WHEN id = $2 THEN 615 ELSE 875 END WHERE id IN ($2, $3)",
    )
    .bind(recipe.recipe)
    .bind(a)
    .bind(b)
    .execute(&ctx.pool)
    .await?;
    staff_sign_in(ctx, driver, drop.owner).await?;
    for id in [a, b] {
        driver
            .goto(ctx.url(&format!("/staff/products/{id}/approve")))
            .await?;
        click(
            driver,
            "form[action$='/approve-computed'] button[type=submit]",
        )
        .await?;
        wait_for_text(driver, "#status", &ctx.staff_t("saved")?).await?;
    }
    sqlx::query("INSERT INTO bake_day_product (bake_day_id, product_id) VALUES ($1, $2)")
        .bind(drop.day)
        .bind(b)
        .execute(&ctx.pool)
        .await?;
    driver.delete_all_cookies().await?;
    driver
        .goto(ctx.url(&format!("/drops/{}", drop.day)))
        .await?;
    let options = "[data-variants] [data-variant-options]";
    let labels = driver.find_all(By::Css(format!("{options} label"))).await?;
    if driver.find_all(By::Css("[data-variants]")).await?.len() != 1 || labels.len() != 2 {
        return Err("expected one product card with two choices".into());
    }
    for (product, weight) in [(a, "615 g"), (b, "875 g")] {
        wait_for_text(
            driver,
            &format!("{options} label[for=variant-{product}]"),
            weight,
        )
        .await?;
    }
    axe(ctx, driver, "bread variants").await?;
    for (selected, other) in [(a, b), (b, a)] {
        click(driver, &format!("{options} label[for=variant-{selected}]")).await?;
        shown(
            driver,
            &format!("[data-variant='{selected}'] .product-body"),
            true,
        )
        .await?;
        shown(
            driver,
            &format!("[data-variant='{other}'] .product-body"),
            false,
        )
        .await?;
        click(driver, &format!("#knop-{selected}")).await?;
        wait_for_text(
            driver,
            &format!("#melding-{selected}"),
            &ctx.t("cart-added")?,
        )
        .await?;
    }
    wait_for_text(driver, "#mandje-link .site-nav-count", "2").await?;
    for id in [a, b] {
        driver
            .find(By::Css(format!("#mandje input[name=aantal-{id}]")))
            .await?;
    }
    sqlx::query("UPDATE product SET sold_online = false WHERE id = $1")
        .bind(a)
        .execute(&ctx.pool)
        .await?;
    click(driver, &format!("#knop-{b}")).await?;
    wait_for_text(driver, &format!("article#product-{b}"), "875 g").await?;
    if !driver
        .find_all(By::Css("[data-variants]"))
        .await?
        .is_empty()
    {
        return Err("a withdrawn size remained in the selector".into());
    }
    sqlx::query("UPDATE product SET sold_online = true WHERE id = $1")
        .bind(a)
        .execute(&ctx.pool)
        .await?;
    click(driver, &format!("#knop-{b}")).await?;
    wait_for_text(driver, options, "615 g").await?;
    click(driver, &format!("{options} label[for=variant-{a}]")).await?;
    shown(driver, &format!("[data-variant='{a}'] .product-body"), true).await?;
    shown(
        driver,
        &format!("[data-variant='{b}'] .product-body"),
        false,
    )
    .await?;
    Ok(())
}

async fn choose_loaf_photo(driver: &WebDriver) -> Result<(), Error> {
    driver
        .execute(
            "const files = new DataTransfer(), input = document.querySelector('#loaf');
             files.items.add(new File([new Uint8Array(arguments[0])], 'loaf.png', {type: 'image/png'}));
             input.files = files.files;
             input.dispatchEvent(new Event('change', {bubbles: true}));",
            vec![serde_json::json!(SECTIONS_PHOTO)],
        )
        .await?;
    shown(
        driver,
        "[data-photo-crop=loaf] canvas[data-crop-preview]",
        true,
    )
    .await
}

async fn product_photo(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    const FULL: &str = "0,0,10000,10000";
    let basics = seed::basics(&ctx.pool).await?;
    staff_sign_in(ctx, driver, basics.owner).await?;
    driver
        .goto(ctx.url(&format!("/staff/products/{}", basics.product)))
        .await?;
    let slot = "[data-photo-crop=loaf]";
    let panel = format!("{slot} [data-crop-panel]");
    let upload = format!("{slot} form[enctype='multipart/form-data']");
    let field = format!("{upload} input[name=crop]");
    let edited = format!("{slot} form[action$='/crop'] input[name=crop]");
    let revision = format!("{slot} form[action$='/crop'] input[name=revision]");
    let open = format!("{slot} button[data-crop-open]");
    shown(driver, &panel, false).await?;
    for photo in ["loaf", "crumb"] {
        shown(
            driver,
            &format!("[data-photo-crop={photo}] [data-crop-error]"),
            false,
        )
        .await?;
    }
    choose_loaf_photo(driver).await?;
    shown(driver, &format!("{slot} [data-crop-error]"), false).await?;
    if settled_value(driver, &field).await?.as_deref() != Some(FULL) {
        return Err("a new photo did not start with the whole image selected".into());
    }
    click(driver, &format!("{upload} button[type=submit]")).await?;
    wait_for_text(driver, &open, &ctx.staff_t("product-crop")?).await?;
    let first = settled_value(driver, &revision)
        .await?
        .ok_or("missing photo revision")?;
    choose_loaf_photo(driver).await?;
    driver
        .find(By::Css(format!("{slot} input[data-zoom]")))
        .await?
        .send_keys(Key::End)
        .await?;
    let zoomed = wait_for("the keyboard zoom to crop the upload", || async {
        Ok(settled_value(driver, &field)
            .await?
            .filter(|value| !value.is_empty() && value != FULL))
    })
    .await?;
    click(driver, &format!("{upload} button[type=submit]")).await?;
    wait_for_text(driver, &open, &ctx.staff_t("product-crop")?).await?;
    wait_for(
        "the replacement photo revision to reach the editor",
        || async {
            Ok(settled_value(driver, &revision)
                .await?
                .filter(|value| value != &first))
        },
    )
    .await?;
    shown(driver, &panel, false).await?;
    if settled_value(driver, &edited).await?.as_ref() != Some(&zoomed) {
        return Err("the saved photo did not keep the uploaded crop".into());
    }
    click(driver, &open).await?;
    shown(driver, &panel, true).await?;
    if settled_value(driver, &edited).await?.as_ref() != Some(&zoomed) {
        return Err("reopening the editor changed the saved crop".into());
    }
    click(driver, &format!("{slot} button[data-crop-reset]")).await?;
    wait_for("reset to select the whole original photo", || async {
        Ok((settled_value(driver, &edited).await?.as_deref() == Some(FULL)).then_some(()))
    })
    .await?;
    click(driver, &format!("{slot} [data-crop-save]")).await?;
    wait_for("the full photo to be saved", || async {
        let full: bool = sqlx::query_scalar(
            "SELECT crop_width = 10000 AND crop_height = 10000 FROM product_photo
             WHERE product_id = $1 AND kind = 'loaf'",
        )
        .bind(basics.product)
        .fetch_one(&ctx.pool)
        .await?;
        Ok(full.then_some(()))
    })
    .await
}

/// A 1×1 PNG: a synthetic recipe photo, no real data.
const RECIPE_PHOTO: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

async fn recipe_import(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let kitchen = seed::import_kitchen(&ctx.pool).await?;
    let tag = &kitchen.tag;
    let line = |amount: &str, name: String, role: &str| {
        serde_json::json!({
            "text": format!("{amount} g {name}"), "name": name, "amount": amount,
            "unit": "g", "role_hint": role, "section": null,
        })
    };
    ctx.model.answer_with(serde_json::json!({
        "name": format!("Fotobrood {tag}"),
        "kind": "brood",
        "dough_weight_g": null,
        "lines": [
            line("400", format!("Tarwebloem {tag}"), "flour"),
            line("100", format!("Roggebloem {tag}"), "flour"),
            line("350", format!("Water {tag}"), "water"),
        ],
        "steps": ["Alles mengen", "Bakken"],
        "notes": null,
    }));
    staff_sign_in(ctx, driver, kitchen.owner).await?;
    driver.goto(ctx.url("/staff/recipes")).await?;
    click(driver, "a[href=\"/staff/recipes/import\"]").await?;
    wait_for_text(driver, "h1", &ctx.staff_t("import-title")?).await?;
    axe(ctx, driver, "recipe import upload").await?;

    driver
        .execute(
            "const files = new DataTransfer();
             files.items.add(new File([new Uint8Array(arguments[0])], 'recept.png', {type: 'image/png'}));
             document.querySelector('#photos').files = files.files;",
            vec![serde_json::json!(RECIPE_PHOTO)],
        )
        .await?;
    click(driver, "#import-form button[type=submit]").await?;
    wait_for_text(driver, "#import-status h2", &ctx.staff_t("import-review")?).await?;
    let review = path(driver).await?;
    axe(ctx, driver, "recipe import review").await?;
    fits_a_phone(driver, "recipe import review").await?;

    shown(driver, "#role-0", false).await?;
    shown(driver, "#role-1", true).await?;
    shown(driver, "#new-name-0", false).await?;
    shown(driver, "#new-name-1", true).await?;
    let search = "#search-line-0";
    shown(driver, search, true).await?;
    fill(driver, search, "missing-ingredient").await?;
    wait_for_text(
        driver,
        "#matches-line-0",
        &ctx.staff_t("import-search-none")?,
    )
    .await?;
    let spelt_option = |line| By::Css(format!("#line-{line} option[value='{}']", kitchen.spelt));
    if !driver.find_all(spelt_option(0)).await?.is_empty()
        || driver.find_all(spelt_option(1)).await?.is_empty()
    {
        return Err("ingredient search must filter only the chosen row".into());
    }
    fill(driver, search, &format!("WHEAT fløu {tag}")).await?;
    wait_for_text(
        driver,
        "#matches-line-0",
        &format!("{} (1)", ctx.staff_t("import-search-matches")?),
    )
    .await?;
    driver
        .find(By::Css(search))
        .await?
        .send_keys(Key::Enter)
        .await?;
    if driver.find(By::Css("#line-0")).await?.prop("value").await?
        != Some(kitchen.wheat.to_string())
    {
        return Err("search changed the chosen ingredient".into());
    }
    click(driver, search).await?;
    driver
        .action_chain()
        .key_down(Key::Control)
        .send_keys("a")
        .key_up(Key::Control)
        .send_keys(Key::Backspace)
        .perform()
        .await?;
    driver.find(spelt_option(0)).await?;
    fill(driver, "#new-name-1", &format!("Roggemeel {tag}")).await?;
    fill(driver, search, "Spélt flour").await?;
    let wheat = By::Css(format!("#line-0 option[value='{}']", kitchen.wheat));
    driver.find(wheat.clone()).await?;
    choose(driver, "#line-0", "new").await?;
    if !driver.find_all(wheat).await?.is_empty() {
        return Err("a previous selection remained in the filtered choices".into());
    }
    shown(driver, "#role-0", true).await?;
    shown(driver, "#new-name-0", true).await?;
    shown(driver, "#hydration-0", false).await?;
    choose(driver, "#role-0", "starter").await?;
    shown(driver, "#hydration-0", true).await?;
    fill(driver, search, "Spélt flour").await?;
    shown(driver, "#new-name-0", true).await?;
    choose(driver, "#line-0", &kitchen.spelt.to_string()).await?;
    if driver
        .find(By::Css(search))
        .await?
        .prop("value")
        .await?
        .as_deref()
        != Some("Spélt flour")
    {
        return Err("selecting a match cleared the filter".into());
    }
    shown(driver, "#role-0", false).await?;
    shown(driver, "#new-name-0", false).await?;
    wait_for_text(
        driver,
        "tbody[data-import-line] [data-import-role-text]",
        &ctx.staff_t("ingredient-role-flour")?,
    )
    .await?;
    click(driver, "form[action$=\"/create\"] button[type=submit]").await?;
    let recipe: i64 = wait_for("the new recipe", || async {
        let now = path(driver).await?;
        Ok(now
            .strip_prefix("/staff/recipes/")
            .and_then(|id| id.parse().ok()))
    })
    .await?;
    wait_for_text(driver, "#bron", &ctx.staff_t("recipe-source")?).await?;
    axe(ctx, driver, "recipe with its source").await?;

    let (version, frozen): (i64, bool) =
        sqlx::query_as("SELECT id, frozen_at IS NOT NULL FROM recipe_version WHERE recipe_id = $1")
            .bind(recipe)
            .fetch_one(&ctx.pool)
            .await?;
    if frozen {
        return Err("the imported draft is frozen".into());
    }
    let stored: Vec<(i64, i32)> = sqlx::query_as(
        "SELECT ingredient_id, bakers_pct_x1000 FROM recipe_line
         WHERE recipe_version_id = $1 ORDER BY position",
    )
    .bind(version)
    .fetch_all(&ctx.pool)
    .await?;
    let flour: Vec<i32> = stored.iter().take(2).map(|(_, pct)| *pct).collect();
    if stored.len() != 3 || stored[0].0 != kitchen.spelt || flour != [80_000, 20_000] {
        return Err(format!("stored {stored:?}, want the spelt and flour at 100%").into());
    }

    driver
        .goto(ctx.url(&format!("/staff/recipes/{recipe}/versions/{version}")))
        .await?;
    wait_for_text(driver, "#receptuur", &format!("Speltbloem {tag}")).await?;
    wait_for_text(driver, "#receptuur", &format!("Roggemeel {tag}")).await?;

    driver
        .goto(ctx.url(&format!("/staff/recipes/{recipe}")))
        .await?;
    let original = driver
        .find(By::Css("#bron a"))
        .await?
        .attr("href")
        .await?
        .ok_or("the source photo has no link")?;
    if !original.starts_with(&review) {
        return Err(format!("the photo {original} is not from the import {review}").into());
    }
    let cookies = driver
        .get_all_cookies()
        .await?
        .into_iter()
        .map(|cookie| format!("{}={}", cookie.name, cookie.value))
        .collect::<Vec<_>>()
        .join("; ");
    let bytes = reqwest::Client::new()
        .get(ctx.url(&original))
        .header("cookie", cookies)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    if bytes.as_ref() != RECIPE_PHOTO {
        return Err(format!("the original came back as {} other bytes", bytes.len()).into());
    }
    Ok(())
}

/// Pastes `files` (name, MIME type, bytes) as one clipboard on the element at `css`: the
/// files in `clipboardData`. Firefox drops the `clipboardData` given to a constructed
/// `ClipboardEvent`, so the event carries it as its own property.
async fn paste(
    driver: &WebDriver,
    css: &str,
    files: &[(&str, &str, Vec<u8>)],
) -> Result<(), Error> {
    let files: Vec<Value> = files
        .iter()
        .map(|(name, mime, bytes)| serde_json::json!([name, mime, bytes]))
        .collect();
    driver
        .execute(
            "const clipboard = new DataTransfer();
             for (const [name, type, bytes] of arguments[1]) {
               clipboard.items.add(new File([new Uint8Array(bytes)], name, {type}));
             }
             if (arguments[1].length === 0) {
               clipboard.setData('text/plain', 'not a photo');
             }
             const event = new Event('paste', {bubbles: true, cancelable: true});
             Object.defineProperty(event, 'clipboardData', {value: clipboard});
             document.querySelector(arguments[0]).dispatchEvent(event);",
            vec![serde_json::json!(css), Value::Array(files)],
        )
        .await?;
    Ok(())
}

/// The names of the files in the upload's file input, in order.
async fn chosen(driver: &WebDriver) -> Result<Vec<String>, Error> {
    let names = driver
        .execute(
            "return [...document.getElementById('photos').files].map((file) => file.name);",
            Vec::new(),
        )
        .await?;
    Ok(serde_json::from_value(names.json().clone())?)
}

/// A synthetic screenshot: the 1×1 PNG with `page` after its end, so each page differs.
fn screenshot(page: &str) -> Vec<u8> {
    [RECIPE_PHOTO, page.as_bytes()].concat()
}

async fn recipe_import_paste(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let kitchen = seed::import_kitchen(&ctx.pool).await?;
    let tag = &kitchen.tag;
    ctx.model.answer_with(serde_json::json!({
        "name": format!("Plakbrood {tag}"),
        "kind": "brood",
        "dough_weight_g": null,
        "lines": [{
            "text": format!("500 g Tarwebloem {tag}"), "name": format!("Tarwebloem {tag}"),
            "amount": "500", "unit": "g", "role_hint": "flour", "section": null,
        }],
        "steps": [],
        "notes": null,
    }));
    staff_sign_in(ctx, driver, kitchen.owner).await?;
    driver.goto(ctx.url("/staff/recipes/import")).await?;
    wait_for_text(driver, "h1", &ctx.staff_t("import-title")?).await?;
    shown(driver, "#import-clip-box", true).await?;
    let paste_box = "#import-clip-box";
    let added = |n: usize| ctx.staff_t_with("import-clip-added", "n", n.to_string());

    for n in 1..=3 {
        paste(
            driver,
            paste_box,
            &[("image.png", "image/png", screenshot(&format!("page {n}")))],
        )
        .await?;
        wait_for_text(driver, "#import-clip-status", &added(n)?).await?;
    }
    paste(driver, paste_box, &[]).await?;
    wait_for_text(
        driver,
        "#import-clip-status",
        &ctx.staff_t("import-clip-not-photo")?,
    )
    .await?;
    paste(
        driver,
        paste_box,
        &[("anim.gif", "image/gif", b"GIF89a\x01\0\x01\0".to_vec())],
    )
    .await?;
    wait_for_text(
        driver,
        "#import-clip-status",
        &ctx.staff_t("import-clip-type")?,
    )
    .await?;
    let typed = driver.find(By::Css(paste_box)).await?.inner_html().await?;
    if !typed.is_empty() {
        return Err(format!("the paste box kept {typed:?}").into());
    }
    if chosen(driver).await? != ["pasted-1.png", "pasted-2.png", "pasted-3.png"] {
        return Err(format!("chosen {:?} after three pastes", chosen(driver).await?).into());
    }
    wait_for_text(
        driver,
        ".import-clip-page:nth-child(2)",
        &ctx.staff_t_with("import-clip-page", "n", "2".to_owned())?,
    )
    .await?;
    axe(ctx, driver, "recipe import with pasted screenshots").await?;
    fits_a_phone(driver, "recipe import with pasted screenshots").await?;

    click(
        driver,
        ".import-clip-page:nth-child(2) [data-import-clip-remove]",
    )
    .await?;
    wait_for_text(
        driver,
        "#import-clip-status",
        &ctx.staff_t("import-clip-removed")?,
    )
    .await?;
    shown(driver, ".import-clip-page:nth-child(3)", false).await?;
    wait_for_text(driver, ".import-clip-page:nth-child(2)", "pasted-3.png").await?;

    // Cmd-V or Ctrl-V with the "Read with" choice in focus: several files at once, up to the
    // limit.
    let more: Vec<(&str, &str, Vec<u8>)> = (4..=8)
        .map(|n| ("image.png", "image/png", screenshot(&format!("page {n}"))))
        .collect();
    paste(driver, "#read_with", &more).await?;
    wait_for_text(
        driver,
        "#import-clip-status",
        &ctx.staff_t_with("import-clip-full", "max", "6".to_owned())?,
    )
    .await?;
    let want = [1, 3, 4, 5, 6, 7];
    let names: Vec<String> = want.iter().map(|n| format!("pasted-{n}.png")).collect();
    if chosen(driver).await? != names {
        return Err(format!("chosen {:?}, want {names:?}", chosen(driver).await?).into());
    }

    click(driver, "#import-form button[type=submit]").await?;
    wait_for_text(driver, "#import-status h2", &ctx.staff_t("import-review")?).await?;
    let task: i64 = path(driver)
        .await?
        .strip_prefix("/staff/recipes/import/")
        .and_then(|id| id.parse().ok())
        .ok_or("no import task in the path")?;
    let stored: Vec<(String, String, Vec<u8>)> = sqlx::query_as(
        "SELECT filename, mime, bytes FROM ai_task_image WHERE ai_task_id = $1 ORDER BY sort_order",
    )
    .bind(task)
    .fetch_all(&ctx.pool)
    .await?;
    let expected: Vec<(String, String, Vec<u8>)> = want
        .iter()
        .zip(&names)
        .map(|(n, name)| {
            (
                name.clone(),
                "image/png".to_owned(),
                screenshot(&format!("page {n}")),
            )
        })
        .collect();
    if stored != expected {
        let got: Vec<&String> = stored.iter().map(|(name, _, _)| name).collect();
        return Err(format!("stored {got:?}, want {names:?} byte for byte").into());
    }
    Ok(())
}

/// Waits until the element at `css` is shown, or hidden.
async fn shown(driver: &WebDriver, css: &str, want: bool) -> Result<(), Error> {
    let what = format!("{css} {}", if want { "shown" } else { "hidden" });
    wait_for(&what, || async {
        let displayed = driver.find(By::Css(css)).await?.is_displayed().await?;
        Ok((displayed == want).then_some(()))
    })
    .await
}

/// A synthetic page with a starter, a dough, a cinnamon sugar and a schmear
/// (`crates/ai/testdata/sections.typ` at 30 ppi), no real data.
const SECTIONS_PHOTO: &[u8] = include_bytes!("../testdata/kaneelbroodjes.png");

async fn recipe_import_sections(ctx: &Ctx, driver: &WebDriver) -> Result<(), Error> {
    let kitchen = seed::import_kitchen(&ctx.pool).await?;
    let tag = &kitchen.tag;
    let line =
        |grams: &str, pct: &str, name: &str, role: &str, section: &str, uses: Option<&str>| {
            let name = format!("{name} {tag}");
            serde_json::json!({
                "text": format!("{pct}% {grams} g {name}"), "name": name, "amount": grams,
                "unit": "g", "pct": pct, "role_hint": role, "section": section, "refers_to": uses,
            })
        };
    let section = |title: &str, hint: &str| serde_json::json!({"title": title, "kind_hint": hint, "text": null});
    ctx.model.answer_with(serde_json::json!({
        "name": format!("Kaneelbroodjes {tag}"),
        "kind": null,
        "yield_text": "Voor 8 broodjes van 120 gram",
        "dough_weight_g": null,
        "sections": [
            section("DESEM", "starter"),
            section("DEEG", "dough"),
            section("KANEELSUIKER", "filling"),
            section("KANEELBOTER", "filling"),
            {"title": "EXTRA", "kind_hint": "note", "text": "50 g zachte boter (voor de vorm)"},
        ],
        "lines": [
            line("60", "100", "Warm water", "water", "DESEM", None),
            line("60", "100", "Volkoren tarwebloem", "flour", "DESEM", None),
            line("400", "100", "Tarwebloem", "flour", "DEEG", None),
            line("140", "35", "Lauw water", "water", "DEEG", None),
            line("120", "30", "Gevoede desem (hierboven)", "starter", "DEEG", Some("DESEM")),
            line("100", "100", "Suiker", "other", "KANEELSUIKER", None),
            line("8", "8", "Kaneel", "other", "KANEELSUIKER", None),
            line("120", "100", "Zachte boter", "other", "KANEELBOTER", None),
            line("120", "100", "Kaneelsuiker (hierboven)", "other", "KANEELBOTER", Some("KANEELSUIKER")),
        ],
        "steps": ["Meng het deeg."],
        "notes": null,
    }));
    staff_sign_in(ctx, driver, kitchen.owner).await?;
    driver.goto(ctx.url("/staff/recipes/import")).await?;
    wait_for_text(driver, "h1", &ctx.staff_t("import-title")?).await?;
    driver
        .execute(
            "const files = new DataTransfer();
             files.items.add(new File([new Uint8Array(arguments[0])], 'kaneel.png', {type: 'image/png'}));
             document.querySelector('#photos').files = files.files;",
            vec![serde_json::json!(SECTIONS_PHOTO)],
        )
        .await?;
    click(driver, "#import-form button[type=submit]").await?;
    wait_for_text(driver, "#import-status h2", &ctx.staff_t("import-review")?).await?;
    axe(ctx, driver, "recipe import review with sections").await?;
    fits_a_phone(driver, "recipe import review with sections").await?;
    let tables = driver.find_all(By::Css("table.import-table")).await?;
    if tables.len() != 4 {
        return Err(format!("{} tables, want one per section", tables.len()).into());
    }
    if !driver.find(By::Css("#add-3")).await?.is_selected().await? {
        return Err("the schmear is not added to the dough".into());
    }
    // The starter of flour and water is proposed as one starter ingredient; each choice
    // shows its own fields.
    shown(driver, "#starter-name-0", true).await?;
    shown(driver, "#name-0", false).await?;
    choose(driver, "#as-0", "recipe").await?;
    shown(driver, "#name-0", true).await?;
    shown(driver, "#starter-name-0", false).await?;
    choose(driver, "#as-0", "starter").await?;
    shown(driver, "#name-0", false).await?;
    let starter_name = format!("Volkoren desem {tag}");
    fill(driver, "#starter-name-0", &starter_name).await?;
    click(driver, "form[action$=\"/create\"] button[type=submit]").await?;
    let main: i64 = wait_for("the main recipe", || async {
        let now = path(driver).await?;
        Ok(now
            .strip_prefix("/staff/recipes/")
            .and_then(|id| id.parse().ok()))
    })
    .await?;
    wait_for_text(driver, "#bron", &ctx.staff_t("recipe-source")?).await?;

    let links: Vec<(String, String)> = sqlx::query_as(
        "SELECT user_recipe.name, used.name FROM recipe_line l
         JOIN recipe_version uv ON uv.id = l.recipe_version_id
         JOIN recipe user_recipe ON user_recipe.id = uv.recipe_id
         JOIN recipe_version sv ON sv.id = l.sub_recipe_version_id
         JOIN recipe used ON used.id = sv.recipe_id
         WHERE user_recipe.name LIKE $1 ORDER BY user_recipe.name, l.position",
    )
    .bind(format!("Kaneelbroodjes {tag}%"))
    .fetch_all(&ctx.pool)
    .await?;
    let main_name = format!("Kaneelbroodjes {tag}");
    let want = vec![
        (main_name.clone(), format!("{main_name} – Kaneelboter")),
        (
            format!("{main_name} – Kaneelboter"),
            format!("{main_name} – Kaneelsuiker"),
        ),
    ];
    if links != want {
        return Err(format!("sub-recipes {links:?}, want {want:?}").into());
    }
    let starter: Vec<(String, i32, i32)> = sqlx::query_as(
        "SELECT i.role, i.starter_hydration_x1000, l.bakers_pct_x1000 FROM recipe_line l
         JOIN ingredient i ON i.id = l.ingredient_id
         JOIN recipe_version v ON v.id = l.recipe_version_id
         WHERE v.recipe_id = $1 AND i.name = $2",
    )
    .bind(main)
    .bind(&starter_name)
    .fetch_all(&ctx.pool)
    .await?;
    if starter != [("starter".to_owned(), 100_000, 30_000)] {
        return Err(format!("the starter line is {starter:?}").into());
    }
    let frozen: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM recipe_version v JOIN recipe r ON r.id = v.recipe_id
         WHERE r.name LIKE $1 AND v.frozen_at IS NOT NULL",
    )
    .bind(format!("Kaneelbroodjes {tag}%"))
    .fetch_one(&ctx.pool)
    .await?;
    if frozen != 0 {
        return Err("an imported draft is frozen".into());
    }
    let sugar: i64 = sqlx::query_scalar("SELECT id FROM recipe WHERE name = $1")
        .bind(format!("{main_name} – Kaneelsuiker"))
        .fetch_one(&ctx.pool)
        .await?;
    driver
        .goto(ctx.url(&format!("/staff/recipes/{sugar}")))
        .await?;
    wait_for_text(driver, "#bron", &ctx.staff_t("recipe-source")?).await?;
    driver
        .goto(ctx.url(&format!("/staff/recipes/{main}")))
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_url_reads_the_page_or_the_error_page() {
        let url = format!("{CHECKOUT_BASE}tr_e2e1");
        assert_eq!(checkout_url(&url), Some(url.clone()));
        assert_eq!(
            checkout_url(
                "about:neterror?e=connectionFailure&u=https%3A//www.mollie.com/checkout/select-method/tr_e2e1&c=UTF-8"
            ),
            Some(url)
        );
        assert_eq!(
            checkout_url("http://127.0.0.1:8080/drops/1/bestellen"),
            None
        );
        assert_eq!(checkout_url("about:neterror?e=dnsNotFound"), None);
    }

    #[test]
    fn link_in_finds_the_link_and_moves_it_to_the_server() {
        let text = "Hoi,\n\nLog in via https://bvw.test/inloggen/abc_12-.\nTot snel!";
        assert_eq!(
            link_in("http://127.0.0.1:8080", text, "/inloggen/").unwrap(),
            "http://127.0.0.1:8080/inloggen/abc_12-"
        );
        assert!(link_in("http://127.0.0.1:8080", text, "/donatie/kies/").is_err());
    }
}
