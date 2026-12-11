use proc_macro2::{TokenStream, TokenTree};
use syn::{
    Meta, Result, Token,
    parse::{ParseStream, discouraged::Speculative as _},
};

/// Let syn distinguish comparison operators, generic arguments and closure
/// parameters in name-value expressions. Only commit a complete entry so that
/// best-effort recovery can restart from the original token on error.
pub(super) fn parse_entry(input: ParseStream<'_>) -> Result<Meta> {
    let entry = input.fork();
    let meta = entry.parse()?;
    if !entry.is_empty() {
        entry.parse::<Token![,]>()?;
    }
    input.advance_to(&entry);
    Ok(meta)
}

/// Take one raw guard or skip one malformed entry, including its separator.
/// Groups are single tokens. Keep commas inside generic arguments together
/// when recovering from metadata that syn could not parse.
pub(super) fn take_chunk(input: ParseStream<'_>) -> Result<TokenStream> {
    let mut tokens = TokenStream::new();
    let mut depth = 0usize;
    while !input.is_empty() {
        let token = input.parse::<TokenTree>()?;
        if let TokenTree::Punct(punct) = &token {
            match punct.as_char() {
                ',' if depth == 0 => break,
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                _ => {},
            }
        }
        tokens.extend([token]);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use quote::quote;

    fn split(tokens: TokenStream) -> std::vec::IntoIter<TokenStream> {
        use syn::parse::Parser as _;
        let parser = |input: ParseStream<'_>| {
            let mut chunks = Vec::new();
            while !input.is_empty() {
                chunks.push(take_chunk(input)?);
            }
            Ok(chunks)
        };
        parser.parse2(tokens).unwrap().into_iter()
    }

    proptest! {
        #![proptest_config(crate::property_tests::property_config())]

        #[test]
        fn generated_chunks_preserve_groups_and_generic_boundaries(chunks in prop::collection::vec((0u8..4, 0u8..4), 0..17), trailing in any::<bool>()) {
            let expected = chunks.iter().map(|(kind, id)| {
                let source = match kind {
                    0 => format!("item{id}"),
                    1 => format!("call([item{id}, x], {{ y, z }})"),
                    2 => format!("Type<Item{id}, Vec<Other>>"),
                    _ => format!("answer = {id} > 0"),
                };
                source.parse::<TokenStream>().unwrap()
            }).collect::<Vec<_>>();
            let mut input = TokenStream::new();
            for (index, chunk) in expected.iter().enumerate() {
                if index != 0 { input.extend(quote!(,)); }
                input.extend(chunk.clone());
            }
            if trailing && !expected.is_empty() { input.extend(quote!(,)); }
            let actual = split(input).map(|tokens| tokens.to_string()).collect::<Vec<_>>();
            let expected = expected.iter().map(ToString::to_string).collect::<Vec<_>>();
            prop_assert_eq!(actual, expected);
        }

        #[test]
        fn consecutive_commas_keep_interior_empty_chunks(count in 1usize..17) {
            let input = ",".repeat(count).parse::<TokenStream>().unwrap();
            let actual = split(input).collect::<Vec<_>>();
            prop_assert_eq!(actual.len(), count);
            prop_assert!(actual.iter().all(TokenStream::is_empty));
        }
    }

    #[test]
    fn test_split_simple() {
        let ts = quote! { a, b, c };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_split_with_group() {
        let ts = quote! { fn_call(a, b), c };
        // Group logic ensures `fn_call(a, b)` is treated as one item before the comma.
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts[0], "fn_call (a , b)");
        assert_eq!(parts[1], "c");
    }

    #[test]
    fn test_split_with_generics() {
        let ts = quote! { Type<A, B>, C };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].replace(" ", ""), "Type<A,B>");
        assert_eq!(parts[1], "C");
    }

    #[test]
    fn test_split_trailing_comma() {
        let ts = quote! { a, b, };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts, vec!["a", "b"]);
    }

    #[test]
    fn test_split_nested_groups() {
        let ts = quote! { (a, (b, c)), d };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts.len(), 2);
        // Spacing varies by quote versions, just check content
        assert!(parts[0].contains("(a"));
        assert_eq!(parts[1], "d");
    }

    #[test]
    fn test_split_mixed_delimiters() {
        let ts = quote! { [a, {b, c}], (d) };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].contains("["));
        assert!(parts[0].contains("{"));
        assert!(parts[1].contains("("));
    }

    #[test]
    fn test_split_empty() {
        let ts = quote! {};
        let mut splitter = split(ts);
        assert!(splitter.next().is_none());
    }

    #[test]
    fn test_split_only_commas() {
        let ts = quote! { , , };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0], "");
        assert_eq!(parts[1], "");
    }

    #[test]
    fn test_complex_generics_recursion() {
        let ts = quote! { Type<A, Vec<B>>, C };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();
        assert_eq!(parts.len(), 2);
        let p0 = parts[0].replace(" ", "");
        assert_eq!(p0, "Type<A,Vec<B>>");
        assert_eq!(parts[1], "C");
    }

    #[test]
    fn test_split_after_top_level_greater_than() {
        let ts = quote! { answer = 2 > 1, next };
        let splitter = split(ts);
        let parts: Vec<String> = splitter.map(|s| s.to_string()).collect();

        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].replace(" ", ""), "answer=2>1");
        assert_eq!(parts[1], "next");
    }
}
