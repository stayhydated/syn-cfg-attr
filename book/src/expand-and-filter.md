# Expand and filter attributes

Choose an expansion method based on whether malformed nested entries should
become a diagnostic and whether you need every attribute or one identifier.

| Goal | Method |
|---|---|
| Expand every attribute and report malformed nested entries | `try_flattened_attributes()` |
| Expand every parseable attribute and skip malformed nested entries | `flattened_attributes()` |
| Expand, filter by one identifier, and report malformed nested entries | `try_find_attribute(name)` |
| Expand, filter by one identifier, and skip malformed nested entries | `find_attribute(name)` |

Prefer a fallible method for procedural-macro input so invalid nested metadata
can become a compiler diagnostic:

```rust
use syn::Attribute;
use syn_cfg_attr::{AttributeHelpers, ExpandedAttr};

fn serde_attributes(attrs: &[Attribute]) -> syn::Result<Vec<ExpandedAttr>> {
    attrs.try_find_attribute("serde")
}
```

A slice lets callers pass a full vector by reference or select part of the
input with `&attrs[start..]`. Expansion only visits the selected attributes.

Both lookup methods match a single identifier such as `serde`, just like
`ExpandedAttr::is_ident`. Expand first and filter with
`ExpandedAttr::path()` when your integration accepts qualified or custom paths.

Lookup collects only matching attributes in source order. It still parses
nested entries, so `try_find_attribute("serde")` can report malformed metadata
even when that entry has another name.

For a name-value attribute, match `syn::Meta::NameValue` on the direct
attribute's `meta` field or the nested result's `attr` field.
For example, `priority = -1` has the same `syn::Expr::Lit` value in
`#[priority = -1]` and `#[cfg_attr(unix, priority = -1, other)]`.
When `macro_rules!` forwards an expression followed by an empty visibility
fragment, `syn` can preserve the expression as a `syn::Expr::Group`.
Handle that group the same way in both forms.

## Understand recursive expansion

Expansion recognizes both `cfg_attr` and `r#cfg_attr` at every level. A qualified
path such as `other::cfg_attr` stays an ordinary attribute. For this input:

```text
#[cfg_attr(
    feature = "serde",
    cfg_attr(target_os = "linux", serde(default))
)]
```

the nested `serde` attribute has the combined condition:

```text
all(feature = "serde", target_os = "linux")
```

Read the combined guard through `ExpandedAttr::condition()` or the
`ExpandedAttr::Nested` variant. Direct attributes return `None` from
`condition()`.

`ExpandedAttr::Nested` also exposes the inner `syn::Meta` as `attr` and the
containing `cfg_attr` as `original`. During recursive expansion, `original` can
represent the immediate nested `cfg_attr` rather than the outer source
attribute. Use it for local wrapper inspection and diagnostics; keep the
combined `condition` when later behavior depends on the complete guard.
