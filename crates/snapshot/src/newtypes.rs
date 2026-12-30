//! Semantic wrappers for snapshot values that share a primitive type.
//!
//! A token total and a budget ceiling are both `u64`, so passing one
//! where the other belongs used to compile. Each wrapper serializes as
//! its bare inner value (`#[serde(transparent)]`), so the wire format is
//! the one consumers already read.
//!
//! ```
//! use skrills_snapshot::{BudgetCeiling, TokenTotal};
//!
//! let ceiling = BudgetCeiling::new(100_000);
//! assert!(ceiling.is_reached_by(TokenTotal::new(100_000)));
//! ```
//!
//! Swapping the two no longer compiles:
//!
//! ```compile_fail,E0308
//! use skrills_snapshot::{BudgetCeiling, TokenTotal};
//!
//! let total = TokenTotal::new(100_000);
//! total.is_reached_by(BudgetCeiling::new(100_000));
//! BudgetCeiling::new(100_000).is_reached_by(BudgetCeiling::new(1));
//! ```

use std::borrow::Borrow;
use std::fmt;

use serde::{Deserialize, Serialize};

/// Stable identifier used to group and dedup alerts and research topics.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl Fingerprint {
    /// Wrap an identifier.
    #[must_use]
    pub fn new(fingerprint: impl Into<String>) -> Self {
        Self(fingerprint.into())
    }

    /// The identifier as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<&str> for Fingerprint {
    fn from(fingerprint: &str) -> Self {
        Self::new(fingerprint)
    }
}

impl From<String> for Fingerprint {
    fn from(fingerprint: String) -> Self {
        Self(fingerprint)
    }
}

/// Lets a map keyed by `Fingerprint` be searched with a `&str`. Sound
/// because the derived `Hash` and `Eq` are those of the inner string.
impl Borrow<str> for Fingerprint {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for Fingerprint {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Fingerprint {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// Defines a numeric wrapper: `new`, `get`, `From` and a `Display` that
/// honors width and precision.
macro_rules! numeric_newtype {
    ($(#[$meta:meta])* $name:ident($inner:ty)) => {
        $(#[$meta])*
        #[derive(Serialize, Deserialize)]
        #[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
        #[serde(transparent)]
        pub struct $name($inner);

        impl $name {
            /// Wrap a raw value.
            #[must_use]
            pub const fn new(value: $inner) -> Self {
                Self(value)
            }

            /// The raw value.
            #[must_use]
            pub const fn get(self) -> $inner {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl From<$inner> for $name {
            fn from(value: $inner) -> Self {
                Self(value)
            }
        }
    };
}

numeric_newtype! {
    /// Rank of a hint; higher surfaces first. Not bounded: the default
    /// scorer grows with how often a hint is seen.
    Score(f64)
}

impl Score {
    /// Total order over scores, NaN included; see [`f64::total_cmp`].
    #[must_use]
    pub fn total_cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

numeric_newtype! {
    /// Load average divided by the CPU count; 1.0 is fully loaded.
    LoadRatio(f64)
}

numeric_newtype! {
    /// Tokens attributed across every source at one tick.
    #[derive(Eq, Ord, Hash)]
    TokenTotal(u64)
}

numeric_newtype! {
    /// Token total at which the kill switch engages.
    #[derive(Eq, Ord, Hash)]
    BudgetCeiling(u64)
}

impl BudgetCeiling {
    /// Whether `total` has used the whole budget.
    #[must_use]
    pub const fn is_reached_by(self, total: TokenTotal) -> bool {
        total.0 >= self.0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn newtypes_serialize_as_their_bare_value() {
        let json = |v: serde_json::Result<String>| v.expect("serializes");
        assert_eq!(json(serde_json::to_string(&Fingerprint::new("a"))), "\"a\"");
        assert_eq!(json(serde_json::to_string(&Score::new(7.5))), "7.5");
        assert_eq!(json(serde_json::to_string(&LoadRatio::new(0.9))), "0.9");
        assert_eq!(json(serde_json::to_string(&TokenTotal::new(42))), "42");
        assert_eq!(json(serde_json::to_string(&BudgetCeiling::new(9))), "9");
    }

    #[test]
    fn newtypes_deserialize_from_their_bare_value() {
        let total: TokenTotal = serde_json::from_str("42").expect("bare number");
        assert_eq!(total, TokenTotal::new(42));
        let fingerprint: Fingerprint = serde_json::from_str("\"a\"").expect("bare string");
        assert_eq!(fingerprint, "a");
    }

    #[test]
    fn display_honors_width_and_precision() {
        assert_eq!(format!("{:>5.1}", Score::new(7.46)), "  7.5");
        assert_eq!(format!("{:>4}", TokenTotal::new(42)), "  42");
        assert_eq!(format!("{:<3}|", Fingerprint::new("a")), "a  |");
    }

    #[test]
    fn budget_is_reached_at_the_ceiling_not_below_it() {
        let ceiling = BudgetCeiling::new(100);
        assert!(!ceiling.is_reached_by(TokenTotal::new(99)));
        assert!(ceiling.is_reached_by(TokenTotal::new(100)));
        assert!(ceiling.is_reached_by(TokenTotal::new(101)));
    }

    #[test]
    fn fingerprint_keys_are_found_by_str() {
        let map = HashMap::from([(Fingerprint::new("a"), 1)]);
        assert_eq!(map.get("a"), Some(&1));
    }
}
