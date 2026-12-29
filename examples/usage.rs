use quote::ToTokens as _;
use syn::{Attribute, Field, ext::IdentExt as _, parse_quote};
#[expect(
    clippy::unused_trait_names,
    reason = "the example names the extension trait so users can see the required import"
)]
use syn_cfg_attr::AttributeHelpers;
use syn_cfg_attr::{CfgOption, ExpandedAttr};

struct KorumaAttr {
    name: String,
}

impl syn::parse::Parse for KorumaAttr {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let ident: syn::Ident = input.parse()?;
        Ok(KorumaAttr {
            name: ident.to_string(),
        })
    }
}

fn main() -> syn::Result<()> {
    let field: Field = parse_quote! {
        #[koruma(skip)]
        #[cfg_attr(true, koruma(always))]
        #[cfg_attr(false, koruma(disabled))]
        #[r#cfg_attr(r#feature = "validation", koruma(required), other_attr)]
        #[cfg_attr(
            all(unix, any(feature = "validation", feature = "serde"), not(target_os = "windows")),
            cfg_attr(target_os = "linux", koruma(validate))
        )]
        field: String
    };
    let attrs = field.attrs.as_slice();

    println!("Fallible recursive expansion");
    let flattened = attrs.try_flattened_attributes()?;
    for expanded in &flattened {
        print_expanded_attr(expanded)?;
    }

    println!("\nFallible filtering and parse_args");
    for expanded in attrs.try_find_attribute("koruma")? {
        let koruma = expanded.parse_args::<KorumaAttr>()?;
        println!("  koruma({})", koruma.name);
    }

    println!("\nBest-effort helpers with malformed nested input");
    let malformed_attrs: Vec<Attribute> = vec![
        parse_quote!(#[cfg_attr(feature = "broken", bad = || |x, y, z| x +, koruma(fallback))]),
        parse_quote!(#[cfg_attr(unix, bad = x <, koruma(recovered), test = |a, b| a >= b)]),
    ];

    if let Err(error) = malformed_attrs.try_flattened_attributes() {
        println!("  try_flattened_attributes reported: {error}");
    }

    if let Err(error) = malformed_attrs.try_find_attribute("koruma") {
        println!("  try_find_attribute reported: {error}");
    }

    let best_effort = malformed_attrs.flattened_attributes();
    println!(
        "  flattened_attributes kept {} parseable attribute(s)",
        best_effort.len()
    );

    for expanded in malformed_attrs.find_attribute("koruma") {
        let koruma = expanded.parse_args::<KorumaAttr>()?;
        println!("  find_attribute kept koruma({})", koruma.name);
    }

    println!("\nFallible expansion preserves invalid guards for later diagnostics");
    let invalid_guards: Vec<Attribute> = vec![
        parse_quote!(#[cfg_attr(unix, cfg_attr(, koruma(skip)))]),
        parse_quote!(#[cfg_attr(x < y, koruma(guarded), test = |a, b| a > ::LOW)]),
    ];
    for expanded in invalid_guards.try_find_attribute("koruma")? {
        if let Err(error) = expanded.parse_condition() {
            let koruma = expanded.parse_args::<KorumaAttr>()?;
            println!(
                "  parse_condition reported {error} for koruma({})",
                koruma.name
            );
        }
    }

    Ok(())
}

fn print_expanded_attr(expanded: &ExpandedAttr) -> syn::Result<()> {
    println!("  {}", expanded.path().to_token_stream());

    match expanded {
        ExpandedAttr::Direct(_) => {
            println!("    direct attribute");
        },
        ExpandedAttr::Nested {
            condition,
            original,
            ..
        } => {
            println!("    combined condition: {condition}");
            println!(
                "    containing attribute: {}",
                original.meta.to_token_stream()
            );

            let predicate = expanded
                .parse_condition()?
                .expect("nested attributes have a condition");
            println!(
                "    enabled in example cfg set: {}",
                predicate.evaluate(example_cfg_enabled)
            );
        },
    }

    Ok(())
}

fn example_cfg_enabled(option: CfgOption<'_>) -> bool {
    match option {
        CfgOption::Flag(name) => name.unraw() == "unix",
        CfgOption::NameValue { name, value } => {
            let name = name.unraw();
            (name == "feature" && value.value() == "validation")
                || (name == "target_os" && value.value() == "linux")
        },
    }
}
