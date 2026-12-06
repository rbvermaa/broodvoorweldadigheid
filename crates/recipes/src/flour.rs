//! Keeps a version's own flour lines, the main dough, at exactly 100% together (F14,
//! ADR 0053): an edit to one flour line moves the others in proportion. Other lines keep
//! their percentages. Pure: no I/O.

use crate::Error;
use crate::formula::{Pct, pct_for_grams};
use crate::recipes::MAX_LINE_PCT;

const HUNDRED: u32 = Pct::HUNDRED.thousandths();
/// The step every flour percentage this module works out is a multiple of: 0.1%.
const TENTH: u32 = 100;
/// The step of a line that is not flour below 1%: 0.01% ([`step_line`]).
const HUNDREDTH: u32 = 10;

/// One line of a version as the flour rules see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Share {
    pub pct: Pct,
    /// An ingredient with role flour directly in the version, not a starter or sub-recipe.
    pub flour: bool,
}

/// What was typed: a percentage, or grams at the dough weight the page showed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Amount {
    Pct(Pct),
    Grams { grams: u64, dough_grams: u64 },
}

/// One change to the lines of a version, by index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Set {
        index: usize,
        amount: Amount,
    },
    /// A line at the end.
    Add {
        flour: bool,
        amount: Amount,
    },
    Remove {
        index: usize,
    },
    /// The line holds another ingredient or sub-recipe, flour or not, at its percentage.
    Swap {
        index: usize,
        flour: bool,
    },
}

/// Whether the own flour lines add up to exactly 100%; true without flour lines, whose
/// base is another one (ADR 0053).
#[must_use]
pub fn is_hundred(lines: &[Share]) -> bool {
    let flour: Vec<u64> = lines
        .iter()
        .filter(|line| line.flour)
        .map(|line| u64::from(line.pct.thousandths()))
        .collect();
    flour.is_empty() || flour.iter().sum::<u64>() == u64::from(HUNDRED)
}

/// The percentages with the flour lines scaled in proportion to exactly 100%, each a
/// multiple of 0.1% and at least 0.1%; the other lines as they are.
#[must_use]
pub fn to_hundred(lines: &[Share]) -> Vec<Pct> {
    let flour: Vec<usize> = flour_indexes(lines, None);
    let weights: Vec<u128> = flour
        .iter()
        .map(|&i| u128::from(lines[i].pct.thousandths()))
        .collect();
    let mut pcts: Vec<Pct> = lines.iter().map(|line| line.pct).collect();
    if let Some(parts) = spread_tenths(HUNDRED, &weights) {
        for (index, part) in flour.into_iter().zip(parts) {
            pcts[index] = Pct::from_thousandths(part);
        }
    }
    pcts
}

/// The percentages rounded as a recipe read from photos is stored: the flour lines above
/// 0% scaled to exactly 100% in steps of 0.1% ([`to_hundred`]), every other line
/// [`step_line`]ped. A line at 0% stays 0%, so it is still flagged rather than made part
/// of the recipe.
#[must_use]
pub fn round_steps(lines: &[Share]) -> Vec<Pct> {
    let counted: Vec<Share> = lines
        .iter()
        .map(|line| Share {
            flour: line.flour && line.pct.thousandths() > 0,
            ..*line
        })
        .collect();
    let mut pcts = to_hundred(&counted);
    for (pct, line) in pcts.iter_mut().zip(&counted) {
        if !line.flour {
            *pct = step_line(*pct);
        }
    }
    pcts
}

/// The percentages of every line after `edit`, in order.
///
/// A flour line set to p%: the other flour lines share 100% − p% in proportion to what
/// they had, at least 0.1% each, so p% can be at most 100% minus 0.1% per other
/// flour line. Grams typed on a flour line: the flour shares follow the grams, the other
/// flour lines keeping theirs. An added flour line takes its share from the others the
/// same way; the first flour line is 100%. A removed flour line's share goes back to the
/// others in proportion. Every flour edit brings the flour back to exactly 100%, every
/// flour line a multiple of 0.1%. A percentage worked out or typed for another line is
/// rounded half up to 0.1%, or to 0.01% below 1% ([`step_line`]; ADR 0053, "Rounding"). A swap
/// keeps the line's percentage; a line that stops being flour gives its share back to the
/// other flour lines, and one that becomes flour takes its share from them, as an added
/// flour line does.
///
/// # Errors
/// [`Error::Invalid`] (`"pct"` or `"grams"`) for an amount of zero or one that does not
/// make a percentage up to 1000%, or an index past the end ([`Error::Invalid`]`("line")`);
/// [`Error::FlourOnly`] for a percentage other than 100% on the only flour line;
/// [`Error::FlourTooHigh`] for a percentage that leaves the other flour lines no room.
pub fn apply(lines: &[Share], edit: &Edit) -> Result<Vec<Pct>, Error> {
    let mut pcts: Vec<Pct> = lines.iter().map(|line| line.pct).collect();
    match *edit {
        Edit::Set { index, amount } => {
            let line = lines.get(index).ok_or(Error::Invalid("line"))?;
            if line.flour {
                return flour_at(lines, Some(index), amount);
            }
            pcts[index] = plain(lines, amount)?;
            Ok(pcts)
        }
        Edit::Add {
            flour: true,
            amount,
        } => flour_at(lines, None, amount),
        Edit::Add { amount, .. } => {
            pcts.push(plain(lines, amount)?);
            Ok(pcts)
        }
        Edit::Remove { index } => {
            let line = lines.get(index).ok_or(Error::Invalid("line"))?;
            let mut rest = lines.to_vec();
            rest.remove(index);
            Ok(if line.flour {
                to_hundred(&rest)
            } else {
                rest.iter().map(|line| line.pct).collect()
            })
        }
        Edit::Swap { index, flour } => {
            let line = lines.get(index).ok_or(Error::Invalid("line"))?;
            match (line.flour, flour) {
                (true, false) => {
                    let mut after = lines.to_vec();
                    after[index].flour = false;
                    Ok(to_hundred(&after))
                }
                (false, true) => {
                    let mut rest = lines.to_vec();
                    rest.remove(index);
                    let mut after = flour_at(&rest, None, Amount::Pct(line.pct))?;
                    let swapped = after.pop().unwrap_or(line.pct);
                    after.insert(index, swapped);
                    Ok(after)
                }
                _ => Ok(pcts),
            }
        }
    }
}

/// The dough weight after `edit` that keeps what the baker sees: grams typed on a flour
/// line keep the other flour lines' grams, so all flour weighs their grams plus the typed
/// grams and every other line follows it. Any other edit keeps the grams per percent
/// ([`crate::dough_for_sum`]). Rounded half up.
#[must_use]
pub fn dough_after(lines: &[Share], dough_grams: u64, edit: &Edit, after: &[Pct]) -> u64 {
    let sum = |pcts: &mut dyn Iterator<Item = Pct>| -> u128 {
        pcts.map(|pct| u128::from(pct.thousandths())).sum()
    };
    let old_sum = sum(&mut lines.iter().map(|line| line.pct));
    let new_sum = sum(&mut after.iter().copied());
    let flour_grams = match *edit {
        Edit::Set {
            index,
            amount: Amount::Grams { grams, .. },
        } if lines.get(index).is_some_and(|line| line.flour) => Some((grams, Some(index))),
        Edit::Add {
            flour: true,
            amount: Amount::Grams { grams, .. },
        } => Some((grams, None)),
        _ => None,
    };
    let (numerator, denominator) = match flour_grams {
        Some((grams, index)) if old_sum > 0 => {
            let others: u128 = flour_indexes(lines, index)
                .iter()
                .map(|&i| u128::from(lines[i].pct.thousandths()))
                .sum();
            (
                new_sum * (others * u128::from(dough_grams) + u128::from(grams) * old_sum),
                old_sum * u128::from(HUNDRED),
            )
        }
        Some((grams, _)) => (new_sum * u128::from(grams), u128::from(HUNDRED)),
        None if old_sum > 0 => (u128::from(dough_grams) * new_sum, old_sum),
        None => return dough_grams,
    };
    u64::try_from((numerator * 2 + denominator) / (denominator * 2)).unwrap_or(u64::MAX)
}

fn flour_indexes(lines: &[Share], except: Option<usize>) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter(|&(i, line)| line.flour && Some(i) != except)
        .map(|(i, _)| i)
        .collect()
}

/// The percentage for a line that is not flour ([`step_line`]).
fn plain(lines: &[Share], amount: Amount) -> Result<Pct, Error> {
    let (pct, field) = match amount {
        Amount::Pct(pct) => (Some(pct), "pct"),
        Amount::Grams { grams, dough_grams } => {
            let line_sum = lines
                .iter()
                .map(|line| u64::from(line.pct.thousandths()))
                .sum();
            (
                pct_for_grams(grams, dough_grams, line_sum).filter(|_| dough_grams > 0),
                "grams",
            )
        }
    };
    pct.filter(|pct| *pct <= MAX_LINE_PCT)
        .map(step_line)
        .filter(|pct| pct.thousandths() > 0)
        .ok_or(Error::Invalid(field))
}

/// The percentages once flour line `index` (or a new flour line at the end, for `None`)
/// gets `amount` and the other flour lines move to keep 100%.
fn flour_at(lines: &[Share], index: Option<usize>, amount: Amount) -> Result<Vec<Pct>, Error> {
    let amount = match amount {
        Amount::Pct(pct) if pct <= MAX_LINE_PCT => Amount::Pct(step(pct)),
        grams => grams,
    };
    let others = flour_indexes(lines, index);
    let mut pcts: Vec<Pct> = lines.iter().map(|line| line.pct).collect();
    let at = index.unwrap_or_else(|| {
        pcts.push(Pct::default());
        pcts.len() - 1
    });
    let other_weights = |scale: u128| -> Vec<u128> {
        others
            .iter()
            .map(|&i| u128::from(lines[i].pct.thousandths()) * scale)
            .collect()
    };
    let place = |pcts: &mut [Pct], parts: Vec<u32>| {
        for (&i, part) in others.iter().zip(&parts) {
            pcts[i] = Pct::from_thousandths(*part);
        }
        parts.get(others.len()).copied()
    };
    match amount {
        Amount::Pct(pct) if pct.thousandths() == 0 || pct > MAX_LINE_PCT => {
            Err(Error::Invalid("pct"))
        }
        Amount::Grams { grams: 0, .. } | Amount::Grams { dough_grams: 0, .. } => {
            Err(Error::Invalid("grams"))
        }
        _ if others.is_empty() => {
            if matches!(amount, Amount::Pct(pct) if pct != Pct::HUNDRED) && index.is_some() {
                return Err(Error::FlourOnly);
            }
            pcts[at] = Pct::HUNDRED;
            Ok(pcts)
        }
        Amount::Pct(pct) => {
            let room = u32::try_from(others.len()).unwrap_or(u32::MAX);
            let max = HUNDRED.saturating_sub(room.saturating_mul(TENTH));
            if pct.thousandths() > max {
                return Err(Error::FlourTooHigh(Pct::from_thousandths(max)));
            }
            let parts = spread_tenths(HUNDRED - pct.thousandths(), &other_weights(1))
                .ok_or(Error::Invalid("pct"))?;
            place(&mut pcts, parts);
            pcts[at] = pct;
            Ok(pcts)
        }
        Amount::Grams { grams, dough_grams } => {
            let line_sum: u128 = lines
                .iter()
                .map(|line| u128::from(line.pct.thousandths()))
                .sum();
            let mut weights = other_weights(u128::from(dough_grams));
            weights.push(u128::from(grams) * line_sum);
            let parts = spread_tenths(HUNDRED, &weights).ok_or(Error::Invalid("grams"))?;
            pcts[at] = Pct::from_thousandths(place(&mut pcts, parts).unwrap_or_default());
            Ok(pcts)
        }
    }
}

/// `pct` half up to 0.1%; anything above 0% is at least 0.1%: how a flour line's
/// percentage and a starter's hydration that is typed or worked out is stored (ADR 0053,
/// "Rounding").
#[must_use]
pub fn step(pct: Pct) -> Pct {
    if pct.thousandths() == 0 {
        pct
    } else {
        Pct::from_thousandths(pct.round_tenths().thousandths().max(TENTH))
    }
}

/// `pct` as a line that is not flour stores it when typed or worked out (ADR 0053,
/// "Rounding"): below 1% half up to 0.01%, so a little yeast in a large batch keeps its
/// grams; from 1% on half up to 0.1% ([`Pct::round_small`]). Anything above 0% is at
/// least 0.01%.
#[must_use]
pub fn step_line(pct: Pct) -> Pct {
    if pct.thousandths() == 0 {
        pct
    } else {
        Pct::from_thousandths(pct.round_small().thousandths().max(HUNDREDTH))
    }
}

/// [`step`] for a flour line, [`step_line`] for any other line.
#[must_use]
pub fn step_for(share: Share) -> Pct {
    if share.flour {
        step(share.pct)
    } else {
        step_line(share.pct)
    }
}

/// [`spread`] in steps of 0.1%: `total` thousandths, a multiple of 0.1%, split into parts
/// that are multiples of 0.1% too.
fn spread_tenths(total: u32, weights: &[u128]) -> Option<Vec<u32>> {
    spread(total / TENTH, weights).map(|parts| parts.into_iter().map(|part| part * TENTH).collect())
}

/// Splits `total` thousandths over `weights` in proportion, in whole thousandths that add
/// up to `total` (largest remainder, ties to the earlier weight), at least 1 each: a part
/// that would be 0 gets 1 from the largest part. Equal parts when every weight is 0.
/// `None` without weights or when `total` cannot give each at least 1.
fn spread(total: u32, weights: &[u128]) -> Option<Vec<u32>> {
    if weights.is_empty() || u128::from(total) < len(weights) {
        return None;
    }
    let sum: u128 = weights.iter().sum();
    let (weights, sum) = if sum == 0 {
        (vec![1; weights.len()], len(weights))
    } else {
        (weights.to_vec(), sum)
    };
    let mut parts: Vec<u32> = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(u128, usize)> = Vec::with_capacity(weights.len());
    for (index, weight) in weights.iter().enumerate() {
        let exact = u128::from(total) * weight;
        parts.push(u32::try_from(exact / sum).unwrap_or(u32::MAX));
        remainders.push((exact % sum, index));
    }
    let left = total - parts.iter().sum::<u32>();
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for &(_, index) in remainders
        .iter()
        .take(usize::try_from(left).unwrap_or(usize::MAX))
    {
        parts[index] += 1;
    }
    while let Some(zero) = parts.iter().position(|part| *part == 0) {
        let largest = (0..parts.len()).max_by_key(|&i| (parts[i], std::cmp::Reverse(i)))?;
        parts[largest] -= 1;
        parts[zero] = 1;
    }
    Some(parts)
}

fn len(weights: &[u128]) -> u128 {
    u128::try_from(weights.len()).unwrap_or(u128::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_adds_up_with_at_least_one_each() {
        assert_eq!(spread(10, &[1, 1, 1]), Some(vec![4, 3, 3]));
        assert_eq!(spread(5, &[0, 0]), Some(vec![3, 2]));
        assert_eq!(spread(3, &[1_000_000, 1, 1]), Some(vec![1, 1, 1]));
        assert_eq!(spread(100, &[1_000_000, 1, 1]), Some(vec![98, 1, 1]));
        assert_eq!(spread(1, &[1, 1]), None);
        assert_eq!(spread(1, &[]), None);
    }
}
