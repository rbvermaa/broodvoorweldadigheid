use std::time::Duration;

use domain::{OrderId, ProviderPaymentId};
use tokio::task::JoinSet;

use super::webhook::{Settled, TryAgain, settle};
use crate::AppState;
use crate::background::Shutdown;

fn failed(err: impl std::fmt::Display) -> TryAgain {
    TryAgain(err.to_string())
}

async fn check(state: &AppState, reference: String) -> Result<(), TryAgain> {
    let id = ProviderPaymentId::new(reference).map_err(failed)?;
    let settled = tokio::time::timeout(Duration::from_secs(8), settle(state, &id))
        .await
        .map_err(failed)??;
    if settled == Settled::Ignored {
        return Err(failed("payment could not be matched"));
    }
    Ok(())
}

pub async fn recheck_order(state: &AppState, order: OrderId) -> Result<(), TryAgain> {
    let payments = {
        let mut conn = state.pool.acquire().await.map_err(failed)?;
        orders::payments_of(&mut conn, order)
            .await
            .map_err(failed)?
    };
    check_all(
        state,
        payments
            .into_iter()
            .filter(|p| !p.status.is_final())
            .map(|p| p.reference),
    )
    .await
}

async fn check_all(
    state: &AppState,
    references: impl IntoIterator<Item = String>,
) -> Result<(), TryAgain> {
    let mut tasks = JoinSet::new();
    for reference in references {
        let state = state.clone();
        tasks.spawn(async move { check(&state, reference).await });
    }
    let mut result = Ok(());
    while let Some(joined) = tasks.join_next().await {
        if let Err(err) = joined.map_err(failed).and_then(std::convert::identity) {
            tracing::warn!(error = %err, "payment check failed");
            result = Err(err);
        }
    }
    result
}

pub async fn recover_payments(state: &AppState) -> Result<(), TryAgain> {
    let references = {
        let mut conn = state.pool.acquire().await.map_err(failed)?;
        orders::claim_payment_checks(&mut conn, state.clock.as_ref())
            .await
            .map_err(failed)?
    };
    check_all(state, references).await
}

pub async fn run_recovery(state: AppState, shutdown: Shutdown) {
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = shutdown.wait() => return,
            _ = timer.tick() => {
                if let Err(error) = recover_payments(&state).await {
                    tracing::warn!(%error, "could not recheck all outstanding payments");
                }
            }
        }
    }
}
