# Get started

This walkthrough finds `serde` attributes written directly or inside
`cfg_attr`, then parses both forms through the same method.

## Prerequisites

- Rust 1.100.0 or newer.
- `syn` 3, which supplies the attribute types used by `syn-cfg-attr`.
- A parser, procedural macro, or code generator that collects attributes in a
  `Vec<syn::Attribute>`.

## Add the dependency

Add `syn-cfg-attr` beside your project's `syn` 3 dependency:

```bash
cargo add syn-cfg-attr
```

## Expand and parse attributes

Import `AttributeHelpers` to call the methods on a vector or a borrowed slice:

```rust
use syn::{Attribute, Meta, parse_quote};
use syn_cfg_attr::AttributeHelpers;

fn main() -> syn::Result<()> {
    let attrs: Vec<Attribute> = vec![
        parse_quote!(#[serde(default)]),
        parse_quote!(#[cfg_attr(feature = "json", serde(rename = "id"))]),
    ];

    let serde_attrs = attrs.try_find_attribute("serde")?;
    assert_eq!(serde_attrs.len(), 2);
    assert!(serde_attrs[0].condition().is_none());
    assert!(serde_attrs[1].condition().is_some());

    for attr in serde_attrs {
        let _: Meta = attr.parse_args()?;
    }

    Ok(())
}
```

`try_find_attribute` collects matches during recursive expansion. The result contains
both the direct `serde` attribute and the `serde` entry guarded by
`feature = "json"`. A successful run completes both `Meta` parses.

Each attribute in this example contains one `Meta` argument. For your own
attribute grammar, pass a type implementing `syn::parse::Parse` to
`parse_args::<T>()`. The parser must consume the complete argument list.

Next, learn how to [choose an expansion method](expand-and-filter.md),
[evaluate preserved conditions](evaluate-conditions.md), or
[handle malformed input](error-handling.md).
