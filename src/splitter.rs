use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::quote;
use syn::{
    Expr, Meta, Result, Token,
    buffer::Cursor,
    parse::{ParseStream, discouraged::Speculative as _},
};

/// A syn lookahead can stop inside an invisible group. Only copy a range
/// when both ends are whole token-tree boundaries.
fn whole_tokens<'a>(mut cursor: Cursor<'a>, end: Cursor<'a>) -> Option<TokenStream> {
    let mut tokens = TokenStream::new();
    while cursor < end {
        let (token, next) = cursor.token_tree()?;
        tokens.extend([token]);
        cursor = next;
    }
    (cursor == end).then_some(tokens)
}

/// Let syn distinguish comparison operators, generic arguments and closure
/// parameters in name-value expressions. Only commit a complete entry so that
/// best-effort recovery can restart from the original token on error.
pub(super) fn parse_entry(input: ParseStream<'_>) -> Result<Meta> {
    let entry = input.fork();
    let mut meta = entry.parse::<Meta>()?;
    // An empty `$vis` fragment can follow the value, even at end of input.
    while let Some((inner, ..)) = entry.cursor().group(Delimiter::None)
        && inner.eof()
    {
        entry.parse::<TokenTree>()?;
    }
    if !entry.is_empty() {
        let end = entry.cursor();
        entry.parse::<Token![,]>()?;
        // syn recognizes some literals only at end of input. Parse the
        // original entry in isolation so empty macro fragments survive.
        if let Meta::NameValue(pair) = &meta
            && matches!(pair.value, Expr::Unary(_) | Expr::Group(_))
            && let Some(raw) = whole_tokens(input.cursor(), end)
        {
            meta = syn::parse2(raw)?;
        }
    }
    input.advance_to(&entry);
    Ok(meta)
}

/// Look for the matching `>` without validating the contents. Even a malformed
/// generic list can contain identifiers that must not become sibling entries.
fn skip_angle_group(input: ParseStream<'_>, in_expression: bool) -> Result<bool> {
    let turbofish = input.parse::<Option<Token![::]>>()?.is_some();
    input.parse::<Token![<]>()?;
    let missing_operand = in_expression && !turbofish && input.peek(Token![,]);
    let mut depth = 1usize;
    let mut sibling_end = None;
    while !input.is_empty() {
        if !input.peek(syn::token::Group) && input.peek(Token![->]) {
            input.parse::<Token![->]>()?;
        } else if let TokenTree::Punct(punct) = input.parse::<TokenTree>()? {
            match punct.as_char() {
                '<' => depth += 1,
                ',' if depth == 1 && !turbofish => {
                    // A comma inside closure parameters must not replace the
                    // boundary of the enclosing name-value expression.
                    let entry = input.fork();
                    if let Ok(Meta::NameValue(pair)) = parse_entry(&entry) {
                        // A complete closure is a sibling, even if its body
                        // compares against an absolute path (`a > ::LOW`).
                        if in_expression && matches!(pair.value, Expr::Closure(_)) {
                            return Ok(false);
                        }
                        sibling_end = Some(entry.cursor());
                    }
                },
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        // Prefer Type<A, Item = T>::VALUE, except when an
                        // incomplete comparison precedes e.g. `n = x > ::LOW`.
                        if input.is_empty()
                            || input.peek(Token![,])
                            || (!missing_operand && input.peek(Token![::]))
                        {
                            return Ok(true);
                        }
                        // Before an entry's `=`, prefer a malformed generic
                        // call like `bad<A, Item = T>(value)` over a comparison.
                        if !in_expression && input.peek(syn::token::Paren) {
                            return Ok(true);
                        }
                        // In `x < y, good, n = 3 >= 1` the apparent closing
                        // bracket belongs to a complete name-value sibling.
                        if sibling_end.is_some_and(|end| end > input.cursor()) {
                            return Ok(false);
                        }
                        return Ok(!input.peek(syn::Lit) && !input.peek(syn::Ident));
                    }
                },
                _ => {},
            }
        }
    }
    Ok(false)
}

/// Check the whole prefix with a stand-in body. This lets syn recognize a
/// closure inside another expression without pairing unrelated bitwise pipes.
fn skip_closure_inputs(input: ParseStream<'_>, prefix: Option<&TokenStream>) -> Result<()> {
    input.parse::<Token![|]>()?;
    let mut params = TokenStream::new();
    while input.peek(syn::token::Group) || !input.peek(Token![|]) {
        params.extend([input.parse::<TokenTree>()?]);
    }
    input.parse::<Token![|]>()?;
    let closure = quote!(|#params| ());
    if let Some(prefix) = prefix {
        syn::parse2::<Meta>(quote!(#prefix #closure))?;
    } else {
        // A local introducer like `=` is enough even if the path was malformed.
        syn::parse2::<syn::ExprClosure>(closure)?;
    }
    Ok(())
}

pub(super) enum Chunk {
    Guard,
    InvalidEntry,
}

/// Take one raw guard or skip one malformed entry, including its separator.
/// Delimited groups are single tokens. Also keep commas inside generic
/// arguments and closure parameters when recovering from invalid metadata.
pub(super) fn take_chunk(input: ParseStream<'_>, kind: Chunk) -> Result<TokenStream> {
    let mut tokens = TokenStream::new();
    let mut after_literal = false;
    let mut closure_start = false;
    let mut in_expression = matches!(kind, Chunk::Guard);
    while !input.is_empty() {
        // Punctuation lookahead sees through macro fragments. Keep the
        // entire fragment, including its invisible delimiters, as one token.
        if input.peek(syn::token::Group) {
            tokens.extend([input.parse::<TokenTree>()?]);
            after_literal = false;
            closure_start = false;
            continue;
        }
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            break;
        }
        // A literal cannot take type arguments. In `1 < 2, other = 3 > 4`
        // the intervening tokens would also parse as generic arguments.
        let angle = (!after_literal && input.peek(Token![<]))
            || (input.peek(Token![::]) && input.peek3(Token![<]));
        if angle || input.peek(Token![|]) {
            let ahead = input.fork();
            let complete = if angle {
                skip_angle_group(&ahead, in_expression)?
            } else {
                skip_closure_inputs(&ahead, (!closure_start).then_some(&tokens)).is_ok()
            };
            if complete && let Some(chunk) = whole_tokens(input.cursor(), ahead.cursor()) {
                tokens.extend(chunk);
                input.advance_to(&ahead);
                after_literal = false;
                closure_start = !angle;
                continue;
            }
        }
        let equals = input.peek(Token![=]);
        in_expression |= equals;
        closure_start = equals || input.peek(Token![move]) || input.peek(Token![async]);
        let token = input.parse::<TokenTree>()?;
        after_literal = matches!(token, TokenTree::Literal(_));
        tokens.extend([token]);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn split(tokens: TokenStream) -> std::vec::IntoIter<TokenStream> {
        use syn::parse::Parser as _;
        let parser = |input: ParseStream<'_>| {
            let mut chunks = Vec::new();
            while !input.is_empty() {
                chunks.push(take_chunk(input, Chunk::Guard)?);
            }
            Ok(chunks)
        };
        parser.parse2(tokens).unwrap().into_iter()
    }

    proptest! {
        #![proptest_config(crate::property_tests::property_config())]

        #[test]
        fn generated_chunks_preserve_groups_and_generic_boundaries(chunks in prop::collection::vec((0u8..6, 0u8..4), 0..17), trailing in any::<bool>()) {
            let expected = chunks.iter().map(|(kind, id)| {
                let source = match kind {
                    0 => format!("item{id}"),
                    1 => format!("call([item{id}, x], {{ y, z }})"),
                    2 => format!("Type<Item{id}, Vec<Other>>"),
                    3 => format!("answer = {id} > 0"),
                    4 => format!("answer = {id} < 1"),
                    _ => format!("Type<fn() -> Item{id}, Other>"),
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
    fn comparisons_in_separate_entries_do_not_form_generics() {
        let parts = split(quote!(answer = 0 < 1, answer = 0 > 0))
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(parts, ["answer = 0 < 1", "answer = 0 > 0"]);
    }

    #[test]
    fn recovery_distinguishes_comparisons_from_generic_arguments() {
        let chunks = split(quote!(x < y, good, n = high > low, Type<A, B>, last))
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            chunks,
            ["x < y", "good", "n = high > low", "Type < A , B >", "last"]
        );
    }

    #[test]
    fn recovery_does_not_close_generics_with_an_operator() {
        let chunks = split(quote!(bad = x <, keep, n = a >> 1, Type<A, Vec<B>>, last))
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            chunks,
            [
                "bad = x <",
                "keep",
                "n = a >> 1",
                "Type < A , Vec < B >>",
                "last"
            ]
        );
    }

    #[test]
    fn forwarded_fragments_stay_in_one_raw_group() {
        use proc_macro2::Group;

        for fragment in [
            quote!(|a, b| a + b),
            quote!(<T as Trait>::VALUE),
            quote!(, hidden),
            quote!(),
        ] {
            let group = Group::new(Delimiter::None, fragment.clone());
            let mut chunks = split(quote!(#group, keep));
            let mut guard = chunks.next().unwrap().into_iter();
            let Some(TokenTree::Group(raw)) = guard.next() else {
                panic!("missing group for {fragment}");
            };
            assert_eq!(raw.delimiter(), Delimiter::None);
            assert_eq!(raw.stream().to_string(), fragment.to_string());
            assert!(guard.next().is_none());
            assert_eq!(chunks.next().unwrap().to_string(), "keep");
            assert!(chunks.next().is_none());
        }
    }

    #[test]
    fn speculative_turbofish_cannot_end_inside_a_fragment() {
        let path = proc_macro2::Group::new(Delimiter::None, quote!(<T as Trait>::VALUE));
        // Lookahead sees `::<`, but its matching `>` is inside the path.
        let guard = quote!(prefix::#path);
        let mut chunks = split(quote!(#guard, keep));
        assert_eq!(chunks.next().unwrap().to_string(), guard.to_string());
        assert_eq!(chunks.next().unwrap().to_string(), "keep");
        assert!(chunks.next().is_none());
    }

    #[test]
    fn recovery_keeps_closure_comparisons_in_their_own_entry() {
        let chunks = split(quote!(x < y, keep, test = |a, b| a >= b, last))
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(chunks, ["x < y", "keep", "test = | a , b | a >= b", "last"]);
    }

    #[test]
    fn recovery_distinguishes_absolute_paths_from_associated_items() {
        let chunks = split(quote!(x <, keep, n = high > ::LOW, Type<A, Item = T>::VALUE, last))
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            chunks,
            [
                "x <",
                "keep",
                "n = high > :: LOW",
                "Type < A , Item = T > :: VALUE",
                "last",
            ]
        );
    }

    #[test]
    fn recovery_keeps_generic_bindings_inside_their_group() {
        for input in [
            quote!(bad<+, hidden, Item = T>, keep),
            quote!(bad::<A, hidden, Item = T>(), keep),
            quote!(bad = f::<A, hidden, Item = T>() +, keep),
            quote!(bad = Type<A, hidden, Item = T>::VALUE +, keep),
        ] {
            let chunks = split(input).collect::<Vec<_>>();
            assert_eq!(chunks.len(), 2, "{chunks:?}");
            assert_eq!(chunks[1].to_string(), "keep");
        }
    }

    #[test]
    fn recovery_only_groups_complete_closure_parameters() {
        let input = quote!(bad = move |a: Pair<X, Y>, b, c| a +, keep, other = |x, last);
        let chunks = split(input)
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(chunks.len(), 4);
        assert_eq!(&chunks[1..], ["keep", "other = | x", "last"]);
    }

    #[test]
    fn recovery_does_not_pair_bitwise_operators_across_siblings() {
        let chunks = split(quote!(bad = a | b, keep, c | d, last))
            .map(|tokens| tokens.to_string())
            .collect::<Vec<_>>();
        assert_eq!(chunks, ["bad = a | b", "keep", "c | d", "last"]);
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
