//! Keep libtest's normal discovery and filtering, and execute each body in its own process.
use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemFn, parse_macro_input};

#[proc_macro_attribute]
pub fn test(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return quote!(compile_error!("the isolated test attribute takes no arguments");).into();
    }
    let mut body = parse_macro_input!(item as ItemFn);
    let attrs = std::mem::take(&mut body.attrs);
    let name = body.sig.ident.clone();
    body.sig.ident = syn::parse_quote!(test_body);
    let runtime = body
        .sig
        .asyncness
        .map(|_| quote!(#[tokio::main(flavor = "current_thread")]));
    quote! {
        #(#attrs)*
        #[::core::prelude::v1::test]
        fn #name() {
            #runtime
            #body
            let module = module_path!().split_once("::").map(|(_, module)| module);
            let name = match module {
                Some(module) => format!("{}::{}", module, stringify!(#name)),
                None => stringify!(#name).to_owned(),
            };
            if crate::launcher_test_home::in_child(&name) {
                assert_eq!(std::process::Termination::report(test_body()), std::process::ExitCode::SUCCESS);
            }
        }
    }.into()
}
