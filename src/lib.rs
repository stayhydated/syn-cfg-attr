//! Expand `cfg_attr` entries in `syn` attribute lists.
//!
//! `syn-cfg-attr` is for procedural macros and code-generation tools that need
//! to parse attributes the same way whether they were written directly or inside
//! `cfg_attr`. It flattens attribute vectors or slices into [`ExpandedAttr`] values
//! while preserving the `cfg` predicate that guarded each nested attribute.
//!
//! # Example
//!
//! ```
//! use syn::{Attribute, parse_quote};
//! use syn_cfg_attr::{AttributeHelpers, CfgOption, ExpandedAttr};
//!
//! # fn main() -> syn::Result<()> {
//! let attrs: Vec<Attribute> = vec![
//!     parse_quote!(#[serde(default)]),
//!     parse_quote!(#[cfg_attr(feature = "json", serde(rename = "id"))]),
//! ];
//!
//! let serde_attrs = attrs.try_find_attribute("serde")?;
//! assert_eq!(serde_attrs.len(), 2);
//!
//! for attr in serde_attrs {
//!     if let ExpandedAttr::Nested { condition, .. } = &attr {
//!         assert_eq!(condition.to_string(), "feature = \"json\"");
//!     }
//!
//!     if let Some(condition) = attr.parse_condition()? {
//!         let enabled = condition.evaluate(|option| match option {
//!             CfgOption::NameValue { name, value } => {
//!                 name == "feature" && value.value() == "json"
//!             },
//!             CfgOption::Flag(_) => false,
//!         });
//!         assert!(enabled);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Behavior
//!
//! - Direct attributes are returned as [`ExpandedAttr::Direct`].
//! - Attributes inside `cfg_attr(condition, ...)` are returned as
//!   [`ExpandedAttr::Nested`] with their combined `condition`.
//! - Nested `cfg_attr` entries are expanded recursively, and nested conditions
//!   are combined with `all(...)`. Raw `r#cfg_attr` wrappers expand the same way.
//! - [`CfgPredicate`] parses and evaluates preserved conditions with
//!   caller-provided `cfg` option state.
//! - Fallible helpers report nested entries that cannot be parsed as
//!   [`syn::Meta`]. Name-value entries use the same expression grammar as
//!   direct attributes, including comparisons and closures. A following comma
//!   preserves the direct [`syn::Meta`] representation of signed literals and
//!   macro fragments, including invisible [`syn::Expr::Group`] delimiters.
//! - [`ExpandedAttr::parse_args`] mirrors `syn` list-style attribute parsing for
//!   both direct and nested attributes.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Attribute, Ident, LitBool, LitStr, Meta, Path, Result, Token,
    ext::IdentExt as _,
    parenthesized,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

#[cfg(doctest)]
mod guide_examples;
#[cfg(test)]
mod property_tests;
mod splitter;

/// A parsed `cfg` predicate.
///
/// Use [`ExpandedAttr::parse_condition`] to parse the condition stored on a
/// nested attribute, then [`CfgPredicate::evaluate`] to evaluate it with the
/// caller's target, feature, or custom `cfg` state.
/// Operators accept raw identifiers such as `r#all`. Flags and name-value
/// options retain their original identifiers, and string values must be
/// unsuffixed. Boolean literals normalize to empty predicate lists: `true` becomes
/// [`Self::All`] and `false` becomes [`Self::Any`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CfgPredicate {
    /// A bare `cfg` option such as `unix` or `target_thread_local`.
    Flag(Ident),
    /// A key-value `cfg` option such as `feature = "json"` or `target_os = "linux"`.
    NameValue {
        /// The option name.
        name: Ident,
        /// The string literal value.
        value: LitStr,
    },
    /// An `all(...)` predicate.
    All(Vec<CfgPredicate>),
    /// An `any(...)` predicate.
    Any(Vec<CfgPredicate>),
    /// A `not(...)` predicate.
    Not(Box<CfgPredicate>),
}

/// A single `cfg` option passed to [`CfgPredicate::evaluate`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CfgOption<'a> {
    /// A bare `cfg` option such as `unix`.
    Flag(&'a Ident),
    /// A key-value `cfg` option such as `feature = "json"`.
    NameValue {
        /// The option name.
        name: &'a Ident,
        /// The string literal value.
        value: &'a LitStr,
    },
}

impl CfgPredicate {
    /// Evaluates this predicate using `is_enabled` for bare and key-value options.
    ///
    /// The callback is the source of truth for target, feature, and custom
    /// `cfg` state.
    pub fn evaluate(&self, mut is_enabled: impl FnMut(CfgOption<'_>) -> bool) -> bool {
        self.evaluate_with(&mut is_enabled)
    }

    fn evaluate_with(&self, is_enabled: &mut impl FnMut(CfgOption<'_>) -> bool) -> bool {
        match self {
            CfgPredicate::Flag(path) => is_enabled(CfgOption::Flag(path)),
            CfgPredicate::NameValue { name, value } => {
                is_enabled(CfgOption::NameValue { name, value })
            },
            CfgPredicate::All(predicates) => predicates
                .iter()
                .all(|predicate| predicate.evaluate_with(is_enabled)),
            CfgPredicate::Any(predicates) => predicates
                .iter()
                .any(|predicate| predicate.evaluate_with(is_enabled)),
            CfgPredicate::Not(predicate) => !predicate.evaluate_with(is_enabled),
        }
    }
}

impl Parse for CfgPredicate {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        if input.peek(LitBool) {
            let literal = input.parse::<LitBool>()?;
            return Ok(if literal.value {
                Self::All(Vec::new())
            } else {
                Self::Any(Vec::new())
            });
        }

        let ident = input.parse::<Ident>()?;

        if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            let value = input.parse::<LitStr>()?;
            if !value.suffix().is_empty() {
                return Err(syn::Error::new(
                    value.span(),
                    "cfg string literals cannot have suffixes",
                ));
            }
            return Ok(CfgPredicate::NameValue { name: ident, value });
        }

        if !input.peek(syn::token::Paren) {
            return Ok(CfgPredicate::Flag(ident));
        }

        // Only built-in operators ignore raw spelling. Callers receive the
        // original identifier for flags and name-value options.
        let operator = ident.unraw();
        if operator == "all" {
            return parse_cfg_predicate_list(input).map(Self::All);
        }

        if operator == "any" {
            return parse_cfg_predicate_list(input).map(Self::Any);
        }

        if operator == "not" {
            let content;
            parenthesized!(content in input);
            let mut predicates =
                Punctuated::<Self, Token![,]>::parse_terminated(&content)?.into_iter();
            let Some(predicate) = predicates.next() else {
                return Err(content.error("not(...) expects exactly one cfg predicate"));
            };
            if predicates.next().is_some() {
                return Err(content.error("not(...) expects exactly one cfg predicate"));
            }
            return Ok(CfgPredicate::Not(Box::new(predicate)));
        }

        Ok(CfgPredicate::Flag(ident))
    }
}

fn parse_cfg_predicate_list(input: ParseStream<'_>) -> Result<Vec<CfgPredicate>> {
    let content;
    parenthesized!(content in input);
    Ok(
        Punctuated::<CfgPredicate, Token![,]>::parse_terminated(&content)?
            .into_iter()
            .collect(),
    )
}

/// Represents an attribute that might have been extracted from a `#[cfg_attr(...)]`.
#[derive(Clone, Debug)]
pub enum ExpandedAttr {
    /// A standard attribute written directly on the item, such as `#[foo(...)]`.
    Direct(Attribute),
    /// An attribute found inside `cfg_attr(condition, ...)`.
    Nested {
        /// The parsed meta of the inner attribute, which does not include `#[...]` tokens.
        attr: Meta,
        /// The combined `cfg_attr` condition guarding this attribute.
        condition: TokenStream,
        /// The `cfg_attr` being expanded, kept for span reporting or inspection.
        ///
        /// During recursive expansion this can be a synthetic attribute built from a
        /// nested `cfg_attr` meta item rather than the original outer source attribute.
        original: Box<Attribute>,
    },
}

impl ExpandedAttr {
    /// Parses the arguments of a list-style attribute.
    ///
    /// Direct attributes use [`Attribute::parse_args`]. Nested `cfg_attr`
    /// entries parse the tokens inside their `Meta::List`. Path-only and
    /// name-value attributes return an error.
    ///
    /// # Errors
    ///
    /// Returns an error when the attribute is not list-style or when `T` cannot
    /// be parsed from the list arguments.
    pub fn parse_args<T: Parse>(&self) -> Result<T> {
        match self {
            ExpandedAttr::Direct(attr) => attr.parse_args(),
            ExpandedAttr::Nested { attr, .. } => parse_meta_args(attr),
        }
    }

    /// Returns the raw combined `cfg_attr` condition for nested attributes.
    pub fn condition(&self) -> Option<&TokenStream> {
        match self {
            ExpandedAttr::Direct(_) => None,
            ExpandedAttr::Nested { condition, .. } => Some(condition),
        }
    }

    /// Parses the raw combined `cfg_attr` condition for nested attributes.
    ///
    /// Direct attributes return `Ok(None)`.
    ///
    /// # Errors
    ///
    /// Returns an error when a nested attribute's preserved condition is not a
    /// valid `cfg` predicate. An empty inner guard remains invalid even when
    /// combined with a valid parent.
    pub fn parse_condition(&self) -> Result<Option<CfgPredicate>> {
        self.condition()
            .map(|condition| syn::parse2(condition.clone()))
            .transpose()
    }

    /// Returns the path that identifies the attribute.
    pub fn path(&self) -> &Path {
        match self {
            ExpandedAttr::Direct(attr) => attr.path(),
            ExpandedAttr::Nested { attr, .. } => attr.path(),
        }
    }

    /// Returns whether the attribute path is a single identifier matching `ident`.
    pub fn is_ident(&self, ident: &str) -> bool {
        self.path().is_ident(ident)
    }
}

fn parse_meta_args<T: Parse>(meta: &Meta) -> Result<T> {
    meta.require_list()?.parse_args()
}

/// Expands `cfg_attr` on `[Attribute]` and `Vec<Attribute>`.
///
/// Accept `&[Attribute]` to process a borrowed list or a subslice without
/// copying it into a vector first.
pub trait AttributeHelpers {
    /// Flattens all attributes, expanding any `cfg_attr(...)` into their inner attributes.
    ///
    /// This recursively processes nested `cfg_attr` and returns both direct attributes
    /// and attributes found inside `cfg_attr`, wrapped in [`ExpandedAttr`].
    /// Best-effort expansion skips nested entries that cannot be parsed as [`Meta`].
    /// In `cfg_attr(unix, bad = x <, good, test = |a, b| a > ::LOW)` it keeps both
    /// `good` and the complete `test` closure.
    /// A broken closure body in `cfg_attr(unix, bad = || |x, y, z| x +, good)`
    /// yields only `good`, even when a parameter looks like an attribute.
    /// Use [`try_flattened_attributes`](Self::try_flattened_attributes) to report malformed entries.
    fn flattened_attributes(&self) -> Vec<ExpandedAttr>;

    /// Flattens all attributes and reports nested entries that cannot be parsed.
    ///
    /// # Errors
    ///
    /// Returns an error when a `cfg_attr` nested entry cannot be parsed as [`Meta`].
    fn try_flattened_attributes(&self) -> Result<Vec<ExpandedAttr>>;

    /// Finds all attributes matching the given identifier, including those inside `cfg_attr`.
    ///
    /// Results are in source order, as if [`flattened_attributes`](Self::flattened_attributes)
    /// were filtered with [`ExpandedAttr::is_ident`].
    fn find_attribute(&self, ident: &str) -> Vec<ExpandedAttr> {
        self.flattened_attributes()
            .into_iter()
            .filter(|attr| attr.is_ident(ident))
            .collect()
    }

    /// Finds all matching attributes and reports nested entries that cannot be parsed.
    ///
    /// # Errors
    ///
    /// Returns an error when a `cfg_attr` nested entry cannot be parsed as [`Meta`],
    /// even if the entry has a different name.
    fn try_find_attribute(&self, ident: &str) -> Result<Vec<ExpandedAttr>> {
        Ok(self
            .try_flattened_attributes()?
            .into_iter()
            .filter(|attr| attr.is_ident(ident))
            .collect())
    }
}

impl AttributeHelpers for Vec<Attribute> {
    fn flattened_attributes(&self) -> Vec<ExpandedAttr> {
        self.as_slice().flattened_attributes()
    }

    fn try_flattened_attributes(&self) -> Result<Vec<ExpandedAttr>> {
        self.as_slice().try_flattened_attributes()
    }

    fn find_attribute(&self, ident: &str) -> Vec<ExpandedAttr> {
        self.as_slice().find_attribute(ident)
    }

    fn try_find_attribute(&self, ident: &str) -> Result<Vec<ExpandedAttr>> {
        self.as_slice().try_find_attribute(ident)
    }
}

impl AttributeHelpers for [Attribute] {
    fn flattened_attributes(&self) -> Vec<ExpandedAttr> {
        collect_attributes(self, None)
    }

    fn try_flattened_attributes(&self) -> Result<Vec<ExpandedAttr>> {
        try_collect_attributes(self, None)
    }

    fn find_attribute(&self, ident: &str) -> Vec<ExpandedAttr> {
        collect_attributes(self, Some(ident))
    }

    fn try_find_attribute(&self, ident: &str) -> Result<Vec<ExpandedAttr>> {
        try_collect_attributes(self, Some(ident))
    }
}

fn collect_attributes(attrs: &[Attribute], ident: Option<&str>) -> Vec<ExpandedAttr> {
    let mut results = Vec::new();
    for attr in attrs {
        let _ = flatten_attr_recursive(attr, &mut results, None, InvalidNestedEntry::Skip, ident);
    }
    results
}

fn try_collect_attributes(attrs: &[Attribute], ident: Option<&str>) -> Result<Vec<ExpandedAttr>> {
    let mut results = Vec::new();
    for attr in attrs {
        flatten_attr_recursive(attr, &mut results, None, InvalidNestedEntry::Report, ident)?;
    }
    Ok(results)
}

#[derive(Clone, Copy)]
enum InvalidNestedEntry {
    Skip,
    Report,
}

fn is_cfg_attr(path: &Path) -> bool {
    path.is_ident("cfg_attr") || path.is_ident("r#cfg_attr")
}

fn flatten_attr_recursive(
    attr: &Attribute,
    results: &mut Vec<ExpandedAttr>,
    parent_condition: Option<&TokenStream>,
    invalid_nested_entry: InvalidNestedEntry,
    ident: Option<&str>,
) -> Result<()> {
    use syn::parse::Parser as _;

    // Filter only leaves. Every wrapper still needs parsing for diagnostics and recovery.
    let matches = |path: &Path| ident.is_none_or(|name| path.is_ident(name));
    if is_cfg_attr(attr.path()) {
        let tokens = match &attr.meta {
            Meta::List(list) => &list.tokens,
            _ => {
                return match invalid_nested_entry {
                    InvalidNestedEntry::Skip => Ok(()),
                    InvalidNestedEntry::Report => Err(syn::Error::new_spanned(
                        &attr.meta,
                        "cfg_attr must be a list attribute",
                    )),
                };
            },
        };

        let expand = |input: ParseStream<'_>| {
            let condition_stream = splitter::take_chunk(input, splitter::Chunk::Guard)?;
            let combined_condition = combine_conditions(parent_condition, condition_stream);
            while !input.is_empty() {
                match splitter::parse_entry(input) {
                    Ok(nested_meta) if is_cfg_attr(nested_meta.path()) => {
                        let synthetic_attr = Attribute {
                            pound_token: Default::default(),
                            style: syn::AttrStyle::Outer,
                            bracket_token: Default::default(),
                            meta: nested_meta,
                        };
                        flatten_attr_recursive(
                            &synthetic_attr,
                            results,
                            Some(&combined_condition),
                            invalid_nested_entry,
                            ident,
                        )?;
                    },
                    Ok(nested_meta) if matches(nested_meta.path()) => {
                        results.push(ExpandedAttr::Nested {
                            attr: nested_meta,
                            condition: combined_condition.clone(),
                            original: Box::new(attr.clone()),
                        });
                    },
                    Ok(_) => {},
                    Err(error) => match invalid_nested_entry {
                        InvalidNestedEntry::Report => return Err(error),
                        InvalidNestedEntry::Skip => {
                            splitter::take_chunk(input, splitter::Chunk::InvalidEntry)?;
                        },
                    },
                }
            }
            Ok(())
        };
        expand.parse2(tokens.clone())?;
    } else if matches(attr.path()) {
        results.push(ExpandedAttr::Direct(attr.clone()));
    }

    Ok(())
}

fn combine_conditions(parent: Option<&TokenStream>, current: TokenStream) -> TokenStream {
    match parent {
        // A single trailing comma would silently turn a missing guard into all(parent).
        Some(parent) if current.is_empty() => quote! { all(#parent, ,) },
        Some(parent) => quote! { all(#parent, #current) },
        None => current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::assert_matches;
    use syn::parse_quote;

    fn compact_tokens(tokens: &TokenStream) -> String {
        tokens.to_string().replace(' ', "")
    }

    fn nested_condition(attr: &ExpandedAttr) -> &TokenStream {
        attr.condition().expect("nested attribute has a condition")
    }

    #[test]
    fn helpers_accept_borrowed_slices_and_keep_vec_trait_bounds() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[cfg_attr(unix, invalid + tokens, foo)]),
            parse_quote!(#[foo]),
            parse_quote!(#[cfg_attr(debug, foo, bar)]),
        ];

        // Calling through the trait requires an implementation on Vec itself.
        assert!(AttributeHelpers::try_flattened_attributes(&attrs).is_err());
        let all = attrs.as_slice();
        assert!(all.try_find_attribute("bar").is_err());
        assert_eq!(all.flattened_attributes().len(), 4);
        assert_eq!(all.find_attribute("foo").len(), 3);

        let valid = &attrs[1..];
        assert_eq!(valid.try_flattened_attributes().unwrap().len(), 3);
        let found = valid.try_find_attribute("foo").unwrap();
        assert_eq!(found.len(), 2);
        assert!(found[0].condition().is_none());
        assert_eq!(compact_tokens(nested_condition(&found[1])), "debug");
    }

    #[test]
    fn test_flatten_basic() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[foo]), parse_quote!(#[bar(x)])];
        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 2);
        assert!(flattened[0].is_ident("foo"));
        assert!(flattened[1].is_ident("bar"));
    }

    #[test]
    fn test_flatten_cfg_attr() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(all(), foo, bar(y))])];
        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 2);
        assert!(flattened[0].is_ident("foo"));
        assert!(flattened[1].is_ident("bar"));
        assert_matches!(
            flattened[0].parse_condition(),
            Ok(Some(CfgPredicate::All(_)))
        );

        assert_eq!(nested_condition(&flattened[0]).to_string(), "all ()");
    }

    #[test]
    fn test_flatten_recursive_cfg_attr() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(a, cfg_attr(b, foo))])];
        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 1);
        assert!(flattened[0].is_ident("foo"));

        assert_eq!(compact_tokens(nested_condition(&flattened[0])), "all(a,b)");
    }

    #[test]
    fn malformed_comparison_guard_preserves_nested_entries() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(a < b, foo, bar)])];
        for expanded in [
            attrs.try_flattened_attributes().unwrap(),
            attrs.flattened_attributes(),
        ] {
            assert_eq!(expanded.len(), 2);
            assert!(expanded[0].is_ident("foo"));
            assert!(expanded[1].is_ident("bar"));
            for attr in expanded {
                assert_eq!(compact_tokens(nested_condition(&attr)), "a<b");
                assert!(attr.parse_condition().is_err());
            }
        }
    }

    #[test]
    fn malformed_comparison_entry_recovers_at_comma() {
        let attrs: Vec<Attribute> =
            vec![parse_quote!(#[cfg_attr(unix, cfg_attr(debug, bad = 1 <, good(2)), last)])];
        assert!(attrs.try_find_attribute("good").is_err());
        let expanded = attrs.flattened_attributes();
        assert_eq!(expanded.len(), 2);
        assert!(expanded[0].is_ident("good"));
        assert_eq!(
            compact_tokens(nested_condition(&expanded[0])),
            "all(unix,debug)"
        );
        assert!(expanded[1].is_ident("last"));
    }

    #[test]
    fn comparison_recovery_preserves_complete_name_value_siblings() {
        for value in [
            quote!(3 > 1),
            quote!(3 >= 1),
            quote!(3 > -1),
            quote!(3 > (limit + 1)),
            quote!(3 >> 1),
            quote!(high > (low + 1)),
            quote!(bits >> 2),
            quote!(|left, right| left >= right),
            quote!(|left, right| left > (right + 1)),
            quote!(|left, right| left > ::LOW),
            quote!(|value, shift| value >> shift),
        ] {
            let direct: Attribute = parse_quote!(#[number = #value]);
            let invalid_guard: Vec<Attribute> = vec![parse_quote!(
                #[cfg_attr(x < y, good, number = #value, last)]
            )];
            let invalid_entry: Vec<Attribute> = vec![parse_quote!(
                #[cfg_attr(unix, bad = x <, good, number = #value, last)]
            )];

            assert!(invalid_entry.try_flattened_attributes().is_err());
            assert!(invalid_entry.try_find_attribute("good").is_err());
            assert_eq!(invalid_entry.find_attribute("good").len(), 1);
            for (expanded, guard) in [
                (invalid_guard.try_flattened_attributes().unwrap(), "x<y"),
                (invalid_guard.flattened_attributes(), "x<y"),
                (invalid_entry.flattened_attributes(), "unix"),
            ] {
                assert_eq!(expanded.len(), 3, "{value}");
                assert!(expanded[0].is_ident("good"));
                let ExpandedAttr::Nested { attr, .. } = &expanded[1] else {
                    panic!("expected a nested number");
                };
                assert_eq!(attr, &direct.meta);
                assert!(expanded[2].is_ident("last"));
                for entry in expanded {
                    assert_eq!(compact_tokens(nested_condition(&entry)), guard);
                    if guard == "x<y" {
                        assert!(entry.parse_condition().is_err());
                    }
                }
            }
        }
    }

    #[test]
    fn recovery_skips_closure_parameters_when_the_body_is_invalid() {
        let attrs: Vec<Attribute> = vec![parse_quote!(
            #[cfg_attr(unix, bad = |x, y, z| x +, good, last)]
        )];
        assert!(attrs.try_flattened_attributes().is_err());
        assert!(attrs.try_find_attribute("good").is_err());
        let expanded = attrs.flattened_attributes();
        assert_eq!(expanded.len(), 2);
        assert!(expanded[0].is_ident("good"));
        assert!(expanded[1].is_ident("last"));
        assert!(attrs.find_attribute("y").is_empty());
    }

    #[test]
    fn malformed_nested_closures_do_not_create_attributes_from_parameters() {
        for prefix in [
            quote!(||),
            quote!(|outer|),
            quote!(return),
            quote!(break 'label),
            quote!(yield),
            quote!(const),
            quote!(for<'a>),
            quote!(!),
        ] {
            let direct: Attribute = parse_quote!(#[good = #prefix |x, hidden, z| x]);
            let attrs: Vec<Attribute> = vec![parse_quote!(
                #[cfg_attr(unix, bad = #prefix |x, hidden, z| x +, good = #prefix |x, hidden, z| x)]
            )];
            assert!(attrs.try_find_attribute("good").is_err());
            assert!(attrs.find_attribute("hidden").is_empty(), "{prefix}");
            let kept = attrs.flattened_attributes();
            assert_eq!(kept.len(), 1, "{prefix}");
            let ExpandedAttr::Nested { attr, .. } = &kept[0] else {
                panic!("expected a nested closure");
            };
            assert_eq!(attr, &direct.meta);
            assert_eq!(compact_tokens(nested_condition(&kept[0])), "unix");
        }
    }

    #[test]
    fn malformed_prefixes_do_not_expose_parameters_or_generic_bindings() {
        for broken in [
            quote!(bad + tokens = |x, hidden, z| x +),
            quote!(bad + tokens = move |x, hidden, z| x +),
            quote!(bad < A, hidden, Item = T > (value)),
            quote!(bad<+, hidden, Item = T>(value)),
        ] {
            let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(unix, #broken, good)])];
            assert!(attrs.try_flattened_attributes().is_err());
            let kept = attrs.flattened_attributes();
            assert_eq!(kept.len(), 1, "{broken}");
            assert!(kept[0].is_ident("good"));
        }
    }

    #[test]
    fn empty_inner_guard_stays_invalid() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(true, cfg_attr(, foo), bar)])];
        for expanded in [
            attrs.try_flattened_attributes().unwrap(),
            attrs.flattened_attributes(),
        ] {
            assert_eq!(expanded.len(), 2);
            assert!(expanded[0].parse_condition().is_err());
            assert!(expanded[1].parse_condition().is_ok());
        }
    }

    #[test]
    fn literals_match_direct_metadata_at_every_boundary() {
        use proc_macro2::{Delimiter, Group};

        // Macro expansion can wrap a forwarded fragment in invisible delimiters.
        let number = Group::new(Delimiter::None, quote!(42));
        let string = Group::new(Delimiter::None, quote!("forwarded"));
        let negative = Group::new(Delimiter::None, quote!(-1));
        let expression = Group::new(Delimiter::None, quote!(1 + 2));
        let empty = Group::new(Delimiter::None, TokenStream::new());
        let forwarded = Group::new(Delimiter::None, quote!(#number #empty));
        for value in [
            quote!(-1),
            quote!(-1.25f64),
            quote!(-LIMIT),
            quote!(-1 + 2),
            quote!(#string),
            quote!(#number),
            quote!(-#number),
            quote!(#negative),
            quote!(#expression),
            quote!(#number + 1),
            quote!(#number #empty),
            quote!(-1 #empty),
            quote!(#forwarded),
        ] {
            let direct: Attribute = parse_quote!(#[n = #value]);
            let attrs: Vec<Attribute> = vec![
                parse_quote!(#[cfg_attr(a, n = #value)]),
                parse_quote!(#[cfg_attr(a, n = #value,)]),
                parse_quote!(#[cfg_attr(a, n = #value, sibling)]),
            ];
            for found in [
                attrs.try_find_attribute("n").unwrap(),
                attrs.find_attribute("n"),
            ] {
                assert_eq!(found.len(), 3);
                for entry in found {
                    let ExpandedAttr::Nested { attr, .. } = entry else {
                        panic!("expected nested metadata");
                    };
                    assert_eq!(attr, direct.meta, "{value:?}");
                }
            }
        }
    }

    #[test]
    fn name_value_expressions_preserve_siblings() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[answer = 1 < 2]),
            parse_quote!(#[combine = |a, b| a + b]),
            parse_quote!(#[make = build::<fn() -> A, B>()]),
            parse_quote!(
                #[cfg_attr(
                    unix,
                    answer = 1 < 2,
                    combine = |a, b| a + b,
                    make = build::<fn() -> A, B>(),
                    next
                )]
            ),
        ];
        for expanded in [
            attrs.flattened_attributes(),
            attrs.try_flattened_attributes().unwrap(),
        ] {
            assert_eq!(expanded.len(), 7);
            for (nested, direct) in expanded[3..6].iter().zip(&attrs) {
                let ExpandedAttr::Nested { attr, .. } = nested else {
                    panic!("expected nested name-value entry")
                };
                assert_eq!(attr, &direct.meta);
                assert_eq!(compact_tokens(nested_condition(nested)), "unix");
            }
            assert!(expanded[6].is_ident("next"));
        }
    }

    #[test]
    fn test_find_attribute() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[foo]),
            parse_quote!(#[cfg_attr(all(), foo)]),
            parse_quote!(#[bar]),
            parse_quote!(#[cfg_attr(any(), bar)]),
        ];
        let foos = attrs.find_attribute("foo");
        assert_eq!(foos.len(), 2);

        let bars = attrs.find_attribute("bar");
        assert_eq!(bars.len(), 2);
    }

    #[test]
    fn filtering_preserves_order_and_errors_in_unrelated_entries() {
        let inner: Meta = parse_quote!(r#cfg_attr(b, bad = |x, hidden| x +, foo(2)));
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[foo(1)]),
            parse_quote!(#[cfg_attr(a, #inner, other::foo(0), foo(3))]),
            parse_quote!(#[cfg_attr]),
            parse_quote!(#[foo(4)]),
        ];

        // The malformed closure precedes another error and follows a match.
        let first = attrs.try_flattened_attributes().unwrap_err().to_string();
        for name in ["foo", "absent"] {
            let error = attrs.try_find_attribute(name).unwrap_err();
            assert_eq!(error.to_string(), first);
        }

        assert!(attrs.find_attribute("hidden").is_empty());
        let found = attrs.as_slice().find_attribute("foo");
        let values = found
            .iter()
            .map(|attr| attr.parse_args::<syn::LitInt>().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(values, ["1", "2", "3", "4"]);
        assert_eq!(compact_tokens(nested_condition(&found[1])), "all(a,b)");
        assert_eq!(compact_tokens(nested_condition(&found[2])), "a");
        let ExpandedAttr::Nested { original, .. } = &found[1] else {
            panic!("expected the inner wrapper");
        };
        assert_eq!(original.meta, inner);
    }

    #[test]
    fn test_cfg_attr_multiple_attrs() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(my_cond, a, b(val), c)])];
        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 3);
        assert!(flattened[0].is_ident("a"));
        assert!(flattened[1].is_ident("b"));
        assert!(flattened[2].is_ident("c"));

        for attr in flattened {
            assert_eq!(nested_condition(&attr).to_string(), "my_cond");
        }
    }

    #[test]
    fn test_complex_condition() {
        let attrs: Vec<Attribute> =
            vec![parse_quote!(#[cfg_attr(any(target_os="linux", feature="flag"), foo)])];
        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 1);
        let s = nested_condition(&flattened[0]).to_string();
        assert!(s.contains("any"));
        assert!(s.contains("target_os"));
        assert!(s.contains("linux"));
        assert!(s.contains("feature"));
    }

    #[test]
    fn test_deep_mixed_nesting() {
        // cfg_attr(a, cfg_attr(b, x, y), z)
        let attrs: Vec<Attribute> =
            vec![parse_quote!(#[cfg_attr(cond_a, cfg_attr(cond_b, x, y), z)])];
        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 3);

        let z = flattened.iter().find(|a| a.is_ident("z")).unwrap();
        let x = flattened.iter().find(|a| a.is_ident("x")).unwrap();
        let y = flattened.iter().find(|a| a.is_ident("y")).unwrap();

        assert_eq!(nested_condition(z).to_string(), "cond_a");
        assert_eq!(compact_tokens(nested_condition(x)), "all(cond_a,cond_b)");
        assert_eq!(compact_tokens(nested_condition(y)), "all(cond_a,cond_b)");
    }

    #[test]
    fn test_parse_condition_and_evaluate() {
        let attrs: Vec<Attribute> = vec![parse_quote!(
            #[cfg_attr(all(unix, feature = "json", not(target_os = "windows")), foo)]
        )];
        let flattened = attrs.flattened_attributes();
        let condition = flattened[0]
            .parse_condition()
            .expect("condition parses")
            .expect("nested attribute has a condition");

        let enabled = condition.evaluate(|option| match option {
            CfgOption::Flag(name) => name == "unix",
            CfgOption::NameValue { name, value } => name == "feature" && value.value() == "json",
        });
        assert!(enabled);

        let disabled = condition.evaluate(|option| match option {
            CfgOption::Flag(name) => name == "unix",
            CfgOption::NameValue { name, value } => name == "feature" && value.value() == "toml",
        });
        assert!(!disabled);
    }

    #[test]
    fn test_any_condition_parses_and_evaluates() {
        let condition: CfgPredicate =
            syn::parse_str(r#"any(windows, feature = "json")"#).expect("condition parses");

        let enabled = condition.evaluate(|option| match option {
            CfgOption::Flag(name) => name == "unix",
            CfgOption::NameValue { name, value } => name == "feature" && value.value() == "json",
        });
        assert!(enabled);

        let disabled = condition.evaluate(|option| match option {
            CfgOption::Flag(_) | CfgOption::NameValue { .. } => false,
        });
        assert!(!disabled);
    }

    #[test]
    fn test_boolean_predicates_normalize_and_short_circuit() {
        for (source, expected) in [
            ("true", true),
            ("false", false),
            ("not(false)", true),
            ("all(true, not(false))", true),
            ("all(false, unix)", false),
            ("any(true, unix)", true),
        ] {
            let condition: CfgPredicate = syn::parse_str(source).expect("boolean predicate");
            assert_eq!(
                condition.evaluate(|_| panic!("{source} should not need cfg options")),
                expected,
                "{source}"
            );
        }
        assert_eq!(
            syn::parse_str::<CfgPredicate>("true").unwrap(),
            CfgPredicate::All(vec![])
        );
        assert_eq!(
            syn::parse_str::<CfgPredicate>("false").unwrap(),
            CfgPredicate::Any(vec![])
        );
        for source in ["true()", "false = \"value\""] {
            assert!(syn::parse_str::<CfgPredicate>(source).is_err(), "{source}");
        }
    }

    #[test]
    fn raw_cfg_attr_expands_at_each_level() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[r#cfg_attr(unix, foo)]),
            parse_quote!(#[cfg_attr(unix, r#cfg_attr(debug, foo))]),
            parse_quote!(#[other::r#cfg_attr(false, foo)]),
        ];
        for found in [
            attrs.find_attribute("foo"),
            attrs.try_find_attribute("foo").unwrap(),
        ] {
            assert_eq!(found.len(), 2);
            assert_eq!(compact_tokens(nested_condition(&found[0])), "unix");
            assert_eq!(
                compact_tokens(nested_condition(&found[1])),
                "all(unix,debug)"
            );
        }
    }

    #[test]
    fn raw_predicate_operators_keep_raw_option_names() {
        let raw = quote!(r#all(
            r#any(true, skipped),
            r#not(false),
            r#true,
            r#feature = "x"
        ));
        let parsed = syn::parse2::<CfgPredicate>(raw.clone()).unwrap();
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(#raw, foo)])];
        let expanded = attrs.try_flattened_attributes().unwrap();
        assert_eq!(nested_condition(&expanded[0]).to_string(), raw.to_string());
        assert_eq!(expanded[0].parse_condition().unwrap(), Some(parsed.clone()));
        let mut names = Vec::new();
        assert!(parsed.evaluate(|option| {
            let name = match option {
                CfgOption::Flag(name) | CfgOption::NameValue { name, .. } => name,
            };
            names.push(name.to_string());
            true
        }));
        assert_eq!(names, ["r#true", "r#feature"]);
    }

    #[test]
    fn suffixed_cfg_strings_are_invalid() {
        let error = syn::parse_str::<CfgPredicate>(r#"feature = "x"suffix"#).unwrap_err();
        assert!(error.to_string().contains("suffix"));
        assert!(syn::parse_str::<CfgPredicate>(r#"feature = r"x""#).is_ok());
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(feature = r"x"suffix, foo)])];
        let expanded = attrs.try_flattened_attributes().unwrap();
        assert!(expanded[0].parse_condition().is_err());
    }

    #[test]
    fn test_boolean_nested_guards_preserve_tokens_and_evaluate() {
        let attrs: Vec<Attribute> = vec![parse_quote!(
            #[cfg_attr(true, cfg_attr(all(unix, not(false)), foo))]
        )];
        let flattened = attrs.try_flattened_attributes().expect("valid attributes");
        assert_eq!(flattened.len(), 1);
        assert_eq!(
            compact_tokens(nested_condition(&flattened[0])),
            "all(true,all(unix,not(false)))"
        );
        let condition = flattened[0].parse_condition().unwrap().unwrap();
        assert!(
            condition.evaluate(|option| matches!(option, CfgOption::Flag(name) if name == "unix"))
        );
        assert!(!condition.evaluate(|_| false));
    }

    #[test]
    fn test_parse_condition_rejects_not_with_multiple_predicates() {
        let error = syn::parse_str::<CfgPredicate>("not(unix, windows)")
            .expect_err("not accepts exactly one predicate");

        assert!(error.to_string().contains("exactly one"));
    }

    #[test]
    fn test_cfg_predicate_reports_parse_errors() {
        assert!(syn::parse_str::<CfgPredicate>("").is_err());
        assert!(syn::parse_str::<CfgPredicate>("feature =").is_err());
        assert!(syn::parse_str::<CfgPredicate>("all(foo::bar)").is_err());
        assert!(syn::parse_str::<CfgPredicate>("any(foo::bar)").is_err());
        assert!(syn::parse_str::<CfgPredicate>("not(foo::bar)").is_err());
    }

    #[test]
    fn test_direct_attribute_has_no_condition() {
        let attr = ExpandedAttr::Direct(parse_quote!(#[foo]));

        assert!(attr.condition().is_none());
        assert_matches!(attr.parse_condition(), Ok(None));
    }

    #[test]
    fn test_try_helpers_return_filtered_attrs() {
        let attrs: Vec<Attribute> =
            vec![parse_quote!(#[foo]), parse_quote!(#[cfg_attr(c, foo, bar)])];

        let flattened = attrs
            .try_flattened_attributes()
            .expect("fallible flatten succeeds");
        assert_eq!(flattened.len(), 3);

        let foos = attrs
            .try_find_attribute("foo")
            .expect("fallible find succeeds");
        assert_eq!(foos.len(), 2);
        assert!(foos.iter().all(|attr| attr.is_ident("foo")));

        let invalid_attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(c, foo + bar)])];
        assert!(invalid_attrs.try_find_attribute("foo").is_err());
    }

    #[test]
    fn test_try_flattened_attributes_recurses_through_nested_cfg_attr() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(a, cfg_attr(b, foo))])];

        let flattened = attrs
            .try_flattened_attributes()
            .expect("fallible recursive flatten succeeds");

        assert_eq!(flattened.len(), 1);
        assert_eq!(compact_tokens(nested_condition(&flattened[0])), "all(a,b)");
    }

    #[test]
    fn test_empty_cfg_attr_list_is_ignored() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr()])];

        assert!(attrs.flattened_attributes().is_empty());
        assert!(
            attrs
                .try_flattened_attributes()
                .expect("empty cfg_attr list flattens")
                .is_empty()
        );
    }

    #[test]
    fn test_try_flattened_attributes_reports_recursive_invalid_nested_entries() {
        let attrs: Vec<Attribute> =
            vec![parse_quote!(#[cfg_attr(a, cfg_attr(b, foo + bar), valid)])];

        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 1);
        assert!(flattened[0].is_ident("valid"));

        assert!(attrs.try_flattened_attributes().is_err());
    }

    #[test]
    fn test_malformed_cfg_attr_form_is_skipped_or_reported() {
        let attrs = vec![Attribute {
            pound_token: Default::default(),
            style: syn::AttrStyle::Outer,
            bracket_token: Default::default(),
            meta: Meta::Path(parse_quote!(cfg_attr)),
        }];

        assert!(attrs.flattened_attributes().is_empty());

        let error = attrs
            .try_flattened_attributes()
            .expect_err("fallible flatten reports malformed cfg_attr");
        assert!(
            error
                .to_string()
                .contains("cfg_attr must be a list attribute")
        );
    }

    #[test]
    fn test_parse_condition_rejects_path_option_names() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(foo::bar, baz)])];
        let flattened = attrs.flattened_attributes();

        assert!(flattened[0].parse_condition().is_err());
    }

    #[test]
    fn test_try_flattened_attributes_reports_invalid_nested_entries() {
        let attrs: Vec<Attribute> = vec![parse_quote!(#[cfg_attr(c, foo + bar, valid)])];

        let flattened = attrs.flattened_attributes();
        assert_eq!(flattened.len(), 1);
        assert!(flattened[0].is_ident("valid"));

        assert!(attrs.try_flattened_attributes().is_err());
    }

    #[test]
    fn test_parse_args_preserves_direct_and_nested_values() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[foo(42)]),
            parse_quote!(#[cfg_attr(c, foo(42))]),
        ];
        let expanded = attrs.try_flattened_attributes().unwrap();
        assert_eq!(expanded.len(), 2);

        for attr in expanded {
            let value = attr.parse_args::<syn::LitInt>().unwrap();
            assert_eq!(value.base10_parse::<u32>().unwrap(), 42);
        }
    }

    #[test]
    fn test_parse_args_rejects_direct_and_nested_non_lists() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[foo]),
            parse_quote!(#[foo = "bar"]),
            parse_quote!(#[cfg_attr(c, foo, foo = "bar")]),
        ];
        let expanded = attrs.try_flattened_attributes().unwrap();
        assert_eq!(expanded.len(), 4);

        for attr in expanded {
            assert!(attr.parse_args::<syn::LitStr>().is_err());
        }
    }

    #[test]
    fn test_parse_args_requires_complete_direct_and_nested_arguments() {
        let attrs: Vec<Attribute> = vec![
            parse_quote!(#[foo(1, 2)]),
            parse_quote!(#[foo()]),
            parse_quote!(#[cfg_attr(c, foo(1, 2), foo())]),
        ];
        let expanded = attrs.try_flattened_attributes().unwrap();
        assert_eq!(expanded.len(), 4);

        for attr in expanded {
            assert!(attr.parse_args::<syn::LitInt>().is_err());
        }
    }
}
