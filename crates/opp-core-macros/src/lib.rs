//! opp-core 的过程宏：`#[op]` 与 `register_ops!`。

use heck::ToLowerCamelCase;
use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::Parser as _;
use syn::punctuated::Punctuated;
use syn::{ItemFn, Token, parse2};

/// 把函数登记进 opp-core 的 op 注册表。
#[proc_macro_attribute]
pub fn op(_attr: TokenStream, item: TokenStream) -> TokenStream {
    match expand_op(proc_macro2::TokenStream::from(item)) {
        Ok(expanded) => expanded.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// 批量登记同模块内由 `#[op]` 展开出的登记函数。
#[proc_macro]
pub fn register_ops(input: TokenStream) -> TokenStream {
    let result = Punctuated::<syn::Ident, Token![,]>::parse_terminated
        .parse2(proc_macro2::TokenStream::from(input))
        .map(|names| {
            let calls = names.iter().map(|name| {
                let register = format_ident!("__register_op_{}", name);
                quote! { #register(__registry); }
            });
            quote! {
                #[doc(hidden)]
                pub(crate) fn register_ops(
                    __registry: &mut ::opp_core::rpc::OpRegistry<::opp_core::Core>,
                ) {
                    #(#calls)*
                }
            }
        });
    match result {
        Ok(expanded) => expanded.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

struct ArgInfo<'a> {
    ident: &'a syn::Ident,
    ty: &'a syn::Type,
    key: String,
    optional: bool,
}

fn expand_op(item: proc_macro2::TokenStream) -> syn::Result<proc_macro2::TokenStream> {
    let item: ItemFn = parse2(item)?;
    validate_fn(&item)?;
    let name = &item.sig.ident;
    let op_name = name.unraw().to_string();
    let ctx = ctx_type(&item.sig.inputs)?;
    let args = arg_infos(&item.sig.inputs)?;
    let is_async = item.sig.asyncness.is_some();
    let is_result = is_result_return(&item.sig.output);
    let register_ident = format_ident!("__register_op_{}", name);
    let test_mod_ident = format_ident!("__op_test_{}", name);
    let message = format!("op `{op_name}` 未登记：请把函数名加入所在模块的 `register_ops!` 列表");

    let parse_binding = {
        let mut_kw = if args.is_empty() {
            None
        } else {
            Some(quote! { mut })
        };
        quote! { let #mut_kw __args = ::opp_core::rpc::Args::parse(#op_name, __args)?; }
    };
    let bindings = args.iter().map(|arg| {
        let ident = arg.ident;
        let ty = arg.ty;
        let key = &arg.key;
        quote! { let #ident: #ty = __args.take(#key)?; }
    });
    let call = if args.is_empty() {
        quote! { #name(&__core) }
    } else {
        let idents = args.iter().map(|arg| arg.ident);
        quote! { #name(&__core, #(#idents),*) }
    };
    let body_tail = if is_async {
        if is_result {
            quote! { ::opp_core::rpc::encode_result(#call.await) }
        } else {
            quote! { ::opp_core::rpc::encode_value(#call.await) }
        }
    } else {
        let encode = if is_result {
            quote! { ::opp_core::rpc::encode_result(__value) }
        } else {
            quote! { ::opp_core::rpc::encode_value(__value) }
        };
        quote! {
            let __outcome = ::opp_core::runtime::spawn_blocking(move || #call);
            match __outcome.await {
                Ok(__value) => #encode,
                Err(__error) => Err(::opp_core::rpc::op_task_failed(#op_name, &__error)),
            }
        }
    };
    let arg_metas = args.iter().map(|arg| {
        let key = &arg.key;
        let optional = arg.optional;
        quote! { ::opp_core::rpc::ArgMeta { key: #key, optional: #optional } }
    });

    Ok(quote! {
        #item

        #[doc(hidden)]
        #[allow(non_snake_case)]
        pub(crate) fn #register_ident(__registry: &mut ::opp_core::rpc::OpRegistry<#ctx>) {
            const __META: ::opp_core::rpc::OpMeta = ::opp_core::rpc::OpMeta {
                name: #op_name,
                args: &[#(#arg_metas),*],
            };
            __registry.insert(
                &__META,
                |__core: ::std::sync::Arc<#ctx>, __args: ::serde_json::Value| -> ::opp_core::rpc::OpFuture {
                    ::std::boxed::Box::pin(async move {
                        #parse_binding
                        #(#bindings)*
                        #body_tail
                    })
                },
            );
        }

        #[cfg(test)]
        mod #test_mod_ident {
            #[test]
            fn is_registered_in_ops_registry() {
                assert!(
                    ::opp_core::ops::registry().contains(#op_name),
                    #message,
                );
            }
        }
    })
}

fn validate_fn(item: &ItemFn) -> syn::Result<()> {
    for attr in &item.attrs {
        if attr.path().is_ident("cfg") {
            return Err(syn::Error::new_spanned(
                attr,
                "请把 #[cfg(...)] 放在 #[opp_core::op] 之前",
            ));
        }
    }
    if !matches!(item.vis, syn::Visibility::Public(_)) {
        return Err(syn::Error::new_spanned(&item.vis, "op 函数必须是 pub"));
    }
    if let Some(constness) = item.sig.constness {
        return Err(syn::Error::new_spanned(constness, "op 函数不能是 const"));
    }
    if let Some(unsafety) = item.sig.unsafety {
        return Err(syn::Error::new_spanned(unsafety, "op 函数不能是 unsafe"));
    }
    if let Some(abi) = &item.sig.abi {
        return Err(syn::Error::new_spanned(abi, "op 函数不能是 extern"));
    }
    if !item.sig.generics.params.is_empty() || item.sig.generics.where_clause.is_some() {
        return Err(syn::Error::new_spanned(
            &item.sig.generics,
            "op 函数不能有泛型参数或 where 子句",
        ));
    }
    Ok(())
}

fn ctx_type(
    inputs: &syn::punctuated::Punctuated<syn::FnArg, Token![,]>,
) -> syn::Result<&syn::Type> {
    let core_arg = inputs
        .first()
        .ok_or_else(|| syn::Error::new_spanned(inputs, "op 函数必须有第一个参数 `core: &Ctx`"))?;
    let syn::FnArg::Typed(core_pat) = core_arg else {
        return Err(syn::Error::new_spanned(core_arg, "op 函数不能有 self 参数"));
    };
    check_plain_ident(&core_pat.pat)?;
    let syn::Type::Reference(core_ref) = &*core_pat.ty else {
        return Err(syn::Error::new_spanned(
            &core_pat.ty,
            "op 函数的第一个参数必须是引用类型 `&Ctx`",
        ));
    };
    Ok(&core_ref.elem)
}

fn arg_infos(
    inputs: &syn::punctuated::Punctuated<syn::FnArg, Token![,]>,
) -> syn::Result<Vec<ArgInfo<'_>>> {
    let mut args = Vec::new();
    for input in inputs.iter().skip(1) {
        let syn::FnArg::Typed(pat_type) = input else {
            return Err(syn::Error::new_spanned(input, "op 函数不能有 self 参数"));
        };
        let pat_ident = check_plain_ident(&pat_type.pat)?;
        let key = pat_ident.ident.unraw().to_string().to_lower_camel_case();
        let optional = is_optional(&pat_type.ty);
        args.push(ArgInfo {
            ident: &pat_ident.ident,
            ty: &pat_type.ty,
            key,
            optional,
        });
    }
    Ok(args)
}

fn check_plain_ident(pat: &syn::Pat) -> syn::Result<&syn::PatIdent> {
    let syn::Pat::Ident(pat_ident) = pat else {
        return Err(syn::Error::new_spanned(pat, "op 参数必须是普通标识符绑定"));
    };
    if pat_ident.by_ref.is_some() || pat_ident.subpat.is_some() {
        return Err(syn::Error::new_spanned(
            pat,
            "op 参数不允许 `ref` 模式或 `@` 子模式",
        ));
    }
    Ok(pat_ident)
}

fn strip_wrappers(ty: &syn::Type) -> &syn::Type {
    let mut current = ty;
    loop {
        match current {
            syn::Type::Group(group) => current = &group.elem,
            syn::Type::Paren(paren) => current = &paren.elem,
            _ => return current,
        }
    }
}

fn is_optional(ty: &syn::Type) -> bool {
    let syn::Type::Path(type_path) = strip_wrappers(ty) else {
        return false;
    };
    if type_path.qself.is_some() {
        return false;
    }
    let Some(last) = type_path.path.segments.last() else {
        return false;
    };
    if last.ident != "Option" {
        return false;
    }
    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return false;
    };
    arguments.args.len() == 1
        && matches!(arguments.args.first(), Some(syn::GenericArgument::Type(_)))
}

fn is_result_return(output: &syn::ReturnType) -> bool {
    let syn::ReturnType::Type(_, ty) = output else {
        return false;
    };
    let syn::Type::Path(type_path) = strip_wrappers(ty) else {
        return false;
    };
    if type_path.qself.is_some() {
        return false;
    }
    let Some(last) = type_path.path.segments.last() else {
        return false;
    };
    if !matches!(last.ident.to_string().as_str(), "Result" | "CommandResult") {
        return false;
    }
    match &last.arguments {
        syn::PathArguments::AngleBracketed(arguments) => !arguments.args.is_empty(),
        _ => false,
    }
}
