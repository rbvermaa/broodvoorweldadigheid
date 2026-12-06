//! The "Instagram post" card on the bake day page (ADR 0066): a model drafts a caption
//! from public shop facts, the owner reads it, copies it and posts it by hand. Nothing is
//! posted from here, and no customer data goes into the prompt.

use crate::components::SelectOption;

/// A draft as the card shows it.
pub struct Shown {
    pub field_id: String,
    pub caption: String,
    /// When and by which model, and the wish it was asked with.
    pub meta: String,
    pub warnings: Vec<String>,
}

/// A caption without a model, and the prompt for a chat app.
pub struct Fallback {
    pub caption: String,
    pub prompt: String,
}

pub struct Card {
    /// Where "Write a post" posts, and what the card polls.
    pub action: String,
    pub poll: String,
    pub writing: bool,
    /// Why the newest draft failed, as a sentence; empty when it did not.
    pub failed: String,
    pub latest: Option<Shown>,
    pub earlier: Vec<Shown>,
    /// The models to write with; empty when none is set up.
    pub read_with: Vec<SelectOption>,
    pub fallback: Option<Fallback>,
    /// Whether a draft exists, so the button says "Try again".
    pub again: bool,
}

#[cfg(not(feature = "ai"))]
pub fn routes() -> axum::Router<crate::state::AppState> {
    axum::Router::new()
}

/// Without the `ai` feature there is no card.
#[cfg(not(feature = "ai"))]
pub fn card(
    _: &crate::state::AppState,
    _: &mut sqlx::PgConnection,
    _: &bakedays::BakeDay,
) -> std::future::Ready<super::Step<Option<Card>>> {
    std::future::ready(Ok(None))
}

#[cfg(feature = "ai")]
pub use with_ai::{card, routes};

#[cfg(feature = "ai")]
mod with_ai {
    use ai::social::{
        self, Attempt, CharityFact, Draft, Facts, MenuFact, NewDraft, PickupFact, Texts, Warning,
    };
    use ai::tasks::Status;
    use ai::{AiProvider, Choice};
    use auth::Permission;
    use axum::Router;
    use axum::extract::{Form, Path, State};
    use axum::http::HeaderMap;
    use axum::response::Response;
    use axum::routing::post;
    use bakedays::{BakeDay, BakeDayStatus, calendar};
    use catalog::company::{self, InstagramTexts};
    use domain::in_bakery_time;
    use sqlx::PgConnection;

    use super::{Card, Fallback, Shown};
    use crate::ai_reader;
    use crate::backoffice::bake_days::{day_path, load};
    use crate::backoffice::form::Fields;
    use crate::backoffice::settings::provider_label;
    use crate::backoffice::{Rejection, Step, fail, not_found, redirect, require, t, t_with};
    use crate::components::SelectOption;
    use crate::staff::Staff;
    use crate::state::AppState;

    pub fn routes() -> Router<AppState> {
        Router::new().route("/staff/bake-days/{id}/instagram", post(write))
    }

    /// A post announces a drop people can still order from or look forward to.
    const fn offered(day: &BakeDay) -> bool {
        day.online_ordering && !matches!(day.status, BakeDayStatus::Cancelled | BakeDayStatus::Done)
    }

    fn configured(state: &AppState) -> Vec<Choice> {
        state
            .ai
            .as_deref()
            .map(ai_reader::Reader::configured)
            .unwrap_or_default()
    }

    /// What the public drop page shows, as the prompt and the template caption use it.
    /// Nothing about orders or customers is read.
    async fn facts(state: &AppState, conn: &mut PgConnection, day: &BakeDay) -> Step<Facts> {
        let drop = calendar::announcement(conn, day.id)
            .await
            .map_err(|e| fail(state, &e))?;
        let bakery = company::contact(conn)
            .await
            .map_err(|e| fail(state, &e))?
            .name;
        let i18n = &state.i18n;
        let pickup = drop.pickups.first().map(|pickup| {
            let starts = in_bakery_time(pickup.starts_at);
            PickupFact {
                day: i18n.long_date(starts.date()),
                from: i18n::time(starts.time()),
                until: i18n::time(in_bakery_time(pickup.ends_at).time()),
                place: pickup.location_name.clone(),
                address: pickup.address.clone(),
            }
        });
        let deadline = drop.cutoff_at.map(|at| {
            let at = in_bakery_time(at);
            format!("{}, {}", i18n.long_date(at.date()), i18n::time(at.time()))
        });
        let menu = drop
            .menu
            .iter()
            .map(|item| {
                let price = i18n.money(item.price_incl.cents());
                MenuFact {
                    name: item.name.clone(),
                    description: item.description.clone(),
                    weight_g: Some(item.unit_weight_g).filter(|grams| *grams > 0),
                    price: if item.pay_what_you_want {
                        format!("pay what you want, suggested {price}")
                    } else {
                        price
                    },
                }
            })
            .collect();
        Ok(Facts {
            bakery,
            bake_day: i18n.long_date(drop.date),
            pickup,
            deadline,
            menu,
            charity: drop.charity.map(|charity| CharityFact {
                name: charity.name,
                text: charity.description,
            }),
        })
    }

    fn dutch(state: &AppState, id: &str, args: &[(&str, &str)]) -> Step<String> {
        let mut fluent = i18n::FluentArgs::new();
        for (name, value) in args {
            fluent.set(*name, *value);
        }
        state
            .i18n
            .t(id, Some(&fluent))
            .map_err(|e| fail(state, &e).into())
    }

    /// A caption without a model, in the order of the style: what is baked, the charity,
    /// the practical line.
    fn template(state: &AppState, facts: &Facts) -> Step<String> {
        let breads: Vec<&str> = facts.menu.iter().map(|item| item.name.as_str()).collect();
        let mut parts = vec![if breads.is_empty() {
            dutch(
                state,
                "instagram-template-baked-no-menu",
                &[("day", &facts.bake_day)],
            )?
        } else {
            dutch(
                state,
                "instagram-template-baked",
                &[("day", &facts.bake_day), ("breads", &breads.join(", "))],
            )?
        }];
        if let Some(charity) = &facts.charity {
            parts.push(dutch(
                state,
                "instagram-template-charity",
                &[("charity", &charity.name)],
            )?);
        }
        let mut practical = vec![match &facts.deadline {
            Some(deadline) => dutch(state, "instagram-template-order", &[("deadline", deadline)])?,
            None => dutch(state, "instagram-template-order-open", &[])?,
        }];
        if let Some(pickup) = &facts.pickup {
            practical.push(dutch(
                state,
                "instagram-template-pickup",
                &[
                    ("day", &pickup.day),
                    ("from", &pickup.from),
                    ("until", &pickup.until),
                    ("place", &pickup.place),
                ],
            )?);
        }
        parts.push(practical.join(" "));
        Ok(parts.join("\n\n"))
    }

    const fn texts(stored: &InstagramTexts) -> Texts<'_> {
        Texts {
            instructions: stored.instructions.as_str(),
            style: stored.style.as_str(),
            examples: stored.examples.as_str(),
        }
    }

    fn warning(state: &AppState, warning: &Warning) -> String {
        match warning {
            Warning::Url => t(state, "instagram-warning-url"),
            Warning::Hashtag => t(state, "instagram-warning-hashtag"),
            Warning::UnknownTime(time) => {
                t_with(state, "instagram-warning-time", &[("time", time.clone())])
            }
            Warning::UnknownDay(day) => {
                t_with(state, "instagram-warning-day", &[("day", day.clone())])
            }
            Warning::TooLong(length) => t_with(
                state,
                "instagram-warning-long",
                &[
                    ("n", length.to_string()),
                    ("max", social::MAX_CAPTION_CHARS.to_string()),
                ],
            ),
        }
    }

    fn shown(state: &AppState, draft: &Draft, caption: String) -> Shown {
        let at = in_bakery_time(draft.task.finished_at.unwrap_or(draft.task.created_at));
        let args = [
            ("date", state.staff_i18n.compact_date(at.date())),
            ("time", i18n::time(at.time())),
            (
                "model",
                draft
                    .task
                    .answered_model
                    .clone()
                    .unwrap_or_else(|| draft.task.model.clone()),
            ),
            ("hint", draft.hint.clone()),
        ];
        let meta = if draft.hint.is_empty() {
            "instagram-draft-meta"
        } else {
            "instagram-draft-meta-hint"
        };
        Shown {
            field_id: format!("instagram-draft-{}", draft.task.id.get()),
            meta: t_with(state, meta, &args),
            warnings: draft
                .warnings(&caption)
                .iter()
                .map(|w| warning(state, w))
                .collect(),
            caption,
        }
    }

    async fn preferred(state: &AppState, conn: &mut PgConnection) -> Step<Option<AiProvider>> {
        let Some(reader) = state.ai.as_deref() else {
            return Ok(None);
        };
        let preferred = company::import_provider(conn)
            .await
            .map_err(|e| fail(state, &e))?;
        Ok(reader.pick(preferred))
    }

    fn read_with(state: &AppState, chosen: Option<AiProvider>) -> Vec<SelectOption> {
        configured(state)
            .into_iter()
            .map(|choice| {
                let name = choice
                    .label
                    .unwrap_or_else(|| t(state, provider_label(choice.provider)));
                SelectOption {
                    value: choice.provider.slug().to_owned(),
                    label: t_with(
                        state,
                        "import-read-with-model",
                        &[("name", name), ("model", choice.model)],
                    ),
                    selected: Some(choice.provider) == chosen,
                }
            })
            .collect()
    }

    /// Whether a model is still writing this draft.
    fn writing(state: &AppState, draft: &Draft) -> bool {
        matches!(draft.task.status, Status::Pending | Status::Running)
            && !ai_reader::is_stale(state.ai.as_deref(), &draft.task, state.clock.now())
    }

    /// `None` for a drop that sells nothing online, or that is cancelled or done.
    pub async fn card(
        state: &AppState,
        conn: &mut PgConnection,
        day: &BakeDay,
    ) -> Step<Option<Card>> {
        if !offered(day) {
            return Ok(None);
        }
        let drafts = social::for_day(conn, day.id)
            .await
            .map_err(|e| fail(state, &e))?;
        let chosen = preferred(state, conn).await?;
        let read_with = read_with(state, chosen);
        let fallback = if read_with.is_empty() {
            let facts = facts(state, conn, day).await?;
            let stored = company::instagram_texts(conn)
                .await
                .map_err(|e| fail(state, &e))?;
            let prompt = social::prompt(
                texts(&stored),
                &facts,
                Attempt {
                    earlier: &[],
                    hint: "",
                },
            );
            Some(Fallback {
                caption: template(state, &facts)?,
                prompt: prompt.chat(),
            })
        } else {
            None
        };

        let mut waiting = false;
        let mut failed = String::new();
        let mut latest = None;
        let mut earlier = Vec::new();
        for (n, draft) in drafts.iter().enumerate() {
            let newest = n == 0;
            match (draft.task.status, draft.caption()) {
                (Status::Done, Some(caption)) => {
                    let shown = shown(state, draft, caption);
                    if newest {
                        latest = Some(shown);
                    } else {
                        earlier.push(shown);
                    }
                }
                (Status::Pending | Status::Running, _) if newest => {
                    if writing(state, draft) {
                        waiting = true;
                    } else {
                        failed = t(state, "instagram-interrupted");
                    }
                }
                (Status::Failed | Status::Done, _) if newest => {
                    failed = draft
                        .task
                        .error
                        .clone()
                        .unwrap_or_else(|| t(state, "instagram-unreadable"));
                }
                _ => {}
            }
        }
        if !failed.is_empty() {
            failed = t_with(state, "import-failed-reason", &[("reason", failed)]);
        }
        let path = day_path(day.id);
        Ok(Some(Card {
            action: format!("{path}/instagram"),
            poll: path,
            writing: waiting,
            failed,
            latest,
            earlier,
            read_with,
            fallback,
            again: !drafts.is_empty(),
        }))
    }

    /// The model the form asks for when it is set up, else the default.
    async fn provider(
        state: &AppState,
        conn: &mut PgConnection,
        fields: &Fields,
    ) -> Step<Option<AiProvider>> {
        let asked = AiProvider::from_slug(fields.text("read_with")).ok();
        match asked {
            Some(asked)
                if configured(state)
                    .iter()
                    .any(|choice| choice.provider == asked) =>
            {
                Ok(Some(asked))
            }
            _ => preferred(state, conn).await,
        }
    }

    /// Queues a draft and goes back to the card, which waits for it.
    pub async fn write(
        State(state): State<AppState>,
        staff: Staff,
        headers: HeaderMap,
        Path(id): Path<String>,
        Form(fields): Form<Fields>,
    ) -> Response {
        let run = async {
            require(&state, &staff, Permission::ManageBakeDays)?;
            let day = load(&state, &id).await?;
            if !offered(&day) {
                return Err(not_found(&state).into());
            }
            let back = format!("{}#instagram", day_path(day.id));
            let mut tx = state.pool.begin().await.map_err(|e| fail(&state, &e))?;
            let conn: &mut PgConnection = &mut tx;
            // One draft at a time per drop, also when two posts arrive together.
            social::lock_day(conn, day.id)
                .await
                .map_err(|e| fail(&state, &e))?;
            let Some(provider) = provider(&state, conn, &fields).await? else {
                return Ok(redirect(&headers, back));
            };
            let model = state
                .ai
                .as_deref()
                .map(|reader| reader.task_model(provider))
                .transpose()
                .map_err(|e| fail(&state, &e))?
                .flatten()
                .ok_or_else(|| fail(&state, &"the provider is not set up"))?;
            let hint: String = fields
                .text("hint")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(social::MAX_HINT_CHARS)
                .collect();
            let stored = company::instagram_texts(conn)
                .await
                .map_err(|e| fail(&state, &e))?;
            let facts = facts(&state, conn, &day).await?;
            let drafts = social::for_day(conn, day.id)
                .await
                .map_err(|e| fail(&state, &e))?;
            if drafts.first().is_some_and(|draft| writing(&state, draft)) {
                return Ok(redirect(&headers, back));
            }
            let earlier: Vec<String> = drafts.iter().filter_map(Draft::caption).collect();
            let prompt = social::prompt(
                texts(&stored),
                &facts,
                Attempt {
                    earlier: &earlier,
                    hint: &hint,
                },
            );
            let task = social::create(
                conn,
                state.clock.as_ref(),
                &NewDraft {
                    day: day.id,
                    model: &model,
                    prompt: &prompt,
                    facts: &facts.block(),
                    no_hashtags: social::forbids_hashtags(&stored.style),
                    hint: &hint,
                    staff_user_id: Some(staff.0.id),
                },
            )
            .await
            .map_err(|e| fail(&state, &e))?;
            tx.commit().await.map_err(|e| fail(&state, &e))?;
            tracing::info!(
                staff = staff.0.id.get(),
                bake_day = day.id.get(),
                task = task.get(),
                provider = provider.slug(),
                "instagram post draft asked"
            );
            ai_reader::start_post(state.clone(), task, provider, prompt);
            Ok(redirect(&headers, back))
        };
        run.await.unwrap_or_else(Rejection::into_response)
    }
}
