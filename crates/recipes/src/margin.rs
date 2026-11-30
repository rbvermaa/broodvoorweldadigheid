//! Margin per product and its cost by ingredient group (F16a, ADR 0059). The margin is the
//! sale price excluding BTW minus the standard cost per piece.

use catalog::company::MarginThreshold;
use catalog::products::Product;
use domain::{Money, VatRate};
use jiff::civil::Date;
use sqlx::PgConnection;

use crate::Error;
use crate::cost::{MilliCents, PieceCost, round_div};
use crate::formula::IngredientRole;
use crate::prices::{StandardCost, standard_costs};

/// How healthy a margin is against the company's [`MarginThreshold`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Health {
    /// At least the threshold ("gezond").
    Healthy,
    /// From 0 up to the threshold ("dun").
    Thin,
    /// Below 0 ("negatief").
    Negative,
    /// No standard cost ("onbekend").
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Margin {
    /// The sale price minus its BTW ([`VatRate::net_part`]).
    pub price_excl: Money,
    pub cost: Option<Money>,
    pub threshold: MarginThreshold,
}

impl Margin {
    #[must_use]
    pub fn new(
        price_incl: Money,
        vat_rate: VatRate,
        cost: Option<Money>,
        threshold: MarginThreshold,
    ) -> Self {
        Self {
            price_excl: vat_rate.net_part(price_incl),
            cost,
            threshold,
        }
    }

    /// Price excluding BTW minus cost; `None` without a cost.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        self.exact().map(|m| {
            Money::from_cents(
                i64::try_from(m.clamp(i128::from(i64::MIN), i128::from(i64::MAX)))
                    .unwrap_or_default(),
            )
        })
    }

    fn exact(&self) -> Option<i128> {
        self.cost
            .map(|cost| i128::from(self.price_excl.cents()) - i128::from(cost.cents()))
    }

    /// The margin as a share of the price excluding BTW, in tenths of a percent, rounded
    /// half up; `None` without a cost or for a price of 0.
    #[must_use]
    pub fn tenths_pct(&self) -> Option<i64> {
        let price = i128::from(self.price_excl.cents());
        let margin = self.exact()?;
        (price > 0).then(|| round_div(margin * 1000, price))
    }

    /// Compared exactly, not through the rounded percentage: healthy when
    /// margin × 100 ≥ threshold × price excluding BTW and the price is above 0.
    #[must_use]
    pub fn health(&self) -> Health {
        let Some(margin) = self.exact() else {
            return Health::Unknown;
        };
        let price = i128::from(self.price_excl.cents());
        if margin < 0 {
            Health::Negative
        } else if price > 0 && margin * 100 >= i128::from(self.threshold.percent()) * price {
            Health::Healthy
        } else {
            Health::Thin
        }
    }
}

/// A product's standard cost and margin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductMargin {
    pub standard: StandardCost,
    /// For a pay-what-you-want product, at its suggested price.
    pub margin: Margin,
}

/// The margin of each product: its recipe's version in use now at the prices valid on
/// `date` ([`standard_costs`]), in the order given.
///
/// # Errors
/// As [`standard_costs`].
pub async fn margins(
    conn: &mut PgConnection,
    products: &[Product],
    date: Date,
    threshold: MarginThreshold,
) -> Result<Vec<ProductMargin>, Error> {
    let ids: Vec<_> = products.iter().map(|p| p.id).collect();
    let costs = standard_costs(conn, &ids, date).await?;
    Ok(products
        .iter()
        .filter_map(|product| {
            let standard = costs
                .iter()
                .find(|c| c.product.product_id == product.id)?
                .clone();
            let margin = Margin::new(
                product.pricing.price_incl(),
                product.vat_rate,
                standard.per_piece(),
                threshold,
            );
            Some(ProductMargin { standard, margin })
        })
        .collect())
}

/// What one group of ingredients adds to the cost of a piece.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupCost {
    pub role: IngredientRole,
    /// For [`crate::cost::STANDARD_PIECES`] pieces, exact.
    pub cost: MilliCents,
    /// One piece in whole cents. The groups add up to [`PieceCost::per_piece`] exactly.
    pub per_piece: Money,
}

/// The cost of a piece split by ingredient role, in the order of [`IngredientRole::ALL`];
/// a role without ingredients is left out. `None` while an ingredient has no price.
#[must_use]
pub fn breakdown(cost: &PieceCost) -> Option<Vec<GroupCost>> {
    let total = cost.per_piece()?;
    let mut groups: Vec<(IngredientRole, i128)> = Vec::new();
    for role in IngredientRole::ALL {
        let lines = cost
            .dough
            .lines
            .iter()
            .filter(|l| l.ingredient.role == role);
        let mut any = false;
        let mut sum = 0;
        for line in lines {
            any = true;
            sum += line.cost.get();
        }
        if any {
            groups.push((role, sum));
        }
    }
    let shares = apportion(
        total.cents(),
        &groups.iter().map(|&(_, c)| c).collect::<Vec<_>>(),
    );
    Some(
        groups
            .into_iter()
            .zip(shares)
            .map(|((role, cost), cents)| GroupCost {
                role,
                cost: MilliCents::from_millicents(cost),
                per_piece: Money::from_cents(cents),
            })
            .collect(),
    )
}

/// Splits `total` cents over non-negative `weights` in proportion, so the parts add up to
/// `total` (largest remainder, ties to the earlier weight). All weights 0: all to the
/// first part.
fn apportion(total: i64, weights: &[i128]) -> Vec<i64> {
    let sum: i128 = weights.iter().sum();
    let mut parts = vec![0_i64; weights.len()];
    if sum <= 0 {
        if let Some(first) = parts.first_mut() {
            *first = total;
        }
        return parts;
    }
    let mut remainders = Vec::with_capacity(weights.len());
    for (index, &weight) in weights.iter().enumerate() {
        let exact = i128::from(total) * weight;
        parts[index] = i64::try_from(exact.div_euclid(sum)).unwrap_or_default();
        remainders.push((exact.rem_euclid(sum), index));
    }
    let left = total - parts.iter().sum::<i64>();
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for &(_, index) in remainders
        .iter()
        .take(usize::try_from(left).unwrap_or_default())
    {
        parts[index] += 1;
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apportion_adds_up_and_breaks_ties_to_the_earlier_part() {
        assert_eq!(apportion(10, &[1, 1, 1]), vec![4, 3, 3]);
        assert_eq!(apportion(0, &[5, 5]), vec![0, 0]);
        assert_eq!(apportion(7, &[0, 0]), vec![7, 0]);
        assert_eq!(apportion(7, &[]), Vec::<i64>::new());
        assert_eq!(apportion(-3, &[1, 2]), vec![-1, -2]);
    }
}
