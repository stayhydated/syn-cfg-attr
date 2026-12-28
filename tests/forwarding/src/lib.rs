use proc_macro::TokenStream;
use syn::{Attribute, parse::Parser as _};
use syn_cfg_attr::{AttributeHelpers as _, ExpandedAttr};

/// Compare the last wrapper with the direct attributes preceding it.
#[proc_macro]
pub fn check_expansion(input: TokenStream) -> TokenStream {
    let attrs = Attribute::parse_outer.parse(input).unwrap();
    let (wrapper, direct) = attrs.split_last().expect("a cfg_attr wrapper");
    let wrapped = std::slice::from_ref(wrapper);
    for entries in [
        wrapped.try_flattened_attributes().unwrap(),
        wrapped.flattened_attributes(),
    ] {
        assert_eq!(entries.len(), direct.len());
        for (entry, expected) in entries.iter().zip(direct) {
            let ExpandedAttr::Nested { attr, .. } = entry else {
                panic!("expected nested metadata, found {entry:?}");
            };
            assert_eq!(attr, &expected.meta);
        }
    }
    TokenStream::new()
}

#[proc_macro]
pub fn check_recovery(input: TokenStream) -> TokenStream {
    let attrs = Attribute::parse_outer.parse(input).unwrap();
    assert!(attrs.try_flattened_attributes().is_err());
    let entries = attrs.flattened_attributes();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(entries[0].is_ident("keep"));
    TokenStream::new()
}
