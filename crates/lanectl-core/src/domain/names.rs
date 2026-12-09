//! Closed sets of values that have names, declared once.
//!
//! ```text
//!   named! { pub enum CleanMode { Off => "off", DryRun => "dry_run", On => "on" } }
//!        ├─> the enum, and ALL: [Self; 3]           in declaration order
//!        ├─> NAMES: [&'static str; 3]               in declaration order
//!        ├─> name(self) -> &'static str             an exhaustive match
//!        ├─> from_name(&str) -> Option<Self>        from ALL and name
//!        └─> a const check: no name is empty, no two names are the same
//!
//!   listed(&names) ──> "a", "a" and "b", "a", "b" and "c"
//! ```
//!
//! # Invariants
//!
//! - The values of a set are the variants it declares, and `ALL` has each of
//!   them once, in the order of the declaration. A variant added without a name
//!   does not compile.
//! - Every value has a name, no name is empty, and no two names of one set are
//!   the same. A declaration that breaks this does not compile.
//! - A name read back (`from_name`) is found from `ALL` and `name`, so
//!   there is no second table to keep in step.
//! - A name is a promise to the user (it shows in the output, in the settings
//!   and in what is stored), so it is written as a literal in the declaration:
//!   renaming a variant does not change it.

/// Whether `a` and `b` are the same text. A `const fn` for [`distinct`].
const fn same(a: &str, b: &str) -> bool {
    let mut a = a.as_bytes();
    let mut b = b.as_bytes();
    while let (Some((x, rest_a)), Some((y, rest_b))) = (a.split_first(), b.split_first()) {
        if *x != *y {
            return false;
        }
        a = rest_a;
        b = rest_b;
    }
    a.is_empty() && b.is_empty()
}

/// Whether no name is empty and no two names are the same.
pub(crate) const fn distinct(names: &[&str]) -> bool {
    let mut rest = names;
    while let Some((first, tail)) = rest.split_first() {
        if first.is_empty() {
            return false;
        }
        let mut others = tail;
        while let Some((other, after)) = others.split_first() {
            if same(first, other) {
                return false;
            }
            others = after;
        }
        rest = tail;
    }
    true
}

/// Whether no name of `a` is a name of `b`.
pub(crate) const fn disjoint(a: &[&str], b: &[&str]) -> bool {
    let mut rest = a;
    while let Some((first, tail)) = rest.split_first() {
        let mut others = b;
        while let Some((other, after)) = others.split_first() {
            if same(first, other) {
                return false;
            }
            others = after;
        }
        rest = tail;
    }
    true
}

/// The names as one phrase for a message: `"a"`, `"a" and "b"`, or
/// `"a", "b" and "c"`.
pub(crate) fn listed(names: &[&'static str]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
    match quoted.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, head)) => format!("{} and {last}", head.join(", ")),
    }
}

/// Declares an enum of values that have names.
///
/// The default form generates the enum, `ALL`, `NAMES`, `name` and `from_name`,
/// each with the visibility of the enum. A declaration that starts with
/// `lists(vis)` generates `ALL` with that visibility and no `NAMES` (an empty
/// `lists()` makes `ALL` private), so an item nothing reads is not generated.
macro_rules! named {
    (
        lists($($lvis:tt)*)
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $text:literal ),+ $(,)?
        }
    ) => {
        $crate::domain::names::named!(@base
            $(#[$meta])* $vis enum $name { $( $(#[$vmeta])* $variant => $text ),+ }
        );

        impl $name {
            /// Every value, in the order of the declaration.
            $($lvis)* const ALL: [Self; <[&str]>::len(&[$($text),+])] = [$(Self::$variant),+];
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $text:literal ),+ $(,)?
        }
    ) => {
        $crate::domain::names::named!(@base
            $(#[$meta])* $vis enum $name { $( $(#[$vmeta])* $variant => $text ),+ }
        );

        impl $name {
            /// Every value, in the order of the declaration.
            $vis const ALL: [Self; <[&str]>::len(&[$($text),+])] = [$(Self::$variant),+];

            /// The name of each value, in the order of [`ALL`](Self::ALL).
            $vis const NAMES: [&'static str; <[&str]>::len(&[$($text),+])] = [$($text),+];
        }
    };
    (@base
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $text:literal ),+
        }
    ) => {
        $(#[$meta])*
        $vis enum $name {
            $( $(#[$vmeta])* $variant ),+
        }

        const _: () = assert!($crate::domain::names::distinct(&[$($text),+]));

        impl $name {
            /// The name of this value.
            $vis const fn name(self) -> &'static str {
                match self {
                    $( Self::$variant => $text ),+
                }
            }

            /// The value that has this name, if any.
            $vis fn from_name(name: &str) -> Option<Self> {
                Self::ALL.into_iter().find(|value| value.name() == name)
            }
        }

        /// The store writes a value as its name.
        #[cfg(feature = "infra")]
        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(match self {
                    $( Self::$variant => $text ),+
                })
            }
        }

        #[cfg(feature = "infra")]
        $crate::domain::names::deserialize_through!($name, String, |text: String| {
            Self::from_name(&text).ok_or_else(|| format!("{text:?} is not a name of the set"))
        });
    };
}

pub(crate) use named;

/// Implements `serde::Deserialize` for a value the store keeps, through the
/// constructor that checks it: the stored form `$from` is read, and `$make`
/// turns it into the value or refuses it with an error that says why. The
/// type derives `Serialize`, so it is written as that stored form.
#[cfg(feature = "infra")]
macro_rules! deserialize_through {
    ($ty:ty, $from:ty, $make:expr) => {
        impl<'de> ::serde::Deserialize<'de> for $ty {
            fn deserialize<D: ::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                let stored = <$from as ::serde::Deserialize>::deserialize(deserializer)?;
                ($make)(stored).map_err(::serde::de::Error::custom)
            }
        }
    };
}

#[cfg(feature = "infra")]
pub(crate) use deserialize_through;

#[cfg(test)]
mod tests {
    use super::*;

    named! {
        /// A set for the tests.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Shade {
            /// The first.
            Light => "light",
            /// The second.
            Mid => "mid_tone",
            /// The third.
            Dark => "dark",
        }
    }

    named! {
        lists()
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Tint {
            Warm => "warm",
            Cool => "cool",
        }
    }

    #[test]
    fn all_and_names_follow_the_declaration() {
        assert_eq!(Shade::ALL, [Shade::Light, Shade::Mid, Shade::Dark]);
        assert_eq!(Shade::NAMES, ["light", "mid_tone", "dark"]);
        assert_eq!(Tint::ALL, [Tint::Warm, Tint::Cool]);
    }

    #[test]
    fn a_name_reads_back_to_its_value() {
        for shade in Shade::ALL {
            assert_eq!(Shade::from_name(shade.name()), Some(shade));
        }
        assert_eq!(Tint::from_name("cool"), Some(Tint::Cool));
    }

    #[test]
    fn an_unknown_name_is_none() {
        assert_eq!(Shade::from_name("Light"), None);
        assert_eq!(Shade::from_name(""), None);
        assert_eq!(Tint::from_name("light"), None);
    }

    #[test]
    fn listed_joins_one_two_and_three_names() {
        assert_eq!(listed(&["a"]), "\"a\"");
        assert_eq!(listed(&["a", "b"]), "\"a\" and \"b\"");
        assert_eq!(listed(&["a", "b", "c"]), "\"a\", \"b\" and \"c\"");
    }

    #[test]
    fn distinct_refuses_an_empty_name_and_a_repeat() {
        assert!(distinct(&["a", "b", "ab"]));
        assert!(distinct(&[]));
        assert!(!distinct(&["a", ""]));
        assert!(!distinct(&["a", "b", "a"]));
    }

    #[test]
    fn disjoint_refuses_a_shared_name() {
        assert!(disjoint(&["a", "b"], &["c"]));
        assert!(disjoint(&[], &["c"]));
        assert!(!disjoint(&["a", "b"], &["c", "b"]));
    }
}
