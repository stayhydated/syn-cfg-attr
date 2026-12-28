# Handle malformed attributes

Use a `try_*` method when malformed nested metadata should stop expansion and
produce a `syn::Error`. This is the usual choice for procedural macros because
the error can become a compiler diagnostic.

Fallible expansion requires list-style `cfg_attr` syntax and parses each nested
entry as `syn::Meta`. It preserves guard tokens for later parsing with
`ExpandedAttr::parse_condition()`.

```rust
use syn::{Attribute, parse_quote};
use syn_cfg_attr::AttributeHelpers;

let attrs: Vec<Attribute> = vec![parse_quote!(
    #[cfg_attr(feature = "broken", serde + invalid, serde(default))]
)];

assert!(attrs.try_flattened_attributes().is_err());
```

## Keep parseable entries deliberately

Use the best-effort methods when the caller explicitly wants partial discovery.
They skip malformed nested entries and non-list `cfg_attr` attributes, retaining
the other parseable entries:

```rust
# use syn::{Attribute, parse_quote};
# use syn_cfg_attr::AttributeHelpers;
let attrs: Vec<Attribute> = vec![parse_quote!(
    #[cfg_attr(feature = "broken", bad = x <, serde(default), test = |a, b| a >= b)]
)];
let kept = attrs.flattened_attributes();
assert_eq!(kept.len(), 2);
assert!(kept[0].is_ident("serde"));
assert!(kept[1].is_ident("test"));
```

The incomplete comparison `bad = x <` is skipped. Both remaining attributes
keep their original guard, and the entire closure belongs to `test`.
Replacing the broken comparison with `bad = || |x, y, z| x +` keeps the same
two attributes. The parameter `y` belongs to the inner closure and never
appears in the results.

Both expansion modes preserve malformed guards for `parse_condition()` to
diagnose. In `#[cfg_attr(x < y, good, n = |a, b| a > ::LOW, last)]`, all three
entries keep the guard `x < y`. The `>` belongs to the closure. In a guard
like `Type<A, Item = T>::VALUE`, the comma inside the angle brackets stays
in the guard.

## Handle later parsing errors

Argument and condition parsing remain fallible after expansion:

- `ExpandedAttr::parse_args<T>()` reports a non-list attribute or invalid `T`.
- `ExpandedAttr::parse_condition()` reports a preserved condition that is not a
  supported `CfgPredicate`. For example, `#[cfg_attr(unix, cfg_attr(, foo))]`
  expands to a `foo` entry, but its missing inner guard makes parsing fail.

The argument parser must consume the entire list in both direct and nested
attributes. For example, `parse_args::<syn::LitInt>()` rejects `foo(1, 2)` rather
than returning only `1`; it also rejects `foo()`. For multiple arguments, use a
type implementing `syn::parse::Parse` for your complete argument grammar.

Expansion is not a complete Rust attribute validator. For example, both
expansion modes produce an empty result for `#[cfg_attr()]`. Validate any
additional syntax requirements in your consumer.

Propagate these errors through the same diagnostic path as fallible expansion.
For full signatures, see the
[`syn-cfg-attr` API documentation](https://docs.rs/syn-cfg-attr/).
