//! Dice expression parser and evaluator: `"2d6+1d4+3"`, `"2d20kh1-1"`, `"4d6kh3"`.
//!
//! Anti-DoS limits: <= 16 terms, <= 100 dice per term, <= 1000 sides,
//! <= 8 selectors per term, <= 6 digits per number, <= 256 chars input.

use std::fmt;

use rand::{Rng, RngExt};
use serde::{Deserialize, Serialize};

pub const MAX_TERMS: usize = 16;
pub const MAX_DICE: u32 = 100;
pub const MAX_SIDES: u32 = 1000;
pub const MAX_SELECTORS: usize = 8;
pub const MAX_NUMBER_DIGITS: usize = 6;
pub const MAX_INPUT_LEN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectorKind {
    KeepHighest,
    KeepLowest,
    DropHighest,
    DropLowest,
}

impl fmt::Display for SelectorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::KeepHighest => "kh",
            Self::KeepLowest => "kl",
            Self::DropHighest => "dh",
            Self::DropLowest => "dl",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Selector {
    pub kind: SelectorKind,
    pub count: u32,
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.kind, self.count)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Term {
    Dice {
        count: u32,
        sides: u32,
        selectors: Vec<Selector>,
    },
    Constant(i64),
}

impl fmt::Display for Term {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dice {
                count,
                sides,
                selectors,
            } => {
                write!(f, "{count}d{sides}")?;
                for sel in selectors {
                    write!(f, "{sel}")?;
                }
                Ok(())
            }
            Self::Constant(value) => write!(f, "{value}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedTerm {
    /// `+1` or `-1`.
    pub sign: i32,
    pub term: Term,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DiceExpression {
    pub terms: Vec<SignedTerm>,
}

impl From<DiceExpression> for String {
    fn from(expr: DiceExpression) -> Self {
        expr.to_string()
    }
}

impl TryFrom<String> for DiceExpression {
    type Error = DiceParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DiceParseError {
    #[error("empty dice expression")]
    EmptyInput,
    #[error("input longer than {limit} characters")]
    InputTooLong { limit: usize },
    #[error("more than {limit} terms")]
    TooManyTerms { limit: usize },
    #[error("unexpected character {found:?} at position {at}")]
    UnexpectedCharacter { found: char, at: usize },
    #[error("expression ends with + or -")]
    TrailingOperator,
    #[error("expected a digit at position {at}")]
    ExpectedDigit { at: usize },
    #[error("number at position {at} has more than {limit} digits")]
    DigitsTooLong { limit: usize, at: usize },
    #[error("dice count {count} out of range 1..={limit}")]
    DiceCountOutOfRange { count: u32, limit: u32 },
    #[error("die size {sides} out of range 1..={limit}")]
    SidesOutOfRange { sides: u32, limit: u32 },
    #[error("selector at position {at} keeps/drops zero dice")]
    SelectorCountZero { at: usize },
    #[error("more than {limit} selectors at position {at}")]
    TooManySelectors { limit: usize, at: usize },
    #[error("selector #{selector} needs {needed} dice but the term has only {dice}")]
    SelectorsExceedDice {
        needed: u32,
        dice: u32,
        selector: usize,
    },
}

impl DiceExpression {
    pub fn parse(input: &str) -> Result<Self, DiceParseError> {
        if input.len() > MAX_INPUT_LEN {
            return Err(DiceParseError::InputTooLong {
                limit: MAX_INPUT_LEN,
            });
        }
        if !input.is_ascii() {
            let (at, found) = input
                .char_indices()
                .find(|(_, c)| !c.is_ascii())
                .unwrap_or((0, '?'));
            return Err(DiceParseError::UnexpectedCharacter { found, at });
        }

        let lower = input.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut pos = 0usize;
        skip_ws(bytes, &mut pos);
        if pos >= bytes.len() {
            return Err(DiceParseError::EmptyInput);
        }

        let mut terms = Vec::new();
        while pos < bytes.len() {
            let sign = if terms.is_empty() {
                match bytes[pos] {
                    b'+' | b'-' => {
                        let sign = if bytes[pos] == b'-' { -1 } else { 1 };
                        pos += 1;
                        skip_ws(bytes, &mut pos);
                        if pos >= bytes.len() {
                            return Err(DiceParseError::TrailingOperator);
                        }
                        sign
                    }
                    b'0'..=b'9' | b'd' => 1,
                    other => {
                        return Err(DiceParseError::UnexpectedCharacter {
                            found: char::from(other),
                            at: pos,
                        });
                    }
                }
            } else {
                match bytes[pos] {
                    b'+' | b'-' => {
                        let sign = if bytes[pos] == b'-' { -1 } else { 1 };
                        pos += 1;
                        skip_ws(bytes, &mut pos);
                        if pos >= bytes.len() {
                            return Err(DiceParseError::TrailingOperator);
                        }
                        sign
                    }
                    other => {
                        return Err(DiceParseError::UnexpectedCharacter {
                            found: char::from(other),
                            at: pos,
                        });
                    }
                }
            };
            let term = parse_term(bytes, &mut pos)?;
            if terms.len() >= MAX_TERMS {
                return Err(DiceParseError::TooManyTerms { limit: MAX_TERMS });
            }
            terms.push(SignedTerm { sign, term });
            skip_ws(bytes, &mut pos);
        }
        Ok(Self { terms })
    }

    pub fn roll_with_rng<R: Rng + ?Sized>(&self, rng: &mut R) -> RollResult {
        let mut terms = Vec::with_capacity(self.terms.len());
        let mut total = 0i64;
        for signed in &self.terms {
            let (rolls, kept_sum) = match &signed.term {
                Term::Dice {
                    count,
                    sides,
                    selectors,
                } => {
                    let values: Vec<u32> =
                        (0..*count).map(|_| rng.random_range(1..=*sides)).collect();
                    let flags = kept_flags(&values, selectors);
                    let rolls: Vec<DieRoll> = values
                        .into_iter()
                        .zip(flags)
                        .map(|(value, kept)| DieRoll { value, kept })
                        .collect();
                    let kept_sum: i64 = rolls
                        .iter()
                        .filter(|r| r.kept)
                        .map(|r| i64::from(r.value))
                        .sum();
                    (rolls, kept_sum)
                }
                Term::Constant(value) => (Vec::new(), *value),
            };
            let value = i64::from(signed.sign) * kept_sum;
            total += value;
            terms.push(TermRoll {
                term: signed.term.clone(),
                sign: signed.sign,
                rolls,
                value,
            });
        }
        RollResult { terms, total }
    }

    #[must_use]
    pub fn roll(&self) -> RollResult {
        self.roll_with_rng(&mut rand::rng())
    }
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
}

fn parse_term(bytes: &[u8], pos: &mut usize) -> Result<Term, DiceParseError> {
    let count = if *pos < bytes.len() && bytes[*pos] == b'd' {
        *pos += 1;
        1
    } else {
        let n = parse_digits(bytes, pos)?;
        if *pos < bytes.len() && bytes[*pos] == b'd' {
            *pos += 1;
            n
        } else {
            return Ok(Term::Constant(i64::from(n)));
        }
    };
    if count == 0 || count > MAX_DICE {
        return Err(DiceParseError::DiceCountOutOfRange {
            count,
            limit: MAX_DICE,
        });
    }
    let sides = parse_digits(bytes, pos)?;
    if sides == 0 || sides > MAX_SIDES {
        return Err(DiceParseError::SidesOutOfRange {
            sides,
            limit: MAX_SIDES,
        });
    }
    let selectors = parse_selectors(bytes, pos)?;
    validate_selectors(count, &selectors)?;
    Ok(Term::Dice {
        count,
        sides,
        selectors,
    })
}

fn parse_digits(bytes: &[u8], pos: &mut usize) -> Result<u32, DiceParseError> {
    let start = *pos;
    let mut value: u32 = 0;
    let mut digits = 0;
    while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
        let d = u32::from(bytes[*pos] - b'0');
        value = value.saturating_mul(10).saturating_add(d);
        digits += 1;
        *pos += 1;
    }
    if digits == 0 {
        return Err(DiceParseError::ExpectedDigit { at: start });
    }
    if digits > MAX_NUMBER_DIGITS {
        return Err(DiceParseError::DigitsTooLong {
            limit: MAX_NUMBER_DIGITS,
            at: start,
        });
    }
    Ok(value)
}

fn parse_selectors(bytes: &[u8], pos: &mut usize) -> Result<Vec<Selector>, DiceParseError> {
    let mut selectors = Vec::new();
    loop {
        let at = *pos;
        let kind = match (bytes.get(at), bytes.get(at + 1)) {
            (Some(b'k'), Some(b'h')) => SelectorKind::KeepHighest,
            (Some(b'k'), Some(b'l')) => SelectorKind::KeepLowest,
            (Some(b'd'), Some(b'h')) => SelectorKind::DropHighest,
            (Some(b'd'), Some(b'l')) => SelectorKind::DropLowest,
            _ => break,
        };
        if selectors.len() >= MAX_SELECTORS {
            return Err(DiceParseError::TooManySelectors {
                limit: MAX_SELECTORS,
                at,
            });
        }
        *pos = at + 2;
        let count = parse_digits(bytes, pos)?;
        if count == 0 {
            return Err(DiceParseError::SelectorCountZero { at });
        }
        selectors.push(Selector { kind, count });
    }
    Ok(selectors)
}

fn validate_selectors(dice: u32, selectors: &[Selector]) -> Result<(), DiceParseError> {
    let mut remaining = dice;
    for (i, sel) in selectors.iter().enumerate() {
        if sel.count > remaining {
            return Err(DiceParseError::SelectorsExceedDice {
                needed: sel.count,
                dice,
                selector: i,
            });
        }
        remaining = match sel.kind {
            SelectorKind::KeepHighest | SelectorKind::KeepLowest => sel.count,
            SelectorKind::DropHighest | SelectorKind::DropLowest => remaining - sel.count,
        };
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DieRoll {
    pub value: u32,
    pub kept: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermRoll {
    pub term: Term,
    pub sign: i32,
    pub rolls: Vec<DieRoll>,
    pub value: i64,
}

impl TermRoll {
    #[must_use]
    pub fn kept_total(&self) -> i64 {
        self.rolls
            .iter()
            .filter(|r| r.kept)
            .map(|r| i64::from(r.value))
            .sum()
    }

    #[must_use]
    pub fn dropped_total(&self) -> i64 {
        self.rolls
            .iter()
            .filter(|r| !r.kept)
            .map(|r| i64::from(r.value))
            .sum()
    }
}

impl fmt::Display for TermRoll {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.rolls.is_empty() {
            write!(f, "{}", self.term)
        } else {
            write!(f, "{} [", self.term)?;
            for (i, roll) in self.rolls.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{}", roll.value)?;
                if !roll.kept {
                    f.write_str("\u{2717}")?;
                }
            }
            f.write_str("]")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollResult {
    pub terms: Vec<TermRoll>,
    pub total: i64,
}

impl RollResult {
    /// Returns the kept natural d20 value if this roll has exactly one positive
    /// d20 term keeping a single die (including `2d20kh1` advantage and
    /// `2d20kl1` disadvantage). Negative d20 terms or multi-d20 rolls return `None`.
    #[must_use]
    pub fn natural_d20(&self) -> Option<u32> {
        let mut found: Option<u32> = None;
        for term in &self.terms {
            if matches!(term.term, Term::Dice { sides: 20, .. }) {
                if term.sign <= 0 || found.is_some() {
                    return None;
                }
                let mut kept = term.rolls.iter().filter(|r| r.kept).map(|r| r.value);
                let first = kept.next()?;
                if kept.next().is_some() {
                    return None;
                }
                found = Some(first);
            }
        }
        found
    }
}

impl fmt::Display for RollResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, term) in self.terms.iter().enumerate() {
            match (i, term.sign < 0) {
                (0, false) => write!(f, "{term}")?,
                (0, true) => write!(f, "-{term}")?,
                (_, false) => write!(f, " + {term}")?,
                (_, true) => write!(f, " - {term}")?,
            }
        }
        write!(f, " = {}", self.total)
    }
}

fn kept_flags(rolls: &[u32], selectors: &[Selector]) -> Vec<bool> {
    let mut kept = vec![true; rolls.len()];
    let mut pool: Vec<usize> = (0..rolls.len()).collect();
    for sel in selectors {
        let n = usize::try_from(sel.count).expect("selector count validated at parse time");
        let mut order = pool.clone();
        order.sort_by(|&a, &b| {
            let high_first = matches!(
                sel.kind,
                SelectorKind::KeepHighest | SelectorKind::DropHighest
            );
            let cmp = if high_first {
                rolls[b].cmp(&rolls[a])
            } else {
                rolls[a].cmp(&rolls[b])
            };
            cmp.then(a.cmp(&b))
        });
        match sel.kind {
            SelectorKind::KeepHighest | SelectorKind::KeepLowest => {
                let chosen = &order[..n];
                for &die in &pool {
                    kept[die] = chosen.contains(&die);
                }
                pool = chosen.to_vec();
            }
            SelectorKind::DropHighest | SelectorKind::DropLowest => {
                let dropped = &order[..n];
                for &die in dropped {
                    kept[die] = false;
                }
                pool.retain(|die| !dropped.contains(die));
            }
        }
    }
    kept
}

impl fmt::Display for DiceExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, signed) in self.terms.iter().enumerate() {
            match (i, signed.sign) {
                (0, 1) => write!(f, "{}", signed.term)?,
                (_, -1) => write!(f, "-{}", signed.term)?,
                (_, _) => write!(f, "+{}", signed.term)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    fn rng() -> StdRng {
        StdRng::seed_from_u64(0xDEAD_BEEF)
    }

    fn parse_ok(input: &str) -> DiceExpression {
        DiceExpression::parse(input).unwrap_or_else(|e| panic!("{input:?}: {e}"))
    }

    #[test]
    fn parses_simple_terms() {
        let expr = parse_ok("2d6+1d4+3");
        assert_eq!(expr.terms.len(), 3);
        assert_eq!(expr.to_string(), "2d6+1d4+3");
    }

    #[test]
    fn parses_advantage_with_modifier() {
        let expr = parse_ok("2d20kh1-1");
        assert_eq!(expr.terms.len(), 2);
        assert_eq!(expr.to_string(), "2d20kh1-1");
    }

    #[test]
    fn rejects_dos_limits() {
        assert!(matches!(
            DiceExpression::parse("101d6"),
            Err(DiceParseError::DiceCountOutOfRange { .. })
        ));
        assert!(matches!(
            DiceExpression::parse("2d1001"),
            Err(DiceParseError::SidesOutOfRange { .. })
        ));
        let seventeen = vec!["1d4"; 17].join("+");
        assert!(matches!(
            DiceExpression::parse(&seventeen),
            Err(DiceParseError::TooManyTerms { .. })
        ));
        assert!(matches!(
            DiceExpression::parse("2d6kh1kh2"),
            Err(DiceParseError::SelectorsExceedDice { .. })
        ));
    }

    #[test]
    fn advantage_keeps_higher_die() {
        let expr = parse_ok("2d20kh1-1");
        let mut rng = rng();
        for _ in 0..200 {
            let res = expr.roll_with_rng(&mut rng);
            let adv = &res.terms[0];
            let kept: Vec<&DieRoll> = adv.rolls.iter().filter(|r| r.kept).collect();
            assert_eq!(kept.len(), 1);
            let max = adv.rolls.iter().map(|r| r.value).max().unwrap();
            assert_eq!(kept[0].value, max);
            assert_eq!(res.total, i64::from(max) - 1);
        }
    }

    #[test]
    fn rejects_missing_operator_and_split_numbers() {
        for bad in ["4d6d1", "2d6 2d6", "1d20 + 1 0", "3d6 5"] {
            assert!(
                DiceExpression::parse(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        assert!(DiceExpression::parse(" 2d20kh1 + 3 ").is_ok());
    }

    #[test]
    fn deterministic_with_seeded_rng() {
        let expr = parse_ok("2d20kh1-1+4d6kh2");
        assert_eq!(
            expr.roll_with_rng(&mut rng()),
            expr.roll_with_rng(&mut rng())
        );
    }
}
