use std::collections::BTreeSet;

use db::audit::{self, Actor};
use db::time::from_seconds_of_day;
use domain::{AiProvider, Allergen, Clock, DoughLoss, DoughTarget, Friction, StaffUserId};
use jiff::civil::Time;
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::products::{Approval, allergens_from_db, allergens_to_db};

/// The latest order deadline the sourdough allows: `days_before` days before the bake
/// date, at `at` local time (F1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourdoughDeadline {
    pub days_before: i16,
    pub at: Time,
}

/// The bakery's sourdough deadline rule from `company`.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn sourdough_deadline(conn: &mut PgConnection) -> Result<SourdoughDeadline, Error> {
    let row = sqlx::query!(
        r#"SELECT sourdough_deadline_days_before AS days_before,
            extract(epoch FROM sourdough_deadline_time)::integer AS "at_s!"
        FROM company"#,
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    Ok(SourdoughDeadline {
        days_before: row.days_before,
        at: from_seconds_of_day(row.at_s)?,
    })
}

/// The trade name, address and KvK number for emails and receipts (Compliance). Address
/// and KvK number are `None` until the owner fills them in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanyContact {
    pub name: String,
    pub address: Option<String>,
    pub kvk: Option<String>,
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn contact(conn: &mut PgConnection) -> Result<CompanyContact, Error> {
    let row = sqlx::query!("SELECT name, address, kvk FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    let filled = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
    Ok(CompanyContact {
        name: row.name,
        address: filled(row.address),
        kvk: filled(row.kvk),
    })
}

#[must_use]
pub fn valid_kvk(value: &str) -> bool {
    value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())
}

/// # Errors
/// [`Error::Invalid`] for anything other than eight digits, or [`Error::Db`].
pub async fn set_kvk(conn: &mut PgConnection, value: &str) -> Result<(), Error> {
    let value = value.trim();
    if !valid_kvk(value) {
        return Err(Error::Invalid("kvk"));
    }
    let updated = sqlx::query!("UPDATE company SET kvk = $1", value)
        .execute(conn)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// The kitchen-wide "may contain traces of" list (F10, ADR 0038): allergens used in the
/// kitchen that may end up in any product. Customers see it only once it is approved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KitchenMayContain {
    pub allergens: BTreeSet<Allergen>,
    pub approval: Option<Approval>,
}

struct KitchenRow {
    may_contain: Vec<String>,
    approved_by: Option<i64>,
    approved_at_us: Option<i64>,
}

impl TryFrom<KitchenRow> for KitchenMayContain {
    type Error = Error;

    fn try_from(row: KitchenRow) -> Result<Self, Error> {
        let approval = match (row.approved_by, row.approved_at_us) {
            (Some(by), Some(at)) => Some(Approval {
                by: StaffUserId::new(by),
                at: db::time::from_micros(at)?,
            }),
            _ => None,
        };
        Ok(Self {
            allergens: allergens_from_db(&row.may_contain)?,
            approval,
        })
    }
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn kitchen_may_contain(conn: &mut PgConnection) -> Result<KitchenMayContain, Error> {
    sqlx::query_as!(
        KitchenRow,
        r#"SELECT may_contain, may_contain_approved_by AS approved_by,
            (extract(epoch FROM may_contain_approved_at) * 1000000)::bigint AS approved_at_us
        FROM company"#,
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?
    .try_into()
}

/// [`kitchen_may_contain`], with the company row locked `FOR SHARE` until the caller's
/// transaction ends, so the list and its approval cannot change between a checkout's check
/// and its commit. A checkout takes it after its product locks (ADR 0008, ADR 0038).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn lock_kitchen_may_contain(conn: &mut PgConnection) -> Result<KitchenMayContain, Error> {
    sqlx::query_as!(
        KitchenRow,
        r#"SELECT may_contain, may_contain_approved_by AS approved_by,
            (extract(epoch FROM may_contain_approved_at) * 1000000)::bigint AS approved_at_us
        FROM company FOR SHARE"#,
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?
    .try_into()
}

/// Replaces the list. A different set of allergens clears its approval (database
/// trigger); the same set again keeps it.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_kitchen_may_contain(
    conn: &mut PgConnection,
    allergens: &BTreeSet<Allergen>,
) -> Result<KitchenMayContain, Error> {
    sqlx::query_as!(
        KitchenRow,
        r#"UPDATE company SET may_contain = $1
        RETURNING may_contain, may_contain_approved_by AS approved_by,
            (extract(epoch FROM may_contain_approved_at) * 1000000)::bigint AS approved_at_us"#,
        &allergens_to_db(allergens),
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?
    .try_into()
}

/// The `audit_log` entity, id and action of a kitchen may-contain approval; one entry per
/// approval.
pub const AUDIT_ENTITY: &str = "company";
pub const COMPANY_ID: i64 = 1;
pub const AUDIT_MAY_CONTAIN_APPROVED: &str = "may_contain_approved";

/// Approves the list `reviewed`, which must be exactly the stored list, so a change made
/// while someone was reviewing is never approved unseen.
///
/// # Errors
/// [`Error::AllergensChanged`] when `reviewed` is out of date.
pub async fn approve_kitchen_may_contain(
    conn: &mut PgConnection,
    reviewed: &BTreeSet<Allergen>,
    by: StaffUserId,
    clock: &dyn Clock,
) -> Result<KitchenMayContain, Error> {
    let now = clock.now();
    let mut tx = conn.begin().await?;
    let approved = sqlx::query_as!(
        KitchenRow,
        r#"UPDATE company SET
            may_contain_approved_by = $2,
            may_contain_approved_at = timestamptz 'epoch' + $3::bigint * interval '1 microsecond'
        WHERE may_contain @> $1 AND may_contain <@ $1
        RETURNING may_contain, may_contain_approved_by AS approved_by,
            (extract(epoch FROM may_contain_approved_at) * 1000000)::bigint AS approved_at_us"#,
        &allergens_to_db(reviewed),
        by.get(),
        db::time::to_micros(now),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::AllergensChanged)?
    .try_into()?;
    audit::record(
        &mut tx,
        &audit::Entry {
            entity: AUDIT_ENTITY,
            entity_id: COMPANY_ID,
            action: AUDIT_MAY_CONTAIN_APPROVED,
            before: None,
            after: Some(serde_json::json!({ "may_contain": allergens_to_db(reviewed) })),
            actor: Actor::Staff(by),
            at: now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(approved)
}

/// Whether the public donation page is on (F11d). Off until the owner switches it on.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn public_donations(conn: &mut PgConnection) -> Result<bool, Error> {
    sqlx::query_scalar!("SELECT public_donations FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_public_donations(conn: &mut PgConnection, on: bool) -> Result<(), Error> {
    let updated = sqlx::query!("UPDATE company SET public_donations = $1", on)
        .execute(conn)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// # Errors
/// A database error or missing company row.
pub async fn pickup_changes(conn: &mut PgConnection) -> Result<bool, Error> {
    Ok(sqlx::query_scalar!("SELECT pickup_changes FROM company")
        .fetch_one(conn)
        .await?)
}

/// # Errors
/// A database error or missing company row.
pub async fn set_pickup_changes(conn: &mut PgConnection, on: bool) -> Result<(), Error> {
    sqlx::query_scalar!(
        "UPDATE company SET pickup_changes = $1 RETURNING pickup_changes",
        on
    )
    .fetch_one(conn)
    .await?;
    Ok(())
}

/// # Errors
/// A database error or missing company row.
pub async fn waitlist_enabled(conn: &mut PgConnection) -> Result<bool, Error> {
    Ok(sqlx::query_scalar!("SELECT waitlist_enabled FROM company")
        .fetch_one(conn)
        .await?)
}

/// # Errors
/// A database error or missing company row.
pub async fn set_waitlist_enabled(conn: &mut PgConnection, on: bool) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    sqlx::query_scalar!(
        "UPDATE company SET waitlist_enabled = $1 RETURNING waitlist_enabled",
        on
    )
    .fetch_one(&mut *tx)
    .await?;
    if !on {
        sqlx::query!(
            "DELETE FROM email_outbox WHERE status = 'pending'
                AND kind IN ('waitlist_confirmation', 'waitlist_notice')"
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("DELETE FROM waitlist")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Whether the shop sends its own drop alerts and takes sign-ups for them (F9a,
/// ADR 0065). Off until the owner switches it on; switch it with `jobs::drop_alerts`.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn drop_alerts(conn: &mut PgConnection) -> Result<bool, Error> {
    sqlx::query_scalar!("SELECT drop_alerts FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))
}

/// The sign-up page of the newsletter the owner runs outside this system (ADR 0065):
/// `https://` and a host name, nothing a browser would not take as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewsletterUrl(String);

impl NewsletterUrl {
    pub const MAX_CHARS: usize = 300;

    /// `Ok(None)` for a blank value: no link.
    ///
    /// # Errors
    /// [`Error::Invalid`] for anything but an `https://` address with a host name.
    pub fn parse(raw: &str) -> Result<Option<Self>, Error> {
        let url = raw.trim();
        if url.is_empty() {
            return Ok(None);
        }
        let invalid = Error::Invalid("newsletter url");
        let Some(rest) = url.strip_prefix("https://") else {
            return Err(invalid);
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let (name, port) = host.split_once(':').unwrap_or((host, "0"));
        let label_ok = |label: &str| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        };
        let ok = url.len() <= Self::MAX_CHARS
            && url
                .chars()
                .all(|c| c.is_ascii_graphic() && !"\"'<>\\^`{|}".contains(c))
            && name.contains('.')
            && name.split('.').all(label_ok)
            && port.parse::<u16>().is_ok();
        if ok {
            Ok(Some(Self(url.to_owned())))
        } else {
            Err(invalid)
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The newsletter link the shop shows; `None` when the owner set none.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn newsletter_url(conn: &mut PgConnection) -> Result<Option<String>, Error> {
    sqlx::query_scalar!("SELECT newsletter_url FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_newsletter_url(
    conn: &mut PgConnection,
    url: Option<&NewsletterUrl>,
) -> Result<(), Error> {
    let updated = sqlx::query!(
        "UPDATE company SET newsletter_url = $1",
        url.map(NewsletterUrl::as_str)
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// The longest company address, in characters.
pub const MAX_ADDRESS_CHARS: usize = 200;

/// Sets the address on emails, receipts and labels; blank clears it.
///
/// # Errors
/// [`Error::Invalid`] when longer than [`MAX_ADDRESS_CHARS`]; [`Error::Db`] or
/// [`Error::Corrupt`].
pub async fn set_address(conn: &mut PgConnection, address: &str) -> Result<(), Error> {
    let address = address.trim();
    if address.chars().count() > MAX_ADDRESS_CHARS {
        return Err(Error::Invalid("address"));
    }
    let updated = sqlx::query!(
        "UPDATE company SET address = $1",
        Some(address).filter(|a| !a.is_empty())
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// The margin, in percent of the price excluding BTW, from which a product counts as
/// healthy (F16a, ADR 0059); 0 to 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarginThreshold(u8);

impl MarginThreshold {
    pub const MAX: i64 = 100;

    /// `None` outside 0 to 100.
    #[must_use]
    pub fn new(percent: i64) -> Option<Self> {
        u8::try_from(percent)
            .ok()
            .filter(|&p| i64::from(p) <= Self::MAX)
            .map(Self)
    }

    #[must_use]
    pub fn percent(self) -> i64 {
        i64::from(self.0)
    }
}

impl Default for MarginThreshold {
    fn default() -> Self {
        Self(40)
    }
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn margin_threshold(conn: &mut PgConnection) -> Result<MarginThreshold, Error> {
    let pct = sqlx::query_scalar!("SELECT margin_threshold_pct FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    MarginThreshold::new(i64::from(pct))
        .ok_or_else(|| Error::Corrupt("company.margin_threshold_pct".to_owned()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_margin_threshold(
    conn: &mut PgConnection,
    threshold: MarginThreshold,
) -> Result<(), Error> {
    let updated = sqlx::query!(
        "UPDATE company SET margin_threshold_pct = $1",
        i16::from(threshold.0)
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// The dough lost between mixing and shaping unless a recipe has its own (ADR 0071).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn dough_loss(conn: &mut PgConnection) -> Result<DoughLoss, Error> {
    let loss = sqlx::query_scalar!("SELECT dough_loss_pct_x1000 FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    DoughLoss::from_thousandths(i64::from(loss))
        .ok_or_else(|| Error::Corrupt("company.dough_loss_pct_x1000".to_owned()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_dough_loss(conn: &mut PgConnection, loss: DoughLoss) -> Result<(), Error> {
    let updated = sqlx::query!(
        "UPDATE company SET dough_loss_pct_x1000 = $1",
        i32::from(loss.thousandths())
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// The dough temperature to aim for after mixing unless a recipe has its own (ADR 0072).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn dough_target(conn: &mut PgConnection) -> Result<DoughTarget, Error> {
    let tenths = sqlx::query_scalar!("SELECT dough_target_tenths_c FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    DoughTarget::from_tenths(i64::from(tenths))
        .ok_or_else(|| Error::Corrupt("company.dough_target_tenths_c".to_owned()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_dough_target(conn: &mut PgConnection, target: DoughTarget) -> Result<(), Error> {
    let updated = sqlx::query!(
        "UPDATE company SET dough_target_tenths_c = $1",
        target.tenths()
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// What the bakery's mixing adds in the water formula (ADR 0072); 0 for mixing by hand.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn mixing_friction(conn: &mut PgConnection) -> Result<Friction, Error> {
    let tenths = sqlx::query_scalar!("SELECT mixing_friction_tenths_c FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    Friction::from_tenths(i64::from(tenths))
        .ok_or_else(|| Error::Corrupt("company.mixing_friction_tenths_c".to_owned()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_mixing_friction(conn: &mut PgConnection, friction: Friction) -> Result<(), Error> {
    let updated = sqlx::query!(
        "UPDATE company SET mixing_friction_tenths_c = $1",
        friction.tenths()
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// Who reads the photos of a recipe import unless the baker picks another (F20, ADR 0061).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn import_provider(conn: &mut PgConnection) -> Result<AiProvider, Error> {
    let slug = sqlx::query_scalar!("SELECT import_provider FROM company")
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    AiProvider::from_slug(&slug).map_err(|e| Error::Corrupt(e.to_string()))
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn set_import_provider(
    conn: &mut PgConnection,
    provider: AiProvider,
) -> Result<(), Error> {
    let updated = sqlx::query!("UPDATE company SET import_provider = $1", provider.slug())
        .execute(conn)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}

/// What the model is told before it drafts an Instagram post (ADR 0066), until the owner
/// writes their own.
pub const DEFAULT_INSTAGRAM_INSTRUCTIONS: &str = "\
You write the caption of an Instagram post for a small sourdough bakery that bakes for \
charity. The post announces one bake day.
Write in Dutch.
Use only the facts listed under \"Facts\". Never invent a bread, a date, a time, a place, a \
price or a charity, and leave out what the facts do not give.
Follow the style description.
Answer with the caption only: no title, no quotation marks around it, no explanation.";

/// How the bakery's Instagram posts read (ADR 0066), until the owner describes it
/// themselves. Not the shop glossary: the feed says "jullie" and "bakdag".
pub const DEFAULT_INSTAGRAM_STYLE: &str = "\
- Dutch, informal and sober. Speak to the readers as \"jullie\". The baker writes as \"ik\", \
sometimes \"we\".
- Short: one to three short paragraphs with a blank line between them. Plain sentences.
- Usual order: (1) what is baked this bake day, with at most one or two facts about the \
bread, such as its kind, weight or flours; (2) the charity, with a short reason when one is \
given; (3) the practical line: order until when, pick up when and where.
- The practical line has this shape: \"Bestellen kan tot donderdagavond via de website (link \
in bio), ophalen op zaterdag tussen 11:00 en 12:00, bij De Proef.\" Take the days, times and \
place from the facts.
- Say \"link in bio\". Never put a web address in the caption.
- No hashtags. Almost no emoji: at most one at the very end, usually none.
- No sales language, no hype, no rows of exclamation marks. At most one exclamation mark.
- Honest and direct, also about bad news (\"helaas\").
- Times as 11:00 and 12:00; days by name (\"donderdagavond\", \"zaterdag\").
- Words to use: \"zuurdesem\", \"bakdag\", \"ophalen\" or \"afhalen\". Do not say \"Bread Drop\".";

pub const MAX_INSTAGRAM_TEXT_CHARS: usize = 4000;
pub const MAX_INSTAGRAM_EXAMPLES_CHARS: usize = 8000;

/// One of the owner's texts for Instagram post drafts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstagramText {
    Instructions,
    Style,
    Examples,
}

impl InstagramText {
    #[must_use]
    pub const fn max_chars(self) -> usize {
        match self {
            Self::Instructions | Self::Style => MAX_INSTAGRAM_TEXT_CHARS,
            Self::Examples => MAX_INSTAGRAM_EXAMPLES_CHARS,
        }
    }
}

/// The texts a draft is asked with: the owner's, or the built-in default where the owner
/// wrote none. Example posts have no default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstagramTexts {
    pub instructions: String,
    pub style: String,
    pub examples: String,
    /// Whether the instructions and the style are the built-in ones.
    pub default_instructions: bool,
    pub default_style: bool,
}

/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn instagram_texts(conn: &mut PgConnection) -> Result<InstagramTexts, Error> {
    let row = sqlx::query!(
        "SELECT instagram_instructions, instagram_style, instagram_examples FROM company"
    )
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| Error::Corrupt("no company row".to_owned()))?;
    Ok(InstagramTexts {
        default_instructions: row.instagram_instructions.is_none(),
        default_style: row.instagram_style.is_none(),
        instructions: row
            .instagram_instructions
            .unwrap_or_else(|| DEFAULT_INSTAGRAM_INSTRUCTIONS.to_owned()),
        style: row
            .instagram_style
            .unwrap_or_else(|| DEFAULT_INSTAGRAM_STYLE.to_owned()),
        examples: row.instagram_examples,
    })
}

/// Stores one text, with `\n` line ends. Instructions or a style that are blank or the
/// built-in text are stored as "the default", so a later default reaches them.
///
/// # Errors
/// [`Error::Invalid`] when longer than [`InstagramText::max_chars`]; [`Error::Db`] or
/// [`Error::Corrupt`].
pub async fn set_instagram_text(
    conn: &mut PgConnection,
    which: InstagramText,
    text: &str,
) -> Result<(), Error> {
    let text = text.replace("\r\n", "\n");
    let text = text.trim();
    if text.chars().count() > which.max_chars() {
        return Err(Error::Invalid("instagram text"));
    }
    let default = match which {
        InstagramText::Instructions => DEFAULT_INSTAGRAM_INSTRUCTIONS,
        InstagramText::Style => DEFAULT_INSTAGRAM_STYLE,
        InstagramText::Examples => "",
    };
    let or_default = Some(text).filter(|text| !text.is_empty() && *text != default);
    let updated = match which {
        InstagramText::Instructions => {
            sqlx::query!("UPDATE company SET instagram_instructions = $1", or_default)
                .execute(conn)
                .await?
        }
        InstagramText::Style => {
            sqlx::query!("UPDATE company SET instagram_style = $1", or_default)
                .execute(conn)
                .await?
        }
        InstagramText::Examples => {
            sqlx::query!("UPDATE company SET instagram_examples = $1", text)
                .execute(conn)
                .await?
        }
    };
    if updated.rows_affected() == 0 {
        return Err(Error::Corrupt("no company row".to_owned()));
    }
    Ok(())
}
