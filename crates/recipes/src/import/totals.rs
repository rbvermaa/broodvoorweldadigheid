//! What the lines of a part weigh together as read, for checking a draft against its
//! photo (ADR 0061). Rust adds up; a weight the photo prints is only compared.

use super::{DraftProposal, Match, Proposal, ProposedLine};
use crate::formula::Pct;
use crate::recipes::MAX_SOURCE_DOUGH_G;

/// A printed weight within this of the lines' sum is the same weight, in thousandths of a
/// gram: 2 g, or 1% of the printed weight when that is more.
const WEIGHT_TOLERANCE_X1000: u64 = 2_000;
const WEIGHT_TOLERANCE_PCT: u64 = 1;

/// The lines of a part added up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Total {
    /// The lines with grams added up, in thousandths of a gram.
    pub grams_x1000: u64,
    /// The lines without grams: they are not in the sum.
    pub uncounted: usize,
    /// The weight the photo prints for the part, when the sum is not that weight.
    pub printed_differs: Option<u64>,
}

/// Whether the lines' sum is another weight than the printed one: more than 2 g and more
/// than 1% of the printed weight apart.
#[must_use]
pub fn weight_differs(sum_x1000: u64, printed_x1000: u64) -> bool {
    let tolerance =
        WEIGHT_TOLERANCE_X1000.max(printed_x1000.saturating_mul(WEIGHT_TOLERANCE_PCT) / 100);
    sum_x1000.abs_diff(printed_x1000) > tolerance
}

/// How a line counts in a total.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Counts {
    Read,
    /// The line for a part the baker adds to the main recipe: not a line on the photo.
    Added,
    /// The line for a part the baker leaves out of the main recipe.
    LeftOut,
}

fn total_of(draft: &DraftProposal, counts: impl Fn(&ProposedLine) -> Counts) -> Option<Total> {
    let lines: Vec<(&ProposedLine, Counts)> = draft
        .lines
        .iter()
        .map(|line| (line, counts(line)))
        .filter(|(_, counts)| *counts != Counts::LeftOut)
        .collect();
    let mut counted = lines.iter().filter_map(|(line, _)| line.grams_x1000);
    let first = counted.next()?;
    let grams_x1000 = counted.try_fold(first, u64::checked_add)?;
    let added: u64 = lines
        .iter()
        .filter(|(_, counts)| *counts == Counts::Added)
        .filter_map(|(line, _)| line.grams_x1000)
        .sum();
    let read = grams_x1000.saturating_sub(added);
    Some(Total {
        grams_x1000,
        uncounted: lines
            .iter()
            .filter(|(line, counts)| *counts == Counts::Read && line.grams_x1000.is_none())
            .count(),
        printed_differs: draft.printed_grams_x1000.filter(|printed| {
            weight_differs(grams_x1000, *printed) && weight_differs(read, *printed)
        }),
    })
}

impl DraftProposal {
    /// The grams of the lines added up. `None` when no line has grams, or the sum does not
    /// fit.
    #[must_use]
    pub fn total(&self) -> Option<Total> {
        total_of(self, |_| Counts::Read)
    }
}

impl Proposal {
    /// [`DraftProposal::total`] for section `s`. The line for a part the baker may leave
    /// out of the main recipe counts only when `added` says so for that part's section,
    /// and never as a line without grams. A printed weight that fits the lines without
    /// those parts does not differ: the photo may print the dough without its filling.
    #[must_use]
    pub fn total(&self, s: usize, added: impl Fn(usize) -> bool) -> Option<Total> {
        total_of(&self.sections.get(s)?.draft, |line| match line.matched {
            Match::Section(to)
                if self
                    .sections
                    .get(to)
                    .is_some_and(|section| section.add_to_main.is_some()) =>
            {
                if added(to) {
                    Counts::Added
                } else {
                    Counts::LeftOut
                }
            }
            _ => Counts::Read,
        })
    }
}

/// The dough weight, in whole grams, at which a recipe with these lines weighs what was
/// read: each line's grams as read, if any, and its percentage in the recipe. With grams
/// on every line that is their sum; a line without grams adds its share by its
/// percentage. Rounded half up. `None` when no line has grams, or the weight is not 1 to
/// [`MAX_SOURCE_DOUGH_G`].
#[must_use]
pub fn weight_as_read(lines: &[(Option<u64>, Pct)]) -> Option<u32> {
    let mut grams = 0u128;
    let mut with_grams = 0u128;
    let mut all = 0u128;
    for (read, pct) in lines {
        let pct = u128::from(pct.thousandths());
        all += pct;
        if let Some(read) = read {
            grams += u128::from(*read);
            with_grams += pct;
        }
    }
    if with_grams == 0 {
        return None;
    }
    let per_gram = with_grams * 1000;
    let whole = (grams * all * 2 + per_gram) / (per_gram * 2);
    u32::try_from(whole)
        .ok()
        .filter(|grams| (1..=MAX_SOURCE_DOUGH_G).contains(grams))
}
