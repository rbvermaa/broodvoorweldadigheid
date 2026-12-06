//! The Bread Drop mail for the owner to paste into the newsletter sent outside this
//! system (F9a, ADR 0065): the text of the shop's own alert, shown on the bake day page
//! while the shop sends no alerts itself.

use bakedays::{BakeDay, BakeDayStatus, calendar};
use jiff::Timestamp;
use notify::subscribers::Links;
use notify::{Composer, DropAlertKind};
use sqlx::PgConnection;

use super::{Step, fail, t};
use crate::state::AppState;

pub struct Mail {
    pub title: String,
    pub heading_id: &'static str,
    pub subject_id: &'static str,
    pub text_id: &'static str,
    pub subject: String,
    pub text: String,
}

pub struct Card {
    pub mails: Vec<Mail>,
    /// Why there is no mail yet.
    pub missing: String,
}

/// The alerts that fit the drop as it stands: "menu published" for a draft whose menu
/// goes online before ordering opens, "ordering open" for an open drop or a draft with
/// an opening time. None for a
/// production-only drop, after the deadline, or once ordering has closed.
pub fn kinds(day: &BakeDay, now: Timestamp) -> Vec<DropAlertKind> {
    if !day.online_ordering || day.cutoff_at.is_some_and(|at| at <= now) {
        return Vec::new();
    }
    match day.status {
        BakeDayStatus::Draft => {
            let menu_first = day
                .menu_publish_at
                .is_some_and(|menu| day.opens_at.is_none_or(|opens| menu < opens));
            [
                (menu_first, DropAlertKind::MenuPublished),
                (day.opens_at.is_some(), DropAlertKind::OrderingOpen),
            ]
            .into_iter()
            .filter_map(|(fits, kind)| fits.then_some(kind))
            .collect()
        }
        BakeDayStatus::Open => vec![DropAlertKind::OrderingOpen],
        BakeDayStatus::Closed | BakeDayStatus::Cancelled | BakeDayStatus::Done => Vec::new(),
    }
}

/// `None` while the shop sends its own alerts, and for a drop no alert fits.
pub async fn card(state: &AppState, conn: &mut PgConnection, day: &BakeDay) -> Step<Option<Card>> {
    let on = catalog::company::drop_alerts(conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let kinds = kinds(day, state.clock.now());
    if on || kinds.is_empty() {
        return Ok(None);
    }
    let drop = calendar::announcement(conn, day.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let company = notify::Company::load(conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let composer = Composer::new(&state.i18n, &company);
    let links = Links::new(&state.config.public_url);
    let mut mails = Vec::new();
    for kind in kinds {
        let Some(news) = jobs::drop_alerts::news(&drop, kind, &links) else {
            return Ok(Some(Card {
                mails: Vec::new(),
                missing: t(state, "day-mail-no-slot"),
            }));
        };
        let mail = match composer.drop_mail(&news) {
            Ok(mail) => mail,
            Err(error) => {
                tracing::warn!(bake_day = day.id.get(), %error, "newsletter mail not composed");
                return Ok(Some(Card {
                    mails: Vec::new(),
                    missing: t(state, "day-mail-failed"),
                }));
            }
        };
        let (title, heading_id, subject_id, text_id) = match kind {
            DropAlertKind::MenuPublished => (
                "day-mail-menu",
                "mail-menu",
                "mail-menu-subject",
                "mail-menu-text",
            ),
            DropAlertKind::OrderingOpen => (
                "day-mail-open",
                "mail-open",
                "mail-open-subject",
                "mail-open-text",
            ),
        };
        mails.push(Mail {
            title: t(state, title),
            heading_id,
            subject_id,
            text_id,
            subject: mail.subject,
            text: mail.text,
        });
    }
    Ok(Some(Card {
        mails,
        missing: String::new(),
    }))
}

#[cfg(test)]
mod tests {
    use domain::BakeDayId;
    use jiff::civil::date;

    use super::*;

    fn ts(s: &str) -> Timestamp {
        s.parse().expect("timestamp")
    }

    fn day(status: BakeDayStatus) -> BakeDay {
        BakeDay {
            id: BakeDayId::new(1),
            date: date(2026, 12, 12),
            online_ordering: true,
            charity_id: None,
            menu_publish_at: None,
            opens_at: None,
            cutoff_at: Some(ts("2026-12-10T21:00:00Z")),
            bake_starts_at: ts("2026-12-12T04:00:00Z"),
            status,
            cancel_message: None,
        }
    }

    #[test]
    fn the_kinds_follow_the_state_of_the_drop() {
        use DropAlertKind::{MenuPublished, OrderingOpen};
        let now = ts("2026-12-06T12:00:00Z");
        let draft = day(BakeDayStatus::Draft);
        assert_eq!(kinds(&draft, now), []);
        let menu = BakeDay {
            menu_publish_at: Some(ts("2026-12-07T08:00:00Z")),
            ..draft.clone()
        };
        assert_eq!(kinds(&menu, now), [MenuPublished]);
        let both = BakeDay {
            opens_at: Some(ts("2026-12-08T08:00:00Z")),
            ..menu.clone()
        };
        assert_eq!(kinds(&both, now), [MenuPublished, OrderingOpen]);
        let together = BakeDay {
            opens_at: menu.menu_publish_at,
            ..menu.clone()
        };
        assert_eq!(kinds(&together, now), [OrderingOpen]);
        let opening = BakeDay {
            menu_publish_at: None,
            ..both.clone()
        };
        assert_eq!(kinds(&opening, now), [OrderingOpen]);
        let open = BakeDay {
            status: BakeDayStatus::Open,
            ..both.clone()
        };
        assert_eq!(kinds(&open, now), [OrderingOpen]);
        assert_eq!(kinds(&open, ts("2026-12-10T20:59:59Z")), [OrderingOpen]);
        assert_eq!(kinds(&open, ts("2026-12-10T21:00:00Z")), []);
        let no_deadline = BakeDay {
            cutoff_at: None,
            ..open.clone()
        };
        assert_eq!(
            kinds(&no_deadline, ts("2027-01-01T00:00:00Z")),
            [OrderingOpen]
        );
        let production = BakeDay {
            online_ordering: false,
            ..open.clone()
        };
        assert_eq!(kinds(&production, now), []);
        for status in [
            BakeDayStatus::Closed,
            BakeDayStatus::Cancelled,
            BakeDayStatus::Done,
        ] {
            assert_eq!(
                kinds(
                    &BakeDay {
                        status,
                        ..both.clone()
                    },
                    now
                ),
                []
            );
        }
    }
}
